//! Server resource packs for the pictures: a pack a server pushes is downloaded once into a cache shared by every account
//! (named by its SHA-1), and each connection keeps the packs it was pushed in push order, so the renderer can layer them
//! over the game's own art.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use sha1::{Digest, Sha1};
use uuid::Uuid;

use crate::core::proxy::{Kind, Proxy};
use crate::core::{net, paths};

/// The largest pack that is downloaded.
pub const MAX_SIZE: u64 = 250 << 20;

const MAX_PACKS: usize = 20;
const MAX_CACHE: u64 = 1 << 30;
const MAX_ENTRIES: usize = 16;
const STALE_TEMP: Duration = Duration::from_secs(3600);

static SEEN: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
static BUSY: Mutex<Option<HashMap<String, Arc<Mutex<()>>>>> = Mutex::new(None);
static USED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
static TIDY: Once = Once::new();

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A pack in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    pub hash: String,
    pub path: PathBuf,
}

/// Keeps a cached pack from being pruned while it is held.
#[derive(Debug)]
pub struct Lease(String);

impl Lease {
    fn new(hash: &str) -> Self {
        *locked(&USED).get_or_insert_with(HashMap::new).entry(hash.to_owned()).or_insert(0) += 1;
        Self(hash.to_owned())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut used = locked(&USED);
        if let Some(map) = used.as_mut()
            && let Some(n) = map.get_mut(&self.0)
        {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.0);
            }
        }
    }
}

/// A pack in the cache that stays there while this is held.
#[derive(Debug)]
pub struct Fetched {
    pub cached: Cached,
    _lease: Lease,
}

impl Fetched {
    fn new(cached: Cached) -> Self {
        let lease = Lease::new(&cached.hash);
        Self { cached, _lease: lease }
    }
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

fn touch(path: &Path) {
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn tidy(dir: &Path) {
    if let Ok(listing) = std::fs::read_dir(dir) {
        for entry in listing.flatten() {
            let stale = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= STALE_TEMP);
            if stale && entry.file_name().to_str().is_some_and(|n| n.starts_with(".tmp")) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    prune(dir, MAX_PACKS, MAX_CACHE);
}

fn prune(dir: &Path, max_packs: usize, max_bytes: u64) {
    let Ok(listing) = std::fs::read_dir(dir) else { return };
    let mut packs: Vec<(SystemTime, u64, PathBuf, String)> = listing
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let hash = name.strip_suffix(".zip").filter(|h| valid(h))?.to_owned();
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), e.path(), hash))
        })
        .collect();
    packs.sort_by_key(|p| std::cmp::Reverse(p.0));
    let used = locked(&USED);
    let held: HashSet<&String> = used.iter().flat_map(|m| m.keys()).collect();
    let (mut count, mut bytes) = (0usize, 0u64);
    for (_, size, path, hash) in packs {
        if held.contains(&hash) || (count < max_packs && bytes.saturating_add(size) <= max_bytes) {
            count += 1;
            bytes = bytes.saturating_add(size);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The pack at `url`, from the cache when its hash is known and cached, else downloaded (through `proxy` when given),
/// at most [`MAX_SIZE`] bytes, and checked against `sha1` when the server gave one. Only http and https addresses are fetched.
/// The cache keeps a bounded number of packs, the least recently used going first, but never one that is held.
pub fn fetch(url: &str, sha1: Option<&str>, proxy: Option<&Proxy>) -> Result<Fetched> {
    let agent = net::agent(proxy.map(proxy_url).as_deref())?;
    let dir = cache_dir();
    TIDY.call_once(|| tidy(&dir));
    fetch_with(&agent, &dir, url, sha1, MAX_SIZE)
}

fn busy(url: &str) -> Arc<Mutex<()>> {
    Arc::clone(locked(&BUSY).get_or_insert_with(HashMap::new).entry(url.to_owned()).or_default())
}

fn idle(url: &str) {
    let mut busy = locked(&BUSY);
    if let Some(map) = busy.as_mut()
        && map.get(url).is_some_and(|l| Arc::strong_count(l) == 1)
    {
        map.remove(url);
    }
}

fn fetch_with(agent: &ureq::Agent, dir: &Path, url: &str, sha1: Option<&str>, cap: u64) -> Result<Fetched> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("the pack address is not http or https");
    }
    let gate = busy(url);
    let out = {
        let _one_at_a_time = locked(&gate);
        download(agent, dir, url, sha1, cap)
    };
    drop(gate);
    idle(url);
    out
}

fn download(agent: &ureq::Agent, dir: &Path, url: &str, sha1: Option<&str>, cap: u64) -> Result<Fetched> {
    let wanted = sha1.filter(|h| valid(h)).map(str::to_ascii_lowercase).or_else(|| locked(&SEEN).as_ref().and_then(|m| m.get(url).cloned()));
    if let Some(hash) = &wanted {
        let held = Fetched::new(Cached { hash: hash.clone(), path: dir.join(format!("{hash}.zip")) });
        if held.cached.path.is_file() {
            touch(&held.cached.path);
            return Ok(held);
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
    let held = Fetched::new(Cached { hash: hash.clone(), path: path.clone() });
    if path.is_file() {
        drop(tmp);
        touch(&path);
    } else {
        net::persist(tmp, &path)?;
    }
    locked(&SEEN).get_or_insert_with(HashMap::new).insert(url.to_owned(), hash);
    prune(dir, MAX_PACKS, MAX_CACHE);
    Ok(held)
}

enum State {
    Loading,
    Ready(Fetched),
    Failed,
}

struct Job {
    id: Uuid,
    url: String,
    hash: String,
    proxy: Option<Proxy>,
}

/// The packs a connection was pushed, in push order; one that is still downloading or failed does not count yet. It holds
/// at most [`MAX_ENTRIES`] packs, the oldest going first, and downloads them one at a time in push order; a push of an id
/// already waiting replaces it.
#[derive(Default)]
pub struct Stack {
    entries: Vec<(Uuid, State)>,
    next: VecDeque<Job>,
    running: bool,
}

impl Stack {
    /// Notes a pushed pack, which replaces an earlier push with the same id in place, and returns nothing to show until [`Stack::ready`].
    pub fn push(&mut self, id: Uuid) {
        match self.entries.iter_mut().find(|(i, _)| *i == id) {
            Some(entry) => entry.1 = State::Loading,
            None => {
                if self.entries.len() >= MAX_ENTRIES {
                    let (oldest, _) = self.entries.remove(0);
                    self.next.retain(|j| j.id != oldest);
                }
                self.entries.push((id, State::Loading));
            }
        }
    }

    /// Records how the download of pack `id` ended; a pack popped meanwhile stays gone.
    pub fn finish(&mut self, id: Uuid, result: Option<Fetched>) {
        if let Some(entry) = self.entries.iter_mut().find(|(i, _)| *i == id) {
            entry.1 = result.map_or(State::Failed, State::Ready);
        }
    }

    /// Removes pack `id`, or all packs for `None`.
    pub fn pop(&mut self, id: Option<Uuid>) {
        self.entries.retain(|(i, _)| id.is_some_and(|id| id != *i));
        self.next.retain(|j| id.is_some_and(|id| id != j.id));
    }

    /// The packs that are ready, in push order.
    pub fn ready(&self) -> Vec<Cached> {
        self.entries.iter().filter_map(|(_, s)| if let State::Ready(f) = s { Some(f.cached.clone()) } else { None }).collect()
    }

    fn enqueue(&mut self, job: Job) -> bool {
        let id = job.id;
        self.push(id);
        self.next.retain(|j| j.id != id);
        self.next.push_back(job);
        !std::mem::replace(&mut self.running, true)
    }

    fn dequeue(&mut self) -> Option<Job> {
        let job = self.next.pop_front();
        if job.is_none() {
            self.running = false;
        }
        job
    }
}

/// Fetches pushed pack `id` for `stack` in the background; at most one download runs per stack, and the packs pushed
/// meanwhile wait their turn.
pub fn download_for(stack: &Arc<Mutex<Stack>>, id: Uuid, url: String, hash: String, proxy: Option<Proxy>) {
    if !locked(stack).enqueue(Job { id, url, hash, proxy }) {
        return;
    }
    let worker = Arc::clone(stack);
    if std::thread::Builder::new().name("server-pack".into()).spawn(move || work(&worker)).is_err() {
        let mut stack = locked(stack);
        stack.running = false;
        while let Some(job) = stack.next.pop_front() {
            stack.finish(job.id, None);
        }
    }
}

fn work(stack: &Mutex<Stack>) {
    loop {
        let job = locked(stack).dequeue();
        let Some(job) = job else { return };
        let got = fetch(&job.url, Some(job.hash.as_str()).filter(|h| !h.is_empty()), job.proxy.as_ref());
        if let Err(e) = &got {
            eprintln!("server pack not downloaded: {e:#}");
        }
        locked(stack).finish(job.id, got.ok());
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
        let first = fetch_with(&agent(), dir.path(), &url, Some(&hash), MAX_SIZE).unwrap().cached;
        assert_eq!(first, Cached { hash: hash.clone(), path: dir.path().join(format!("{hash}.zip")) });
        assert_eq!(std::fs::read(&first.path).unwrap(), body);
        let again = fetch_with(&agent(), dir.path(), &url, Some(&hash.to_uppercase()), MAX_SIZE).unwrap().cached;
        assert_eq!(again, first, "the cache answers without the server, which served only once");
    }

    #[test]
    fn a_pack_without_a_hash_is_remembered_by_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"no hash given".to_vec();
        let url = serve(body.clone(), 1);
        let first = fetch_with(&agent(), dir.path(), &url, None, MAX_SIZE).unwrap().cached;
        assert_eq!(first.hash, sha(&body));
        assert_eq!(fetch_with(&agent(), dir.path(), &url, Some("not a hash"), MAX_SIZE).unwrap().cached, first);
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
        let cached = |n: &str| Some(Fetched::new(Cached { hash: n.into(), path: PathBuf::from(n) }));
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

    fn job(id: u128) -> Job {
        Job { id: Uuid::from_u128(id), url: format!("http://h/{id}"), hash: String::new(), proxy: None }
    }

    #[test]
    fn a_burst_of_pushes_downloads_one_at_a_time_in_push_order_and_the_same_id_waits_once() {
        let mut stack = Stack::default();
        assert!(stack.enqueue(job(1)), "the first push starts a worker");
        assert!(!stack.enqueue(job(2)));
        assert!(!stack.enqueue(job(3)), "a worker is already on its way");
        assert!(!stack.enqueue(job(2)), "pushing an id again does not queue it twice");
        let mut order = Vec::new();
        while let Some(next) = stack.dequeue() {
            stack.finish(next.id, Some(Fetched::new(Cached { hash: format!("p{}", next.id.as_u128()), path: PathBuf::new() })));
            order.push(next.id.as_u128());
        }
        assert_eq!(order, [1, 3, 2], "a re-pushed pack goes to the back");
        assert_eq!(stack.ready().iter().map(|c| c.hash.as_str()).collect::<Vec<_>>(), ["p1", "p2", "p3"], "every pack of the burst shows, in the order first pushed");
        assert!(stack.enqueue(job(4)), "an idle stack starts a new worker");
        stack.pop(Some(Uuid::from_u128(4)));
        assert!(stack.dequeue().is_none(), "a popped pack is not downloaded");
    }

    #[test]
    fn the_download_queue_is_bounded_and_drops_the_oldest_push() {
        let mut stack = Stack::default();
        for i in 0..(MAX_ENTRIES as u128 + 5) {
            stack.enqueue(job(i));
        }
        assert_eq!(stack.next.len(), MAX_ENTRIES);
        assert_eq!(stack.entries.len(), MAX_ENTRIES);
        assert_eq!(stack.dequeue().map(|j| j.id.as_u128()), Some(5));
    }

    #[test]
    fn a_stack_keeps_a_bounded_number_of_packs_and_drops_the_oldest() {
        let mut stack = Stack::default();
        for i in 0..(MAX_ENTRIES as u128 + 5) {
            stack.push(Uuid::from_u128(i));
        }
        assert_eq!(stack.entries.len(), MAX_ENTRIES);
        assert_eq!(stack.entries[0].0, Uuid::from_u128(5));
    }

    fn plant(dir: &Path, name: &str, size: usize, age: u64) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, vec![0; size]).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
        path
    }

    fn named(n: u8) -> String {
        format!("{}{n:02x}.zip", "a".repeat(38))
    }

    #[test]
    fn the_cache_drops_the_least_recently_used_packs_by_count_and_bytes_but_keeps_one_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..5).map(|n| plant(dir.path(), &named(n), 10, 1000 - u64::from(n) * 100)).collect();
        let other = plant(dir.path(), "notes.txt", 10, 5000);
        let hash = |n: u8| named(n).trim_end_matches(".zip").to_owned();
        let lease = Lease::new(&hash(0));
        prune(dir.path(), 2, u64::MAX);
        let kept: Vec<bool> = paths.iter().map(|p| p.exists()).collect();
        assert_eq!(kept, [true, false, false, true, true], "the oldest is in use, then the two newest");
        assert!(other.exists(), "only packs are pruned");
        drop(lease);
        prune(dir.path(), 10, 20);
        let kept: Vec<bool> = paths.iter().map(|p| p.exists()).collect();
        assert_eq!(kept, [false, false, false, true, true], "bytes bound it too, newest first");
    }

    #[test]
    fn stale_leftovers_of_aborted_downloads_go_at_start_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let leftover = plant(dir.path(), ".tmpAbC123", 100, 7200);
        let fresh = plant(dir.path(), ".tmpXyZ789", 100, 10);
        let pack = plant(dir.path(), &named(1), 10, 10);
        tidy(dir.path());
        assert!(!leftover.exists() && pack.exists(), "packs stay");
        assert!(fresh.exists(), "a download that is still writing stays");
    }

    #[test]
    fn a_pack_that_is_already_cached_under_its_hash_is_reused_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"same bytes from two addresses".to_vec();
        let (one, two) = (serve(body.clone(), 1), serve(body.clone(), 1));
        let first = fetch_with(&agent(), dir.path(), &one, None, MAX_SIZE).unwrap();
        let second = fetch_with(&agent(), dir.path(), &two, None, MAX_SIZE).unwrap();
        assert_eq!(first.cached, second.cached);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_slow_download_does_not_hold_up_another_address() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = format!("http://{}/slow.zip", listener.local_addr().unwrap());
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (accepted_tx, accepted) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut seen = [0u8; 2048];
            let _ = stream.read(&mut seen);
            let _ = accepted_tx.send(());
            let _ = wait.recv();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        });
        let path = dir.path().to_path_buf();
        let stuck = std::thread::spawn({
            let path = path.clone();
            move || fetch_with(&agent(), &path, &slow, None, MAX_SIZE).is_ok()
        });
        accepted.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        let quick = serve(b"quick".to_vec(), 1);
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(fetch_with(&agent(), &path, &quick, None, MAX_SIZE).is_ok());
        });
        let finished = done.recv_timeout(std::time::Duration::from_secs(10));
        let _ = release.send(());
        assert_eq!(finished, Ok(true), "the quick pack came while the slow one was still open");
        assert!(stuck.join().unwrap());
    }
}
