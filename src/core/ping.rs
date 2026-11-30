//! Whether a Minecraft server is up, and what its server list entry shows: one status ping, the request the server list sends, without signing in.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use image::{ImageFormat, ImageReader, Limits};
use serde_json::Value;

use super::motd::{self, Span};
use super::proxy::{self, Proxy};

const TIMEOUT: Duration = Duration::from_secs(3);
const DEADLINE: Duration = Duration::from_secs(5);
const ICON_SIDE: u32 = 64;
const ICON_ALLOC: u64 = 1 << 20;
const PROTOCOL: i32 = 767;
const MAX_REPLY: usize = 4 << 20;

/// What a server's status reply shows in the server list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub motd: Vec<Span>,
    pub online: Option<u32>,
    pub max: Option<u32>,
    pub version: String,
    /// The server's own PNG icon.
    pub icon: Option<Vec<u8>>,
    /// The round trip of the ping, in milliseconds.
    pub ping_ms: Option<u32>,
}

/// Whether `server` answers a status ping, through `proxy` when given. Blocks for a few seconds at most: call it off the UI thread.
pub fn answers(server: &str, proxy: Option<&Proxy>) -> bool {
    probe(server, proxy, DEADLINE, |stream, host, port, by| begin(stream, host, port, by).filter(|(_, len)| *len > 1).map(|_| ())).is_some()
}

/// The status of `server`, through `proxy` when given, or None when it does not answer within a few seconds. Blocks: call it off the UI thread.
pub fn query(server: &str, proxy: Option<&Proxy>) -> Option<Status> {
    query_within(server, proxy, DEADLINE)
}

fn query_within(server: &str, proxy: Option<&Proxy>, within: Duration) -> Option<Status> {
    probe(server, proxy, within, |stream, host, port, by| {
        let (mut stream, len) = begin(stream, host, port, by)?;
        let body = read_body(&mut stream, len, by)?;
        let mut json = &body[..];
        let size = usize::try_from(read_varint(&mut json)?).ok().filter(|n| *n <= json.len())?;
        let mut status = parse(&json[..size])?;
        status.ping_ms = round_trip(&mut stream, by);
        Some(status)
    })
}

/// The picture of a server icon as width, height and RGBA, or None unless it is a PNG of at most 64 by 64 pixels, the only size the game accepts.
pub fn icon(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let image = decode_icon(png).ok()?.into_rgba8();
    Some((image.width(), image.height(), image.into_raw()))
}

fn decode_icon(png: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(ICON_SIDE);
    limits.max_image_height = Some(ICON_SIDE);
    limits.max_alloc = Some(ICON_ALLOC);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(png), ImageFormat::Png);
    reader.limits(limits);
    reader.decode()
}

struct Timed<'a> {
    stream: &'a mut TcpStream,
    by: Instant,
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left.min(TIMEOUT)))?;
        self.stream.read(buf)
    }
}

fn probe<T>(server: &str, proxy: Option<&Proxy>, within: Duration, ask: impl Fn(TcpStream, &str, u16, Instant) -> Option<T>) -> Option<T> {
    let by = Instant::now() + within;
    let (host, _) = super::fleet::split_server(server).ok()?;
    let addrs = super::fleet::resolve_all(server).ok()?;
    addrs.into_iter().take(2).find_map(|addr| {
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let stream = match proxy {
            Some(p) => proxy::tunnel(p, addr),
            None => TcpStream::connect_timeout(&addr, left.min(TIMEOUT)).ok(),
        };
        ask(stream?, &host, addr.port(), by)
    })
}

fn packet(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(&mut out, i32::try_from(body.len()).unwrap_or(0));
    out.extend_from_slice(body);
    out
}

fn begin(mut stream: TcpStream, host: &str, port: u16, by: Instant) -> Option<(TcpStream, usize)> {
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    let mut body = Vec::new();
    varint(&mut body, 0);
    varint(&mut body, PROTOCOL);
    varint(&mut body, i32::try_from(host.len()).unwrap_or(0));
    body.extend_from_slice(host.as_bytes());
    body.extend_from_slice(&port.to_be_bytes());
    varint(&mut body, 1);
    let mut out = packet(&body);
    out.extend_from_slice(&[1, 0]);
    stream.write_all(&out).ok()?;
    let mut timed = Timed { stream: &mut stream, by };
    let len = usize::try_from(read_varint(&mut timed)?).ok()?;
    let first = read_varint(&mut timed)?;
    (first == 0).then_some((stream, len))
}

fn read_body(stream: &mut TcpStream, len: usize, by: Instant) -> Option<Vec<u8>> {
    let rest = len.checked_sub(1).filter(|n| *n <= MAX_REPLY)?;
    let mut body = vec![0u8; rest];
    Timed { stream, by }.read_exact(&mut body).ok()?;
    Some(body)
}

fn round_trip(stream: &mut TcpStream, by: Instant) -> Option<u32> {
    let mut body = vec![1];
    body.extend_from_slice(&[0; 8]);
    let start = Instant::now();
    stream.write_all(&packet(&body)).ok()?;
    let mut timed = Timed { stream, by };
    read_varint(&mut timed)?;
    (read_varint(&mut timed)? == 1).then(|| u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX))
}

fn parse(json: &[u8]) -> Option<Status> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let count = |key: &str| v.pointer(&format!("/players/{key}")).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let icon = v.get("favicon").and_then(Value::as_str).and_then(|s| s.split_once(',')).and_then(|(_, data)| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()
    });
    Some(Status {
        motd: v.get("description").map(motd::component).unwrap_or_default(),
        online: count("online"),
        max: count("max"),
        version: v.pointer("/version/name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        icon,
        ping_ms: None,
    })
}

fn varint(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        if v & !0x7f == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v & 0x7f | 0x80) as u8);
        v >>= 7;
    }
}

fn read_varint(stream: &mut impl Read) -> Option<i32> {
    let mut value = 0u32;
    for i in 0..5 {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).ok()?;
        value |= u32::from(byte[0] & 0x7f) << (7 * i);
        if byte[0] & 0x80 == 0 {
            return Some(value as i32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::net::{SocketAddr, TcpListener};

    use super::*;

    fn server(answer: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else { return };
            let len = read_varint(&mut s).unwrap();
            let mut body = vec![0u8; usize::try_from(len).unwrap()];
            s.read_exact(&mut body).unwrap();
            assert_eq!(body[0], 0, "a handshake");
            assert_eq!(*body.last().unwrap(), 1, "asks for the status");
            let mut request = [0u8; 2];
            s.read_exact(&mut request).unwrap();
            assert_eq!(request, [1, 0]);
            if answer {
                let json = br#"{"version":{"name":"1.21","protocol":767}}"#;
                let mut body = vec![0];
                varint(&mut body, json.len() as i32);
                body.extend_from_slice(json);
                let mut packet = Vec::new();
                varint(&mut packet, body.len() as i32);
                packet.extend_from_slice(&body);
                s.write_all(&packet).unwrap();
            }
        });
        format!("127.0.0.1:{port}")
    }

    #[test]
    fn varints_round_trip() {
        for v in [0, 1, 127, 128, 300, 25565, 767, i32::MAX, -1] {
            let mut out = Vec::new();
            varint(&mut out, v);
            assert_eq!(read_varint(&mut out.as_slice()), Some(v));
        }
    }

    #[test]
    fn a_server_that_answers_the_status_ping_is_up() {
        assert!(answers(&server(true), None));
    }

    #[test]
    fn a_silent_or_closed_port_is_down() {
        assert!(!answers(&server(false), None));
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(!answers(&closed.to_string(), None));
        assert!(!answers("not a server", None));
    }

    #[test]
    fn the_ping_goes_through_a_socks_proxy() {
        let target = server(true);
        let to: SocketAddr = target.parse().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut hello = [0u8; 3];
            s.read_exact(&mut hello).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut connect = [0u8; 10];
            s.read_exact(&mut connect).unwrap();
            assert_eq!(&connect[..4], &[5, 1, 0, 1]);
            assert_eq!(u16::from_be_bytes([connect[8], connect[9]]), to.port());
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            let mut up = TcpStream::connect(to).unwrap();
            let mut down = s.try_clone().unwrap();
            let mut back = up.try_clone().unwrap();
            std::thread::spawn(move || std::io::copy(&mut back, &mut down));
            let _ = std::io::copy(&mut s, &mut up);
        });
        let p = proxy::parse(&format!("socks5://127.0.0.1:{port}")).unwrap();
        assert!(answers(&target, Some(&p)));
    }

    fn full_server(json: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else { return };
            let len = read_varint(&mut s).unwrap();
            let mut body = vec![0u8; usize::try_from(len).unwrap()];
            s.read_exact(&mut body).unwrap();
            let mut request = [0u8; 2];
            s.read_exact(&mut request).unwrap();
            let mut body = vec![0];
            varint(&mut body, json.len() as i32);
            body.extend_from_slice(json.as_bytes());
            s.write_all(&packet(&body)).unwrap();
            let len = read_varint(&mut s).unwrap();
            let mut ping = vec![0u8; usize::try_from(len).unwrap()];
            s.read_exact(&mut ping).unwrap();
            s.write_all(&packet(&ping)).unwrap();
        });
        format!("127.0.0.1:{port}")
    }

    #[test]
    fn the_status_gives_motd_players_icon_and_ping() {
        use base64::Engine;
        let png = [0x89, b'P', b'N', b'G', 1, 2, 3];
        let icon = base64::engine::general_purpose::STANDARD.encode(png);
        let json = format!(
            r#"{{"version":{{"name":"1.21.4","protocol":769}},"players":{{"max":20,"online":3}},"description":{{"text":"Hi ","color":"gold","extra":["§cthere"]}},"favicon":"data:image/png;base64,{icon}"}}"#
        );
        let status = query(&full_server(json), None).unwrap();
        assert_eq!(status.motd.iter().map(|s| s.text.as_str()).collect::<String>(), "Hi there");
        assert_eq!(status.motd[0].color, Some((0xff, 0xaa, 0x00)));
        assert_eq!((status.online, status.max), (Some(3), Some(20)));
        assert_eq!(status.version, "1.21.4");
        assert_eq!(status.icon.as_deref(), Some(&png[..]));
        assert!(status.ping_ms.is_some());
    }

    #[test]
    fn a_status_without_details_still_counts() {
        let status = query(&full_server("{}".into()), None).unwrap();
        assert!(status.motd.is_empty() && status.online.is_none() && status.icon.is_none());
        assert!(query(&full_server("not json".into()), None).is_none());
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(query(&closed.to_string(), None).is_none());
    }

    fn dripping_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut request = [0u8; 64];
            let _ = s.read(&mut request);
            let mut reply = Vec::new();
            varint(&mut reply, 100_000);
            reply.push(0);
            reply.extend(std::iter::repeat_n(b' ', 99_000));
            for byte in reply.into_iter().take(100) {
                if s.write_all(&[byte]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        format!("127.0.0.1:{port}")
    }

    #[test]
    fn a_server_that_drips_bytes_is_given_up_at_the_deadline() {
        let start = Instant::now();
        assert!(query_within(&dripping_server(), None, Duration::from_millis(700)).is_none());
        assert!(start.elapsed() < Duration::from_millis(2500), "took {:?}", start.elapsed());
    }

    fn png(side: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(side, side, image::Rgba([1, 2, 3, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = 0xffff_ffffu32;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&(!crc).to_be_bytes());
    }

    #[test]
    fn an_icon_is_decoded_only_up_to_64_pixels() {
        assert_eq!(icon(&png(64)).map(|(w, h, rgba)| (w, h, rgba.len())), Some((64, 64, 64 * 64 * 4)));
        assert!(icon(&png(65)).is_none());
        assert!(icon(&png(128)).is_none());
        assert!(icon(b"not a png").is_none());
    }

    #[test]
    fn a_huge_icon_header_is_refused_before_anything_is_allocated() {
        let mut header = Vec::new();
        header.extend_from_slice(&22000u32.to_be_bytes());
        header.extend_from_slice(&22000u32.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut bomb = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        chunk(&mut bomb, b"IHDR", &header);
        chunk(&mut bomb, b"IDAT", &[]);
        assert!(matches!(decode_icon(&bomb), Err(image::ImageError::Limits(_))));
        assert!(icon(&bomb).is_none());
    }
}
