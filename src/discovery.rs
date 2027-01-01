use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// Parses the SLIM TLV response body (after the leading 'E' byte) and returns
/// the value of the `JSON` tag (the HTTP/JSON-RPC port) as a u16.
fn parse_json_port(buf: &[u8], len: usize) -> Option<u16> {
    let mut pos = 1; // skip the 'E' marker
    while pos + 5 <= len {
        let tag = &buf[pos..pos + 4];
        let field_len = buf[pos + 4] as usize;
        pos += 5;
        if pos + field_len > len {
            break;
        }
        if tag == b"JSON" {
            return std::str::from_utf8(&buf[pos..pos + field_len])
                .ok()
                .and_then(|s| s.parse().ok());
        }
        pos += field_len;
    }
    None
}

/// The UDP port LMS answers discovery packets on.
const DISCOVERY_PORT: u16 = 3483;
/// How long to keep listening for the configured server once another one has answered.
const PREFERRED_GRACE: Duration = Duration::from_millis(300);

/// Sends a discovery packet to every one of `targets`, repeatedly for late responders, and passes
/// each new server's (ip, http_port) to `on_reply`, which returns when to stop listening: the
/// deadline it was given, or an earlier one.
fn probe(
    targets: &[SocketAddr],
    timeout: Duration,
    mut on_reply: impl FnMut(IpAddr, u16, Instant) -> Instant,
) {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    if socket.set_broadcast(true).is_err() {
        return;
    }
    let packet = b"eIPAD\x00NAME\x00JSON\x00";
    let send = || {
        for target in targets {
            let _ = socket.send_to(packet, target);
        }
    };
    let resend_every = timeout / 5;
    let mut deadline = Instant::now() + timeout;
    let mut next_send = Instant::now();
    let mut seen: Vec<IpAddr> = Vec::new();
    let mut buf = [0u8; 512];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        if now >= next_send {
            send();
            next_send = now + resend_every;
        }
        // At least a millisecond: a zero read timeout is an error.
        let wait = next_send.min(deadline).saturating_duration_since(now);
        if socket.set_read_timeout(Some(wait.max(Duration::from_millis(1)))).is_err() {
            return;
        }
        match socket.recv_from(&mut buf) {
            Ok((len, src)) if len > 0 && buf[0] == b'E' && !seen.contains(&src.ip()) => {
                seen.push(src.ip());
                let port = parse_json_port(&buf, len).unwrap_or(9000);
                deadline = on_reply(src.ip(), port, deadline);
            }
            Ok(_) => {} // not a discovery reply, or a server we already have
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            // E.g. Windows reporting that nothing listens on one of the targets; others may answer.
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.filter(SocketAddr::is_ipv4).collect())
        .unwrap_or_default()
}

/// Collects the (ip, http_port) of all LMS servers that answer on `broadcast_addr` within the
/// timeout window.
pub fn discover_lms_all(broadcast_addr: &str, timeout: Duration) -> Vec<(String, u16)> {
    let mut found = Vec::new();
    probe(&resolve(broadcast_addr, DISCOVERY_PORT), timeout, |ip, port, deadline| {
        found.push((ip.to_string(), port));
        deadline
    });
    found
}

/// Looks for a server to connect to, and returns as soon as it has one. `configured` is the host
/// from the config file, if there is one: when that server answers the result is `None`, meaning
/// there is nothing to change, even if others answered first.
pub fn discover_lms(
    broadcast_addr: &str,
    configured: Option<&str>,
    timeout: Duration,
) -> Option<(String, u16)> {
    discover_on_port(broadcast_addr, configured, timeout, DISCOVERY_PORT)
}

fn discover_on_port(
    broadcast_addr: &str,
    configured: Option<&str>,
    timeout: Duration,
    udp_port: u16,
) -> Option<(String, u16)> {
    // Ask the configured server directly too: it may not be reachable by broadcast.
    let preferred = configured.map(|host| resolve(host, udp_port)).unwrap_or_default();
    let mut targets = resolve(broadcast_addr, udp_port);
    targets.extend(&preferred);

    let mut found = None;
    probe(&targets, timeout, |ip, port, deadline| {
        let now = Instant::now();
        if preferred.iter().any(|a| a.ip() == ip) {
            found = None;
            return now;
        }
        if found.is_none() {
            found = Some((ip.to_string(), port));
        }
        if preferred.is_empty() { now } else { deadline.min(now + PREFERRED_GRACE) }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server answering discovery packets on `ip`; returns its UDP port.
    fn responder(ip: &str, udp_port: u16, delay: Duration) -> u16 {
        let socket = UdpSocket::bind((ip, udp_port)).unwrap();
        let port = socket.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok((_, src)) = socket.recv_from(&mut buf) {
                std::thread::sleep(delay);
                let _ = socket.send_to(b"EJSON\x049001", src);
            }
        });
        port
    }

    // Regression: startup always waited the full two seconds, however fast the server answered.
    #[test]
    fn discovery_returns_as_soon_as_a_server_answers() {
        let port = responder("127.0.0.1", 0, Duration::ZERO);
        let start = Instant::now();
        let found = discover_on_port("127.0.0.1", None, Duration::from_secs(10), port);
        assert_eq!(found, Some(("127.0.0.1".into(), 9001)));
        assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
    }

    // Regression: whichever server answered first replaced the configured one, and was sent its
    // username and password.
    // 127.0.0.2 is only available without setup on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_configured_server_wins_over_a_faster_one() {
        let port = responder("127.0.0.1", 0, Duration::ZERO);
        let timeout = Duration::from_secs(10);
        let other = Some(("127.0.0.1".into(), 9001));
        assert_eq!(discover_on_port("127.0.0.1", Some("127.0.0.2"), timeout, port), other);
        responder("127.0.0.2", port, Duration::from_millis(50));
        assert_eq!(discover_on_port("127.0.0.1", Some("127.0.0.2"), timeout, port), None);
    }
}
