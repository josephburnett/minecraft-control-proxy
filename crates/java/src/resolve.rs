//! Upstream address resolution, the way the vanilla client does it.
//!
//! `host[:port]`: when the port is 25565 (given or defaulted) and the host is a name, the
//! client looks up the DNS SRV record `_minecraft._tcp.<host>` and, if one exists, connects to
//! its target and port instead (and puts that host and port in its handshake). Any other port
//! skips the lookup. The SRV query is a minimal hand-rolled DNS client over UDP to the first
//! `nameserver` in `/etc/resolv.conf`; when that fails the name is used as given.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Default Java Edition port.
pub const DEFAULT_PORT: u16 = 25565;

const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const TYPE_SRV: u16 = 33;

/// Parse `host:port`, `host`, `[v6]:port` or a bare IPv6 literal (port defaults to 25565).
pub fn parse_address(address: &str) -> Result<(String, u16), mccore::Error> {
    let address = address.trim();
    let bad = || mccore::Error::Invalid(format!("unparseable server address {address:?}"));
    let port = |p: &str| p.parse::<u16>().map_err(|_| bad());
    if let Some(rest) = address.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or_else(bad)?;
        let port = match after.strip_prefix(':') {
            Some(p) => port(p)?,
            None if after.is_empty() => DEFAULT_PORT,
            None => return Err(bad()),
        };
        return Ok((host.to_string(), port));
    }
    match address.rsplit_once(':') {
        _ if address.is_empty() => Err(bad()),
        // More than one colon without brackets: a bare IPv6 literal.
        Some((h, _)) if h.contains(':') => Ok((address.to_string(), DEFAULT_PORT)),
        Some((h, p)) if !h.is_empty() => Ok((h.to_string(), port(p)?)),
        Some(_) => Err(bad()),
        None => Ok((address.to_string(), DEFAULT_PORT)),
    }
}

/// Resolve a configured address to the host and port to connect to (SRV applied).
pub async fn resolve_address(address: &str) -> Result<(String, u16), mccore::Error> {
    let (host, port) = parse_address(address)?;
    if port != DEFAULT_PORT || host.parse::<IpAddr>().is_ok() || host == "localhost" {
        return Ok((host, port));
    }
    match srv_lookup(&format!("_minecraft._tcp.{host}")).await {
        Some((target, srv_port)) => {
            log::info!("SRV _minecraft._tcp.{host} -> {target}:{srv_port}");
            Ok((target, srv_port))
        }
        None => Ok((host, port)),
    }
}

fn nameserver() -> Option<IpAddr> {
    let conf = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    conf.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        (parts.next()? == "nameserver")
            .then(|| parts.next()?.split('%').next()?.parse().ok())
            .flatten()
    })
}

/// Build a DNS query for `name` (recursion desired).
pub fn build_query(id: u16, name: &str, qtype: u16) -> Option<Vec<u8>> {
    let mut q = Vec::with_capacity(name.len() + 18);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&1u16.to_be_bytes());
    Some(q)
}

/// Read a (possibly compressed) domain name at `pos`; returns the name and the offset after
/// it in the original position.
fn read_name(msg: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut end = None;
    for _ in 0..128 {
        let len = *msg.get(pos)? as usize;
        if len == 0 {
            return Some((labels.join("."), end.unwrap_or(pos + 1)));
        }
        if len & 0xc0 == 0xc0 {
            let ptr = ((len & 0x3f) << 8) | *msg.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = ptr;
            continue;
        }
        let label = msg.get(pos + 1..pos + 1 + len)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        pos += 1 + len;
    }
    None
}

fn u16_at(msg: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*msg.get(pos)?, *msg.get(pos + 1)?]))
}

/// SRV records `(priority, weight, port, target)` in a DNS response to query `id`.
pub fn parse_srv_response(id: u16, msg: &[u8]) -> Option<Vec<(u16, u16, u16, String)>> {
    if u16_at(msg, 0)? != id || msg.get(2)? & 0x80 == 0 {
        return None;
    }
    if msg.get(3)? & 0x0f != 0 {
        return Some(Vec::new()); // NXDOMAIN or other error
    }
    let qd = u16_at(msg, 4)?;
    let an = u16_at(msg, 6)?;
    let mut pos = 12;
    for _ in 0..qd {
        pos = read_name(msg, pos)?.1 + 4;
    }
    let mut out = Vec::new();
    for _ in 0..an {
        pos = read_name(msg, pos)?.1;
        let rtype = u16_at(msg, pos)?;
        let rdlen = u16_at(msg, pos + 8)? as usize;
        let rdata = pos + 10;
        if rtype == TYPE_SRV && rdlen >= 7 {
            let (target, _) = read_name(msg, rdata + 6)?;
            out.push((
                u16_at(msg, rdata)?,
                u16_at(msg, rdata + 2)?,
                u16_at(msg, rdata + 4)?,
                target,
            ));
        }
        pos = rdata + rdlen;
    }
    Some(out)
}

/// Look up an SRV record; the record with the lowest priority (then highest weight) wins.
pub async fn srv_lookup(name: &str) -> Option<(String, u16)> {
    let ns = nameserver()?;
    let id = (crate::crypto::new_verify_token()[0] as u16) << 8
        | crate::crypto::new_verify_token()[1] as u16;
    let query = build_query(id, name, TYPE_SRV)?;
    let bind: SocketAddr = if ns.is_ipv6() {
        "[::]:0".parse().ok()?
    } else {
        "0.0.0.0:0".parse().ok()?
    };
    let sock = tokio::net::UdpSocket::bind(bind).await.ok()?;
    sock.send_to(&query, (ns, 53)).await.ok()?;
    let mut buf = vec![0u8; 4096];
    let records = tokio::time::timeout(DNS_TIMEOUT, async {
        loop {
            let (n, from) = sock.recv_from(&mut buf).await.ok()?;
            if from.ip() != ns {
                continue;
            }
            if let Some(r) = parse_srv_response(id, &buf[..n]) {
                return Some(r);
            }
        }
    })
    .await
    .ok()??;
    records
        .into_iter()
        .filter(|r| !r.3.is_empty() && r.3 != ".")
        .min_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, _, port, target)| (target.trim_end_matches('.').to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_parsing() {
        assert_eq!(
            parse_address("play.example.net").unwrap(),
            ("play.example.net".into(), 25565)
        );
        assert_eq!(
            parse_address("1.2.3.4:25570").unwrap(),
            ("1.2.3.4".into(), 25570)
        );
        assert_eq!(
            parse_address("[2001:db8::1]:25571").unwrap(),
            ("2001:db8::1".into(), 25571)
        );
        assert_eq!(
            parse_address("[2001:db8::1]").unwrap(),
            ("2001:db8::1".into(), 25565)
        );
        assert_eq!(
            parse_address("2001:db8::1").unwrap(),
            ("2001:db8::1".into(), 25565)
        );
        assert!(parse_address("").is_err());
        assert!(parse_address("h:notaport").is_err());
        assert!(parse_address(":25565").is_err());
        assert!(parse_address("[::1]x").is_err());
    }

    #[test]
    fn srv_response_with_compression() {
        let id = 0x1234;
        let mut msg = build_query(id, "_minecraft._tcp.example.net", TYPE_SRV).unwrap();
        msg[2] = 0x81;
        msg[3] = 0x80;
        msg[7] = 2; // two answers
        for (prio, weight, port, target) in [(10u16, 5u16, 25570u16, "b"), (5, 1, 25566, "a")] {
            msg.extend_from_slice(&[0xc0, 12]); // name -> question
            msg.extend_from_slice(&TYPE_SRV.to_be_bytes());
            msg.extend_from_slice(&[0, 1, 0, 0, 0, 60]);
            // target "<x>.example.net" with "example.net" compressed (offset of "example").
            let rd: Vec<u8> = [
                &prio.to_be_bytes()[..],
                &weight.to_be_bytes(),
                &port.to_be_bytes(),
                &[1, target.as_bytes()[0]],
                &[0xc0, 12 + 1 + 10 + 1 + 4],
            ]
            .concat();
            msg.extend_from_slice(&(rd.len() as u16).to_be_bytes());
            msg.extend_from_slice(&rd);
        }
        let recs = parse_srv_response(id, &msg).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], (10, 5, 25570, "b.example.net".into()));
        assert_eq!(recs[1], (5, 1, 25566, "a.example.net".into()));
        assert!(parse_srv_response(id + 1, &msg).is_none());
        // Truncated input never panics.
        for cut in 0..msg.len() {
            let _ = parse_srv_response(id, &msg[..cut]);
        }
    }
}
