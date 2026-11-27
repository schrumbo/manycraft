//! Server resource packs for the pictures: a pack a server pushes is downloaded once into a cache shared by every account
//! (named by its SHA-1), and each connection keeps the packs it was pushed in push order, so the renderer can layer them
//! over the game's own art.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use sha1::{Digest, Sha1};
use uuid::Uuid;

use crate::core::proxy::{Kind, Proxy};
use crate::core::{net, paths};

/// The largest pack that is downloaded.
pub const MAX_SIZE: u64 = 250 << 20;

static SEEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
static BUSY: Mutex<()> = Mutex::new(());

/// A pack in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    pub hash: String,
    pub path: PathBuf,
}

/// The folder the downloaded packs live in.
pub fn cache_dir() -> PathBuf {
    paths::data_dir().join("server-packs")
}

fn valid(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn escaped(part: &str) -> String {
    part.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

fn proxy_url(p: &Proxy) -> String {
    let scheme = match p.kind {
        Kind::Socks => "socks5",
        Kind::Http => "http",
    };
    let auth = match (&p.user, &p.pass) {
        (Some(user), Some(pass)) => format!("{}:{}@", escaped(user), escaped(pass)),
        (Some(user), None) => format!("{}@", escaped(user)),
        _ => String::new(),
    };
    format!("{scheme}://{auth}{}:{}", p.host, p.port)
}

/// The pack at `url`, from the cache when its hash is known and cached, else downloaded (through `proxy` when given),
/// at most [`MAX_SIZE`] bytes, and checked against `sha1` when the server gave one. Only http and https addresses are fetched.
pub fn fetch(url: &str, sha1: Option<&str>, proxy: Option<&Proxy>) -> Result<Cached> {
    let agent = net::agent(proxy.map(proxy_url).as_deref())?;
    fetch_with(&agent, &cache_dir(), url, sha1, MAX_SIZE)
}

fn fetch_with(agent: &ureq::Agent, dir: &Path, url: &str, sha1: Option<&str>, cap: u64) -> Result<Cached> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("the pack address is not http or https");
    }
    let _one_at_a_time = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
    let wanted = sha1.filter(|h| valid(h)).map(str::to_ascii_lowercase).or_else(|| SEEN.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|m| m.get(url).cloned()));
    if let Some(hash) = &wanted {
        let path = dir.join(format!("{hash}.zip"));
        if path.is_file() {
            return Ok(Cached { hash: hash.clone(), path });
        }
    }
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut res = agent.get(url).call().context("the pack did not download")?;
    if res.headers().get("content-length").and_then(|l| l.to_str().ok()).and_then(|l| l.parse::<u64>().ok()).is_some_and(|n| n > cap) {
        bail!("the pack is larger than {} MB", cap >> 20);
    }
    let mut reader = res.body_mut().with_config().limit(cap).reader();
    let mut tmp = tempfile::NamedTempFile::new_in(dir).context("cannot write the pack")?;
    let mut hasher = Sha1::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).context("the pack did not download completely, or is too large")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        tmp.write_all(&buf[..n]).context("cannot write the pack")?;
    }
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if let Some(given) = sha1.filter(|h| valid(h))
        && !given.eq_ignore_ascii_case(&hash)
    {
        bail!("the pack does not match the hash the server gave");
    }
    let path = dir.join(format!("{hash}.zip"));
    tmp.persist(&path).map_err(|e| e.error).with_context(|| format!("cannot write {}", path.display()))?;
    SEEN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(url.to_owned(), hash.clone());
    Ok(Cached { hash, path })
}

enum State {
    Loading,
    Ready(Cached),
    Failed,
}

/// The packs a connection was pushed, in push order; one that is still downloading or failed does not count yet.
#[derive(Default)]
pub struct Stack {
    entries: Vec<(Uuid, State)>,
}

impl Stack {
    /// Notes a pushed pack, which replaces an earlier push with the same id in place, and returns nothing to show until [`Stack::ready`].
    pub fn push(&mut self, id: Uuid) {
        match self.entries.iter_mut().find(|(i, _)| *i == id) {
            Some(entry) => entry.1 = State::Loading,
            None => self.entries.push((id, State::Loading)),
        }
    }

    /// Records how the download of pack `id` ended; a pack popped meanwhile stays gone.
    pub fn finish(&mut self, id: Uuid, result: Option<Cached>) {
        if let Some(entry) = self.entries.iter_mut().find(|(i, _)| *i == id) {
            entry.1 = result.map_or(State::Failed, State::Ready);
        }
    }

    /// Removes pack `id`, or all packs for `None`.
    pub fn pop(&mut self, id: Option<Uuid>) {
        self.entries.retain(|(i, _)| id.is_some_and(|id| id != *i));
    }

    /// The packs that are ready, in push order.
    pub fn ready(&self) -> Vec<Cached> {
        self.entries.iter().filter_map(|(_, s)| if let State::Ready(c) = s { Some(c.clone()) } else { None }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve(body: Vec<u8>, times: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pack.zip", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for _ in 0..times {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut seen = [0u8; 2048];
                let _ = stream.read(&mut seen);
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        url
    }

    fn sha(bytes: &[u8]) -> String {
        Sha1::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn agent() -> ureq::Agent {
        net::agent(None).unwrap()
    }

    #[test]
    fn a_pack_downloads_once_and_is_named_by_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"PK pack bytes".to_vec();
        let url = serve(body.clone(), 1);
        let hash = sha(&body);
        let first = fetch_with(&agent(), dir.path(), &url, Some(&hash), MAX_SIZE).unwrap();
        assert_eq!(first, Cached { hash: hash.clone(), path: dir.path().join(format!("{hash}.zip")) });
        assert_eq!(std::fs::read(&first.path).unwrap(), body);
        let again = fetch_with(&agent(), dir.path(), &url, Some(&hash.to_uppercase()), MAX_SIZE).unwrap();
        assert_eq!(again, first, "the cache answers without the server, which served only once");
    }

    #[test]
    fn a_pack_without_a_hash_is_remembered_by_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"no hash given".to_vec();
        let url = serve(body.clone(), 1);
        let first = fetch_with(&agent(), dir.path(), &url, None, MAX_SIZE).unwrap();
        assert_eq!(first.hash, sha(&body));
        assert_eq!(fetch_with(&agent(), dir.path(), &url, Some("not a hash"), MAX_SIZE).unwrap(), first);
    }

    #[test]
    fn a_pack_with_the_wrong_hash_too_large_or_from_a_file_address_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let url = serve(b"abc".to_vec(), 1);
        let wrong = fetch_with(&agent(), dir.path(), &url, Some(&"0".repeat(40)), MAX_SIZE).unwrap_err();
        assert!(format!("{wrong:#}").contains("hash"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "nothing wrong stays in the cache");
        let big = serve(vec![1; 4096], 1);
        assert!(fetch_with(&agent(), dir.path(), &big, None, 1024).is_err());
        assert!(fetch_with(&agent(), dir.path(), "file:///etc/passwd", None, MAX_SIZE).is_err());
    }

    #[test]
    fn a_stack_keeps_push_order_whatever_finishes_first_and_a_pop_removes() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let cached = |n: &str| Some(Cached { hash: n.into(), path: PathBuf::from(n) });
        let mut stack = Stack::default();
        for id in [a, b, c] {
            stack.push(id);
        }
        assert!(stack.ready().is_empty());
        stack.finish(c, cached("c"));
        stack.finish(a, cached("a"));
        stack.finish(b, None);
        assert_eq!(stack.ready().iter().map(|c| c.hash.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        stack.push(b);
        stack.finish(b, cached("b2"));
        assert_eq!(stack.ready().iter().map(|c| c.hash.as_str()).collect::<Vec<_>>(), ["a", "b2", "c"]);
        stack.pop(Some(b));
        stack.finish(b, cached("late"));
        assert_eq!(stack.ready().len(), 2, "a download that ends after its pop does not come back");
        stack.pop(None);
        assert!(stack.ready().is_empty());
    }

    #[test]
    fn proxies_reach_the_agent_as_urls_with_escaped_sign_in() {
        let p = Proxy { kind: Kind::Socks, host: "h".into(), port: 1080, user: Some("us@r".into()), pass: Some("p:ss".into()) };
        assert_eq!(proxy_url(&p), "socks5://us%40r:p%3Ass@h:1080");
        assert_eq!(proxy_url(&Proxy { kind: Kind::Http, host: "h".into(), port: 8, user: None, pass: None }), "http://h:8");
    }
}
