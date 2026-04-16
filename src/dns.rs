use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

const UPSTREAM_DNS: &[&str] = &["1.1.1.1:53", "8.8.8.8:53"];
const RECV_TIMEOUT: Duration = Duration::from_secs(3);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);

const RTYPE_A: u16 = 1;
const RTYPE_AAAA: u16 = 28;
const RTYPE_CNAME: u16 = 5;
const CLASS_IN: u16 = 1;

static QUERY_ID: AtomicU16 = AtomicU16::new(1);

pub struct StubResolver;

impl StubResolver {
    pub fn new() -> Self {
        Self
    }

    pub fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let mut errors: Vec<io::Error> = Vec::new();
        for server in UPSTREAM_DNS {
            match query_once(host, port, server) {
                Ok(addrs) if !addrs.is_empty() => return Ok(addrs),
                Ok(_) => errors.push(io::Error::new(
                    ErrorKind::NotFound,
                    format!("no A/AAAA records for {host} via {server}"),
                )),
                Err(e) => errors.push(e),
            }
        }
        Err(io::Error::new(
            ErrorKind::NotFound,
            format!("dns resolution failed for {host}: {errors:?}"),
        ))
    }
}

impl Default for StubResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl ureq::Resolver for StubResolver {
    fn resolve(&self, netloc: &str) -> io::Result<Vec<SocketAddr>> {
        let (host, port) = split_host_port(netloc)?;
        StubResolver::resolve(self, host, port)
    }
}

fn split_host_port(netloc: &str) -> io::Result<(&str, u16)> {
    let (host, port) = netloc
        .rsplit_once(':')
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "missing port"))?;
    let port = port
        .parse::<u16>()
        .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))?;
    Ok((host, port))
}

fn query_once(host: &str, port: u16, server: &str) -> io::Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    for rtype in [RTYPE_A, RTYPE_AAAA] {
        if let Ok(addrs) = udp_query(host, port, server, rtype) {
            out.extend(addrs);
        }
    }
    Ok(out)
}

fn udp_query(
    host: &str,
    port: u16,
    server: &str,
    rtype: u16,
) -> io::Result<Vec<SocketAddr>> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.connect(server)?;
    socket.set_read_timeout(Some(RECV_TIMEOUT))?;
    socket.set_write_timeout(Some(SEND_TIMEOUT))?;

    let query_id = QUERY_ID.fetch_add(1, Ordering::Relaxed);
    let query = build_query(query_id, host, rtype)?;
    socket.send(&query)?;

    let mut buf = [0u8; 1500];
    let n = socket.recv(&mut buf)?;
    parse_response(&buf[..n], query_id, rtype, port)
}

fn build_query(id: u16, host: &str, rtype: u16) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes()); // flags: standard query + RD
    buf.extend_from_slice(&1u16.to_be_bytes()); // qdcount
    buf.extend_from_slice(&0u16.to_be_bytes()); // ancount
    buf.extend_from_slice(&0u16.to_be_bytes()); // nscount
    buf.extend_from_slice(&0u16.to_be_bytes()); // arcount
    encode_name(&mut buf, host)?;
    buf.extend_from_slice(&rtype.to_be_bytes());
    buf.extend_from_slice(&CLASS_IN.to_be_bytes());
    Ok(buf)
}

fn encode_name(out: &mut Vec<u8>, host: &str) -> io::Result<()> {
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "bad dns label"));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(())
}

fn parse_response(
    pkt: &[u8],
    expect_id: u16,
    expect_rtype: u16,
    port: u16,
) -> io::Result<Vec<SocketAddr>> {
    if pkt.len() < 12 {
        return Err(io::Error::new(ErrorKind::InvalidData, "dns pkt too short"));
    }
    let id = u16::from_be_bytes([pkt[0], pkt[1]]);
    if id != expect_id {
        return Err(io::Error::new(ErrorKind::InvalidData, "dns id mismatch"));
    }
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return Err(io::Error::new(
            ErrorKind::Other,
            format!("dns rcode {rcode}"),
        ));
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;

    let mut pos = 12;
    for _ in 0..qdcount {
        pos = skip_name(pkt, pos)?;
        pos = pos
            .checked_add(4)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "qd overflow"))?;
    }

    let mut out = Vec::new();
    for _ in 0..ancount {
        pos = skip_name(pkt, pos)?;
        if pos + 10 > pkt.len() {
            return Err(io::Error::new(ErrorKind::InvalidData, "ans truncated"));
        }
        let rtype = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
        let rdlength = u16::from_be_bytes([pkt[pos + 8], pkt[pos + 9]]) as usize;
        pos += 10;
        let rdata_end = pos
            .checked_add(rdlength)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "rdata overflow"))?;
        if rdata_end > pkt.len() {
            return Err(io::Error::new(ErrorKind::InvalidData, "rdata truncated"));
        }
        if rtype == expect_rtype {
            match rtype {
                RTYPE_A if rdlength == 4 => {
                    let ip = Ipv4Addr::new(
                        pkt[pos],
                        pkt[pos + 1],
                        pkt[pos + 2],
                        pkt[pos + 3],
                    );
                    out.push(SocketAddr::new(IpAddr::V4(ip), port));
                }
                RTYPE_AAAA if rdlength == 16 => {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(&pkt[pos..rdata_end]);
                    let ip = Ipv6Addr::from(octets);
                    out.push(SocketAddr::new(IpAddr::V6(ip), port));
                }
                RTYPE_CNAME => {}
                _ => {}
            }
        }
        pos = rdata_end;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_header_and_qname() {
        let q = build_query(0xABCD, "api.example.com", RTYPE_A).unwrap();
        assert_eq!(&q[0..2], &0xABCDu16.to_be_bytes());
        assert_eq!(&q[2..4], &0x0100u16.to_be_bytes());
        assert_eq!(&q[4..6], &1u16.to_be_bytes());
        assert_eq!(&q[12..16], b"\x03api");
        assert_eq!(&q[16..24], b"\x07example");
        assert_eq!(&q[24..28], b"\x03com");
        assert_eq!(q[28], 0);
        assert_eq!(&q[29..31], &RTYPE_A.to_be_bytes());
        assert_eq!(&q[31..33], &CLASS_IN.to_be_bytes());
    }

    #[test]
    fn rejects_empty_label() {
        let mut buf = Vec::new();
        assert!(encode_name(&mut buf, "foo..bar").is_err());
    }

    #[test]
    fn parses_single_a_record() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&0x1234u16.to_be_bytes()); // id
        pkt.extend_from_slice(&0x8180u16.to_be_bytes()); // flags: QR, RD, RA, rcode 0
        pkt.extend_from_slice(&1u16.to_be_bytes()); // qd
        pkt.extend_from_slice(&1u16.to_be_bytes()); // an
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        encode_name(&mut pkt, "x.example").unwrap();
        pkt.extend_from_slice(&RTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
        // answer: pointer to 12, type A, class IN, ttl 60, rdlen 4, 1.2.3.4
        pkt.extend_from_slice(&0xC00Cu16.to_be_bytes());
        pkt.extend_from_slice(&RTYPE_A.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());
        pkt.extend_from_slice(&60u32.to_be_bytes());
        pkt.extend_from_slice(&4u16.to_be_bytes());
        pkt.extend_from_slice(&[1, 2, 3, 4]);

        let addrs = parse_response(&pkt, 0x1234, RTYPE_A, 443).unwrap();
        assert_eq!(addrs.len(), 1);
        assert_eq!(addrs[0].to_string(), "1.2.3.4:443");
    }

    #[test]
    fn rejects_id_mismatch() {
        let mut pkt = vec![0u8; 12];
        pkt[0..2].copy_from_slice(&0x1111u16.to_be_bytes());
        pkt[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        assert!(parse_response(&pkt, 0x2222, RTYPE_A, 443).is_err());
    }

    #[test]
    fn rejects_nonzero_rcode() {
        let mut pkt = vec![0u8; 12];
        pkt[0..2].copy_from_slice(&0x1111u16.to_be_bytes());
        pkt[2..4].copy_from_slice(&0x8183u16.to_be_bytes()); // rcode 3 = NXDOMAIN
        assert!(parse_response(&pkt, 0x1111, RTYPE_A, 443).is_err());
    }

    #[test]
    fn literal_ip_short_circuits() {
        let addrs = StubResolver::new().resolve("10.0.0.1", 443).unwrap();
        assert_eq!(addrs, vec!["10.0.0.1:443".parse().unwrap()]);
    }
}

fn skip_name(pkt: &[u8], mut pos: usize) -> io::Result<usize> {
    loop {
        if pos >= pkt.len() {
            return Err(io::Error::new(ErrorKind::InvalidData, "name overrun"));
        }
        let len = pkt[pos];
        if len == 0 {
            return Ok(pos + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Ok(pos + 2);
        }
        pos = pos
            .checked_add(1 + len as usize)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "name overflow"))?;
    }
}
