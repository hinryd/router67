use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const HOSTS_PATH: &str = "/etc/hosts";
const BEGIN_MARKER: &str = "# BEGIN router67";
const END_MARKER: &str = "# END router67";

pub fn hosts_path() -> PathBuf {
    PathBuf::from(HOSTS_PATH)
}

pub fn write_block(path: &Path, ip: IpAddr, hostnames: &[String]) -> Result<()> {
    let existing = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    let stripped = strip_block(&existing);
    let block = render_block(ip, hostnames);
    let mut new_contents = stripped.trim_end().to_string();
    if !new_contents.is_empty() {
        new_contents.push('\n');
    }
    new_contents.push_str(&block);
    new_contents.push('\n');
    write_atomic(path, &new_contents)
}

pub fn remove_block(path: &Path) -> Result<()> {
    let existing = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    let stripped = strip_block(&existing);
    let mut new_contents = stripped.trim_end().to_string();
    new_contents.push('\n');
    write_atomic(path, &new_contents)
}

fn render_block(ip: IpAddr, hostnames: &[String]) -> String {
    let mut s = String::new();
    s.push_str(BEGIN_MARKER);
    s.push('\n');
    for host in hostnames {
        s.push_str(&format!("{ip} {host}\n"));
    }
    s.push_str(END_MARKER);
    s
}

fn strip_block(contents: &str) -> String {
    let mut out = String::with_capacity(contents.len());
    let mut in_block = false;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed == BEGIN_MARKER {
            in_block = true;
            continue;
        }
        if trimmed == END_MARKER {
            in_block = false;
            continue;
        }
        if in_block {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("/"));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".router67-{}-{}-{:?}-{}.tmp",
        file_name,
        std::process::id(),
        std::thread::current().id(),
        nanos,
    ));
    std::fs::write(&tmp, contents)
        .with_context(|| format!("writing tmp file {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("renaming {} -> {}", tmp.display(), path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn tmp_file(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("router67-hosts-test-{}-{name}", std::process::id()));
        p
    }

    fn seed(path: &Path, body: &str) {
        std::fs::write(path, body).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn writes_block_preserving_original_lines() {
        let path = tmp_file("preserve");
        seed(
            &path,
            "127.0.0.1 localhost\n255.255.255.255 broadcasthost\n",
        );
        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 67, 1));
        write_block(&path, ip, &["api.anthropic.com".into()]).unwrap();
        let out = read(&path);
        assert!(out.contains("127.0.0.1 localhost"));
        assert!(out.contains(BEGIN_MARKER));
        assert!(out.contains("127.0.67.1 api.anthropic.com"));
        assert!(out.contains(END_MARKER));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn rewriting_replaces_old_block() {
        let path = tmp_file("rewrite");
        seed(&path, "127.0.0.1 localhost\n");
        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 67, 1));
        write_block(&path, ip, &["a.example".into()]).unwrap();
        write_block(&path, ip, &["b.example".into()]).unwrap();
        let out = read(&path);
        assert!(!out.contains("a.example"));
        assert!(out.contains("b.example"));
        assert_eq!(out.matches(BEGIN_MARKER).count(), 1);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn remove_block_leaves_original_intact() {
        let path = tmp_file("remove");
        seed(&path, "127.0.0.1 localhost\n::1 localhost\n");
        let ip = IpAddr::V4(Ipv4Addr::new(127, 0, 67, 1));
        write_block(&path, ip, &["x.example".into()]).unwrap();
        remove_block(&path).unwrap();
        let out = read(&path);
        assert!(out.contains("127.0.0.1 localhost"));
        assert!(out.contains("::1 localhost"));
        assert!(!out.contains(BEGIN_MARKER));
        assert!(!out.contains("x.example"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn remove_block_is_noop_when_absent() {
        let path = tmp_file("noop");
        seed(&path, "127.0.0.1 localhost\n");
        remove_block(&path).unwrap();
        assert_eq!(read(&path).trim(), "127.0.0.1 localhost");
        std::fs::remove_file(&path).ok();
    }
}
