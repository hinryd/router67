use std::io::{self, ErrorKind, Read, Write};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

pub struct Request {
    pub method: String,
    pub path: String,
    #[allow(dead_code)]
    pub version: u8,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn host(&self) -> Option<&str> {
        self.header("host")
            .map(|h| h.split(':').next().unwrap_or(h))
    }
}

pub fn read_request<R: Read>(reader: &mut R) -> io::Result<Request> {
    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "client closed before headers",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
        let mut headers = vec![httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut req = httparse::Request::new(&mut headers);
        match req
            .parse(&buf)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?
        {
            httparse::Status::Complete(end) => {
                header_end = end;
                break;
            }
            httparse::Status::Partial => continue,
        }
    }

    let mut headers = vec![httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut req = httparse::Request::new(&mut headers);
    let _ = req
        .parse(&buf)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;

    let method = req
        .method
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "missing method"))?
        .to_string();
    let path = req
        .path
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "missing path"))?
        .to_string();
    let version = req.version.unwrap_or(1);
    let mut hdrs: Vec<(String, String)> = Vec::with_capacity(req.headers.len());
    for h in req.headers.iter() {
        let name = h.name.to_string();
        let value = std::str::from_utf8(h.value)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?
            .to_string();
        hdrs.push((name, value));
    }

    let content_length = hdrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| v.trim().parse::<usize>())
        .transpose()
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?
        .unwrap_or(0);

    if content_length > MAX_BODY_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "request body exceeds max size",
        ));
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let want = (content_length - body.len()).min(chunk.len());
        let n = reader.read(&mut chunk[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "client closed mid-body",
            ));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Ok(Request {
        method,
        path,
        version,
        headers: hdrs,
        body,
    })
}

pub fn write_status_line<W: Write>(
    w: &mut W,
    version: u8,
    code: u16,
    reason: &str,
) -> io::Result<()> {
    let v = match version {
        0 => "HTTP/1.0",
        _ => "HTTP/1.1",
    };
    write!(w, "{v} {code} {reason}\r\n")
}

pub fn write_header<W: Write>(w: &mut W, name: &str, value: &str) -> io::Result<()> {
    write!(w, "{name}: {value}\r\n")
}

pub fn end_headers<W: Write>(w: &mut W) -> io::Result<()> {
    w.write_all(b"\r\n")
}

pub fn write_chunk<W: Write>(w: &mut W, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    write!(w, "{:x}\r\n", data.len())?;
    w.write_all(data)?;
    w.write_all(b"\r\n")
}

pub fn end_chunks<W: Write>(w: &mut W) -> io::Result<()> {
    w.write_all(b"0\r\n\r\n")
}

pub fn write_error_response<W: Write>(
    w: &mut W,
    code: u16,
    reason: &str,
    body: &[u8],
) -> io::Result<()> {
    write_status_line(w, 1, code, reason)?;
    write_header(w, "content-type", "application/json")?;
    write_header(w, "content-length", &body.len().to_string())?;
    write_header(w, "connection", "close")?;
    end_headers(w)?;
    w.write_all(body)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_post_with_body() {
        let raw: Vec<u8> = b"POST /v1/messages HTTP/1.1\r\nHost: api.anthropic.com\r\nContent-Type: application/json\r\nContent-Length: 17\r\n\r\n{\"model\":\"gpt-5\"}".to_vec();
        let req = read_request(&mut Cursor::new(raw)).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/messages");
        assert_eq!(req.host(), Some("api.anthropic.com"));
        assert_eq!(req.header("content-length"), Some("17"));
        assert_eq!(req.body, br#"{"model":"gpt-5"}"#);
    }

    #[test]
    fn parses_get_without_body() {
        let raw = b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n";
        let req = read_request(&mut Cursor::new(raw.to_vec())).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/health");
        assert!(req.body.is_empty());
    }

    #[test]
    fn handles_split_reads() {
        let raw: Vec<u8> = b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhello".to_vec();
        let req = read_request(&mut Cursor::new(raw)).unwrap();
        assert_eq!(req.body, b"hello");
    }

    #[test]
    fn rejects_malformed_request_line() {
        let raw = b"NOT-HTTP\r\n\r\n".to_vec();
        assert!(read_request(&mut Cursor::new(raw)).is_err());
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let raw = b"GET / HTTP/1.1\r\nHOST: x\r\n\r\n";
        let req = read_request(&mut Cursor::new(raw.to_vec())).unwrap();
        assert_eq!(req.header("host"), Some("x"));
        assert_eq!(req.header("HOST"), Some("x"));
    }

    #[test]
    fn chunk_writer_emits_hex_size_and_terminator() {
        let mut buf = Vec::new();
        write_chunk(&mut buf, b"hello").unwrap();
        end_chunks(&mut buf).unwrap();
        assert_eq!(buf, b"5\r\nhello\r\n0\r\n\r\n");
    }

    #[test]
    fn empty_chunk_is_noop() {
        let mut buf = Vec::new();
        write_chunk(&mut buf, b"").unwrap();
        assert!(buf.is_empty());
    }
}
