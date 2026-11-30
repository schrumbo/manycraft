//! Link between the manager and the companion mod in each instance: newline-delimited JSON over local TCP,
//! plus a preview file the mod writes and the manager reads.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::batch::{Background, Packs};
use super::place::Mode;

const PREVIEW_MAGIC: u32 = 0x4D43_5056;
const PREVIEW_HEADER: usize = 16;
const MAX_PREVIEW_SIDE: u32 = 4096;
const MAX_LINE: u64 = 64 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// What an instance is doing, as reported by its companion mod.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateKind {
    Menu,
    Connecting,
    Queue,
    Playing,
    Disconnected,
    Dead,
    /// The server offers a resource pack and the game holds the offer until the user answers it.
    Offer,
}

/// A resource pack a server offers, held for the user's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// The offer the answer names, so a late answer to an older offer does nothing.
    pub id: String,
    /// Whether the server lets nobody in who declines.
    #[serde(default)]
    pub required: bool,
    /// What the server says about the pack.
    #[serde(default)]
    pub text: Option<String>,
}

impl Offer {
    /// Whether this is a server's code of conduct, which only the user may accept, not a resource pack.
    pub fn is_conduct(&self) -> bool {
        crate::core::headless::conduct(self).is_some()
    }
}

/// Why a connection dropped, as the mod's classifier read the disconnect screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisconnectCause {
    Banned,
    Whitelist,
    ServerFull,
    Kicked,
    ServerDown,
    Auth,
    Duplicate,
    /// The server requires a resource pack the batch declines.
    PackDeclined,
    #[serde(other)]
    Unknown,
}

/// Kind of a chat line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    System,
    Player,
    /// Read like `Player`; old agents still send it.
    Whisper,
}

/// What became of a chat line the user typed: it went to the server, or it did not and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "why", rename_all = "snake_case")]
pub enum ChatOutcome {
    /// Written to the server's connection; whether the server ran it is its own business.
    Sent,
    /// Handed to a game that cannot say whether it went out.
    Unconfirmed,
    Refused(ChatRefusal),
}

/// Why a chat line did not go out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRefusal {
    /// The account is not on a server (still joining, in a menu, switching server).
    NotInGame,
    /// Longer than the game allows (256 characters).
    TooLong,
    /// Holds characters the server refuses.
    BadText,
    /// The account disconnected before its turn came.
    Dropped,
    /// The account is not running and nothing brings it back by itself.
    NotRunning,
    /// The line waited for the account to get on a server and it never did in time.
    Expired,
    /// A click asked for a command whose arguments the game signs, and a click never signs.
    Signed,
    /// The connection failed while writing it, or a newer game reports a reason this version does not know.
    #[serde(other)]
    Failed,
}

/// Hotkey actions the mod forwards from inside the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    Next,
    Prev,
    NextAttention,
    Grid,
}

/// Messages from the mod to the manager.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromMod {
    Hello { instance: String, token: String, pid: u32, mod_version: String },
    State { kind: StateKind, server: Option<String>, reason: Option<String>, #[serde(default)] cause: Option<DisconnectCause>, #[serde(default, skip_serializing_if = "Option::is_none")] offer: Option<Offer> },
    /// A chat line: its sender and words, and with a current agent the whole line as the game shows it.
    Chat { kind: ChatKind, from: Option<String>, text: String, #[serde(default, skip_serializing_if = "Vec::is_empty")] runs: Vec<crate::core::chat_text::Run> },
    Preview { seq: u32, w: u32, h: u32 },
    /// What became of the line sent as [`ToMod::ChatLine`] `id`.
    ChatOutcome { id: u64, outcome: ChatOutcome },
    Hotkey { action: HotkeyAction },
    Window { visible: bool, focused: bool },
    /// The `options.txt` keys this save changed, with the player's values, never the background ones.
    Options { values: BTreeMap<String, String> },
    /// The game saved its `servers.dat`.
    Servers,
    /// The player closed the game window; the game is quitting.
    Closing,
    /// The map a connection-only account holds, or none.
    Map { map: Option<MapPicture> },
    /// The menu the server opened for a connection-only account, or none.
    Menu { menu: Option<Menu> },
    /// The title, subtitle and action bar a connection-only account was shown.
    Titles { titles: Titles },
    /// A connection-only account's health in half hearts and its food level, sent when either shown value changes.
    Vitals { health: u16, food: u8 },
    /// The players a connection-only account's server shows it near itself, by name and sorted; sent when the set changes.
    Nearby { players: Vec<String> },
}

/// Text as a server shows it, with its colours.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Words {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<crate::core::chat_text::Run>,
}

/// A map picture: 128 by 128 map colour ids, row by row from the top.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapPicture {
    pub id: i32,
    pub colors: Vec<u8>,
}

/// An open menu: its slots, the menu's own `top` ones first and the player's inventory after them, in rows of `columns`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Menu {
    pub id: i32,
    pub kind: String,
    pub title: Words,
    pub columns: u8,
    pub top: u16,
    pub slots: Vec<Option<Slot>>,
    /// The stack held on the cursor.
    pub carried: Option<Slot>,
    /// Whether its items could be read; an unreadable menu has no slots but can be closed.
    pub readable: bool,
}

/// An item stack in a menu slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub item: String,
    pub name: Words,
    pub count: u32,
    pub lore: Vec<Words>,
    pub glint: bool,
    /// The map colour of its block as `0xRRGGBB`.
    pub rgb: Option<u32>,
    /// Whether the name was given to the stack rather than being the item's.
    pub named: bool,
    /// The dye colour of leather armor and other dyeable items, `0xRRGGBB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dye: Option<u32>,
    /// Whose head a player head shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<crate::core::headless::Profile>,
}

/// What a server last showed big or above the hotbar; `at` is the Unix second of the last change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Titles {
    pub title: Option<Words>,
    pub subtitle: Option<Words>,
    pub actionbar: Option<Words>,
    pub at: i64,
}

/// A click on a menu slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Click {
    Left,
    Right,
    Shift,
}

/// Messages from the manager to the mod.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToMod {
    /// Shows the game with its client area at `x`, `y`, `w`, `h`, then maximized or fullscreen as `mode` says.
    Show { x: i32, y: i32, w: u32, h: u32, #[serde(default, skip_serializing_if = "Mode::is_normal")] mode: Mode },
    Hide,
    /// How often the game captures a preview and how wide it is.
    Profile { preview_interval_ms: u32, preview_width: u32 },
    ChatSend { text: String },
    /// Like `ChatSend`, and the account answers with [`FromMod::ChatOutcome`] for `id`.
    ChatLine { id: u64, text: String },
    /// A command a click on chat text asked for: like `ChatLine`, but only a command and only when it goes out unsigned;
    /// a command with signed arguments is refused as [`ChatRefusal::Signed`].
    ChatClick { id: u64, text: String },
    Reconnect,
    Respawn,
    Quit,
    Hotkeys { next: String, prev: String, next_attention: String, grid: String },
    /// Who the game is: window title, window icon (a PNG path) and badge colour as `0xRRGGBB`.
    Identity { name: String, batch: String, rgb: u32, icon: Option<String> },
    /// Whether the name badge shows in the game's corner.
    Badge { visible: bool },
    /// A line the game shows under its badge for a few seconds.
    Hint { text: String },
    /// What the game may cost while hidden.
    Level(Level),
    /// `options.txt` keys another game of the batch changed; the game applies and saves them without reporting back.
    Options { values: BTreeMap<String, String> },
    /// Another game of the batch changed the server list; an open server list reloads it.
    Servers,
    /// What the game answers when a server offers a resource pack.
    Packs { policy: Packs },
    /// The user's answer to the held offer `id`.
    Answer { id: String, accept: bool },
    /// Renders one finished frame and sends it as a preview at most `width` wide.
    Capture { width: u32 },
    /// The user's click on `slot` of the open menu `menu` of a connection-only account.
    Click { menu: i32, slot: i16, click: Click },
    /// Closes the open menu `menu` of a connection-only account.
    CloseMenu { menu: i32 },
    /// The user's choice of hotbar slot `slot` (0 to 8) of a connection-only account.
    Hotbar { slot: u8 },
    /// The user's use of the item in the main hand of a connection-only account.
    UseItem,
}

/// A background level as the mod reads it: the level name, plus frames per second and sight for `custom`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum Level {
    Saving,
    Balanced,
    Full,
    Custom { fps: u8, render_distance: u8 },
}

impl From<Background> for Level {
    fn from(b: Background) -> Self {
        match b.clamped() {
            Background::Saving => Self::Saving,
            Background::Balanced => Self::Balanced,
            Background::Full => Self::Full,
            Background::Custom { fps, sight } => Self::Custom { fps, render_distance: sight },
        }
    }
}

/// What the manager learns about an instance.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected { instance: String, pid: u32, mod_version: String },
    Message { instance: String, message: FromMod },
    Disconnected { instance: String },
    /// A connection-only account drew a picture of where it is: RGBA rows, top down, for its tile, and the screenshot it
    /// keeps of it.
    Picture { instance: String, seq: u32, width: u32, height: u32, rgba: Vec<u8>, moment: crate::core::shots::Moment },
    /// Another start of Manycraft asks this one to come to the front.
    Reopen,
    /// Another start of Manycraft asks this one to play an instance, with an account when it names one.
    Play { instance: String, account: Option<String> },
    /// Another start of Manycraft asks this one to import modpack files, as if they were dropped on the window.
    Import { paths: Vec<PathBuf> },
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Opening {
    Hello { instance: String, token: String, pid: u32, mod_version: String, #[serde(default)] features: Vec<String> },
    Reopen,
    Play { instance: String, account: Option<String> },
    Import { paths: Vec<PathBuf> },
}

struct Link {
    id: u64,
    stream: Arc<TcpStream>,
    writing: Mutex<()>,
    lines: bool,
}

#[derive(Default)]
struct Shared {
    tokens: HashMap<String, String>,
    links: HashMap<String, Arc<Link>>,
}

/// Listens on a local port for companion mods; one connection per instance.
#[derive(Clone)]
pub struct Server {
    port: u16,
    shared: Arc<Mutex<Shared>>,
    next_id: Arc<AtomicU64>,
    events: Sender<Event>,
}

impl Server {
    /// Binds to an ephemeral port on 127.0.0.1 and starts accepting. Events arrive on the returned receiver.
    pub fn start() -> Result<(Server, Receiver<Event>)> {
        Self::start_on(None)
    }

    /// Like [`Server::start`], but takes `port` when it is free, so games launched by an earlier manager find this one.
    pub fn start_on(port: Option<u16>) -> Result<(Server, Receiver<Event>)> {
        let listener = match port.and_then(|p| TcpListener::bind(("127.0.0.1", p)).ok()) {
            Some(listener) => listener,
            None => TcpListener::bind("127.0.0.1:0").context("cannot open the local instance port")?,
        };
        let port = listener.local_addr()?.port();
        let (tx, rx) = channel();
        let server = Server { port, shared: Arc::default(), next_id: Arc::default(), events: tx.clone() };
        let accepting = server.clone();
        std::thread::Builder::new().name("ipc-accept".into()).spawn(move || {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let conn = accepting.clone();
                        let tx = tx.clone();
                        let _ = std::thread::Builder::new().name("ipc-conn".into()).spawn(move || conn.serve(stream, &tx));
                    }
                    Err(_) => std::thread::sleep(ACCEPT_BACKOFF),
                }
            }
        })?;
        Ok((server, rx))
    }

    /// Address the mod connects to, for `-Dmanycraft.ipc`.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Allows `instance` to connect and returns the secret it must present, passed in the `MANYCRAFT_TOKEN` environment variable.
    pub fn register(&self, instance: &str) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        self.lock().tokens.insert(instance.to_owned(), token.clone());
        token
    }

    /// Allows `instance` to connect again with the `token` it was launched with.
    pub fn register_with(&self, instance: &str, token: &str) {
        self.lock().tokens.insert(instance.to_owned(), token.to_owned());
    }

    /// The port this server listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Forgets `instance` and closes its connection.
    pub fn unregister(&self, instance: &str) {
        let mut shared = self.lock();
        shared.tokens.remove(instance);
        if let Some(link) = shared.links.remove(instance) {
            let _ = link.stream.shutdown(Shutdown::Both);
        }
    }

    /// Whether `instance` is connected right now.
    #[cfg(test)]
    pub fn is_connected(&self, instance: &str) -> bool {
        self.lock().links.contains_key(instance)
    }

    /// The instances connected right now.
    pub fn connected(&self) -> Vec<String> {
        self.lock().links.keys().cloned().collect()
    }

    /// Sends `message` to `instance`. Fails when it is not connected; a link that fails to take a message is closed.
    ///
    /// A mod that cannot report what became of a [`ToMod::ChatLine`] gets it as a plain [`ToMod::ChatSend`], and its
    /// line counts as [`ChatOutcome::Unconfirmed`] once written.
    pub fn send(&self, instance: &str, message: &ToMod) -> Result<()> {
        let link = self.lock().links.get(instance).cloned().with_context(|| format!("instance {instance} is not connected"))?;
        let plain;
        let (message, unconfirmed) = match message {
            ToMod::ChatLine { id, text } if !link.lines => {
                plain = ToMod::ChatSend { text: text.clone() };
                (&plain, Some(*id))
            }
            other => (other, None),
        };
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        let written = {
            let _turn = link.writing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            (&*link.stream).write_all(&line)
        };
        if written.is_err() {
            let _ = link.stream.shutdown(Shutdown::Both);
        }
        if written.is_ok()
            && let Some(id) = unconfirmed
        {
            let _ = self.events.send(Event::Message { instance: instance.to_owned(), message: FromMod::ChatOutcome { id, outcome: ChatOutcome::Unconfirmed } });
        }
        written.with_context(|| format!("instance {instance} is not reachable"))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn serve(&self, stream: TcpStream, tx: &Sender<Event>) {
        if stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err() || stream.set_read_timeout(Some(HELLO_TIMEOUT)).is_err() {
            return;
        }
        let stream = Arc::new(stream);
        let mut lines = BufReader::new(StreamReader(Arc::clone(&stream)).take(MAX_LINE));
        let mut line = String::new();
        let (instance, token, pid, mod_version, features) = match read_opening(&mut lines, &mut line) {
            Some(Opening::Hello { instance, token, pid, mod_version, features }) => (instance, token, pid, mod_version, features),
            Some(Opening::Reopen) => {
                let _ = tx.send(Event::Reopen);
                return;
            }
            Some(Opening::Play { instance, account }) => {
                let _ = tx.send(Event::Play { instance, account });
                return;
            }
            Some(Opening::Import { paths }) => {
                let paths: Vec<PathBuf> = paths.into_iter().filter(|p| local_pack(p)).collect();
                if !paths.is_empty() {
                    let _ = tx.send(Event::Import { paths });
                }
                return;
            }
            None => return,
        };
        if stream.set_read_timeout(None).is_err() {
            return;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut shared = self.lock();
            if shared.tokens.get(&instance) != Some(&token) {
                return;
            }
            let link = Arc::new(Link { id, stream: Arc::clone(&stream), writing: Mutex::new(()), lines: features.iter().any(|f| f == "chat_lines") });
            if let Some(old) = shared.links.insert(instance.clone(), link) {
                let _ = old.stream.shutdown(Shutdown::Both);
            }
            let _ = tx.send(Event::Connected { instance: instance.clone(), pid, mod_version });
        }
        while let Some(message) = read_message::<FromMod>(&mut lines, &mut line) {
            if matches!(message, FromMod::Hello { .. }) {
                continue;
            }
            let shared = self.lock();
            if shared.links.get(&instance).is_none_or(|l| l.id != id) || tx.send(Event::Message { instance: instance.clone(), message }).is_err() {
                break;
            }
        }
        let mut shared = self.lock();
        if shared.links.get(&instance).is_some_and(|l| l.id == id) {
            shared.links.remove(&instance);
            let _ = tx.send(Event::Disconnected { instance });
        }
        let _ = stream.shutdown(Shutdown::Both);
    }
}

struct StreamReader(Arc<TcpStream>);

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        (&*self.0).read(buf)
    }
}

/// Whether `path` is an absolute path on a local drive, which no file call on it can send over the network.
fn local_drive(path: &Path) -> bool {
    use std::path::Component;
    #[cfg(windows)]
    use std::path::Prefix;
    if !path.is_absolute() {
        return false;
    }
    match path.components().next() {
        #[cfg(windows)]
        Some(Component::Prefix(p)) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
        Some(Component::RootDir) => cfg!(unix),
        _ => false,
    }
}

fn local_pack(path: &Path) -> bool {
    local_drive(path) && super::mrpack::importable(path) && path.is_file()
}

enum Line<T> {
    Message(T),
    Unreadable,
    End,
}

fn read_line_message<T: serde::de::DeserializeOwned>(lines: &mut BufReader<std::io::Take<StreamReader>>, line: &mut String) -> Line<T> {
    line.clear();
    lines.get_mut().set_limit(MAX_LINE);
    match lines.read_line(line) {
        Ok(0) | Err(_) => return Line::End,
        Ok(_) if !line.ends_with('\n') => return Line::End,
        Ok(_) => {}
    }
    match serde_json::from_str(line.trim_end()) {
        Ok(message) => Line::Message(message),
        Err(e) => {
            super::drive::note(format!("ipc unreadable: {e}: {}", line.chars().take(200).collect::<String>()));
            Line::Unreadable
        }
    }
}

fn read_opening(lines: &mut BufReader<std::io::Take<StreamReader>>, line: &mut String) -> Option<Opening> {
    match read_line_message(lines, line) {
        Line::Message(opening) => Some(opening),
        Line::Unreadable | Line::End => None,
    }
}

fn read_message<T: serde::de::DeserializeOwned>(lines: &mut BufReader<std::io::Take<StreamReader>>, line: &mut String) -> Option<T> {
    loop {
        match read_line_message(lines, line) {
            Line::Message(message) => return Some(message),
            Line::Unreadable => {}
            Line::End => return None,
        }
    }
}

/// One preview frame: RGBA8 rows, top-down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

enum Frame {
    Ready(Preview),
    Torn,
    Invalid,
}

fn read_frame(file: &mut std::fs::File) -> Frame {
    let mut header = [0; PREVIEW_HEADER];
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_exact(&mut header).is_err() {
        return Frame::Invalid;
    }
    let word = |i: usize| header.get(i..i + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
    let (magic, seq, width, height) = (word(0), word(4), word(8), word(12));
    if magic != PREVIEW_MAGIC || width > MAX_PREVIEW_SIDE || height > MAX_PREVIEW_SIDE {
        return Frame::Invalid;
    }
    if seq % 2 == 1 || width == 0 || height == 0 {
        return Frame::Torn;
    }
    let mut rgba = vec![0; width as usize * height as usize * 4];
    if file.read_exact(&mut rgba).is_err() {
        return Frame::Invalid;
    }
    let mut again = [0; 4];
    if file.seek(SeekFrom::Start(4)).is_err() || file.read_exact(&mut again).is_err() {
        return Frame::Invalid;
    }
    if u32::from_le_bytes(again) == seq { Frame::Ready(Preview { seq, width, height, rgba }) } else { Frame::Torn }
}

/// Keeps one handle per instance on the preview file the mod writes and reads only the frame from it. Reopening a file under constant write costs milliseconds on Windows, so a handle is dropped only when the read fails, the path changed, a read that brought no new frame finds the path holding a different file, or [`release`](Self::release) is called.
#[derive(Default)]
pub struct PreviewReader(HashMap<String, Open>);

struct Open {
    file: std::fs::File,
    path: PathBuf,
    seq: u32,
}

impl Open {
    fn stale(&self) -> bool {
        match (self.file.metadata(), std::fs::metadata(&self.path)) {
            (Ok(open), Ok(now)) => open.len() != now.len() || identity(&open) != identity(&now),
            _ => true,
        }
    }
}

#[cfg(unix)]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(windows)]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::windows::fs::MetadataExt;
    (meta.creation_time(), 0)
}

impl PreviewReader {
    /// Reads the latest frame of `key`'s preview file. Returns `None` while the file is missing, incomplete or being rewritten.
    pub fn read(&mut self, key: &str, path: &Path) -> Option<Preview> {
        if self.0.get(key).is_some_and(|open| open.path != path) {
            self.0.remove(key);
        }
        if !self.0.contains_key(key) {
            let file = std::fs::File::open(path).ok()?;
            self.0.insert(key.to_owned(), Open { file, path: path.to_owned(), seq: 0 });
        }
        let open = self.0.get_mut(key)?;
        match read_frame(&mut open.file) {
            Frame::Ready(preview) if preview.seq != open.seq => {
                open.seq = preview.seq;
                Some(preview)
            }
            Frame::Ready(preview) => {
                if open.stale() {
                    self.0.remove(key);
                    return None;
                }
                Some(preview)
            }
            Frame::Torn => None,
            Frame::Invalid => {
                self.0.remove(key);
                None
            }
        }
    }

    /// Closes the handle of `key`, so a stopped instance's folder can be deleted.
    pub fn release(&mut self, key: &str) {
        self.0.remove(key);
    }
}

/// Remembers the last frame shown per instance, so a frame that repeats the last one is not drawn again.
#[derive(Default)]
pub struct PreviewChanges(HashMap<String, (u32, u64)>);

impl PreviewChanges {
    /// Whether `preview` differs from the last frame passed for `key`. A `seq` that did not rise means a new game process or a read again and counts as a change.
    pub fn changed(&mut self, key: &str, preview: &Preview) -> bool {
        let mut hasher = std::hash::DefaultHasher::new();
        (preview.width, preview.height, &preview.rgba).hash(&mut hasher);
        let print = hasher.finish();
        let fresh = self.0.get(key).is_none_or(|&(seq, last)| last != print || preview.seq <= seq);
        self.0.insert(key.to_owned(), (preview.seq, print));
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(server: &Server, hello: &FromMod) -> (TcpStream, BufReader<TcpStream>) {
        let mut stream = TcpStream::connect(server.address()).unwrap();
        let mut line = serde_json::to_string(hello).unwrap();
        line.push('\n');
        stream.write_all(line.as_bytes()).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    fn hello(instance: &str, token: &str) -> FromMod {
        FromMod::Hello { instance: instance.into(), token: token.into(), pid: 7, mod_version: "0.1.0".into() }
    }

    #[test]
    fn wire_format_matches_the_mod_protocol() {
        let line = r#"{"t":"state","kind":"disconnected","server":"127.0.0.1:25565","reason":"Kicked"}"#;
        assert_eq!(serde_json::from_str::<FromMod>(line).unwrap(), FromMod::State { kind: StateKind::Disconnected, server: Some("127.0.0.1:25565".into()), reason: Some("Kicked".into()), cause: None, offer: None });
        let classified = r#"{"t":"state","kind":"disconnected","server":null,"reason":"x","cause":"server_full"}"#;
        assert!(matches!(serde_json::from_str::<FromMod>(classified).unwrap(), FromMod::State { cause: Some(DisconnectCause::ServerFull), .. }));
        let newer = r#"{"t":"state","kind":"disconnected","server":null,"reason":"x","cause":"something_new"}"#;
        assert!(matches!(serde_json::from_str::<FromMod>(newer).unwrap(), FromMod::State { cause: Some(DisconnectCause::Unknown), .. }));
        let none = r#"{"t":"state","kind":"menu","server":null,"reason":null,"cause":null}"#;
        assert!(matches!(serde_json::from_str::<FromMod>(none).unwrap(), FromMod::State { cause: None, .. }));
        let chat = r#"{"t":"chat","kind":"whisper","from":"Alex","text":"hi"}"#;
        assert!(matches!(serde_json::from_str::<FromMod>(chat).unwrap(), FromMod::Chat { kind: ChatKind::Whisper, .. }));
        let styled = r#"{"t":"chat","kind":"system","from":null,"text":"Dev001 was slain","runs":[{"t":"Dev001 was slain","c":16777045,"b":true}]}"#;
        let FromMod::Chat { runs, .. } = serde_json::from_str::<FromMod>(styled).unwrap() else { panic!("not chat") };
        assert_eq!(runs[0].color, Some(0xFFFF55));
        let hotkey = r#"{"t":"hotkey","action":"next_attention"}"#;
        assert_eq!(serde_json::from_str::<FromMod>(hotkey).unwrap(), FromMod::Hotkey { action: HotkeyAction::NextAttention });
        assert_eq!(serde_json::to_string(&ToMod::Hide).unwrap(), r#"{"t":"hide"}"#);
        assert_eq!(serde_json::to_string(&ToMod::Respawn).unwrap(), r#"{"t":"respawn"}"#);
        assert_eq!(serde_json::to_string(&ToMod::ChatSend { text: "/home".into() }).unwrap(), r#"{"t":"chat_send","text":"/home"}"#);
        assert_eq!(serde_json::to_string(&ToMod::ChatLine { id: 7, text: "/home".into() }).unwrap(), r#"{"t":"chat_line","id":7,"text":"/home"}"#);
        let outcome = |id, outcome| serde_json::to_string(&FromMod::ChatOutcome { id, outcome }).unwrap();
        assert_eq!(outcome(7, ChatOutcome::Sent), r#"{"t":"chat_outcome","id":7,"outcome":{"state":"sent"}}"#);
        assert_eq!(outcome(8, ChatOutcome::Refused(ChatRefusal::NotInGame)), r#"{"t":"chat_outcome","id":8,"outcome":{"state":"refused","why":"not_in_game"}}"#);
        let heard = r#"{"t":"chat_outcome","id":9,"outcome":{"state":"refused","why":"dropped"}}"#;
        assert_eq!(serde_json::from_str::<FromMod>(heard).unwrap(), FromMod::ChatOutcome { id: 9, outcome: ChatOutcome::Refused(ChatRefusal::Dropped) });
        assert_eq!(serde_json::to_string(&ToMod::Show { x: -5, y: 10, w: 800, h: 600, mode: Mode::Normal }).unwrap(), r#"{"t":"show","x":-5,"y":10,"w":800,"h":600}"#);
        assert_eq!(serde_json::to_string(&ToMod::Show { x: 0, y: 0, w: 800, h: 600, mode: Mode::Fullscreen }).unwrap(), r#"{"t":"show","x":0,"y":0,"w":800,"h":600,"mode":"fullscreen"}"#);
        let identity = ToMod::Identity { name: "Alt".into(), batch: "Farm".into(), rgb: 0x12_34_56, icon: Some("icon.png".into()) };
        assert_eq!(serde_json::to_string(&identity).unwrap(), r#"{"t":"identity","name":"Alt","batch":"Farm","rgb":1193046,"icon":"icon.png"}"#);
        let bare = ToMod::Identity { name: "Alt".into(), batch: "Farm".into(), rgb: 0, icon: None };
        assert_eq!(serde_json::to_string(&bare).unwrap(), r#"{"t":"identity","name":"Alt","batch":"Farm","rgb":0,"icon":null}"#);
        assert_eq!(serde_json::to_string(&ToMod::Badge { visible: false }).unwrap(), r#"{"t":"badge","visible":false}"#);
        assert_eq!(serde_json::to_string(&ToMod::Hint { text: "x".into() }).unwrap(), r#"{"t":"hint","text":"x"}"#);
        let level = |b: Background| serde_json::to_string(&ToMod::Level(b.into())).unwrap();
        assert_eq!(level(Background::Saving), r#"{"t":"level","level":"saving"}"#);
        assert_eq!(level(Background::Balanced), r#"{"t":"level","level":"balanced"}"#);
        assert_eq!(level(Background::Full), r#"{"t":"level","level":"full"}"#);
        assert_eq!(level(Background::Custom { fps: 10, sight: 6 }), r#"{"t":"level","level":"custom","fps":10,"render_distance":6}"#);
        assert_eq!(level(Background::Custom { fps: 0, sight: 99 }), r#"{"t":"level","level":"custom","fps":1,"render_distance":32}"#);
        let options = r#"{"t":"options","values":{"guiScale":"3","key_key.jump":"key.keyboard.j"}}"#;
        let values = BTreeMap::from([("guiScale".to_owned(), "3".to_owned()), ("key_key.jump".to_owned(), "key.keyboard.j".to_owned())]);
        assert_eq!(serde_json::from_str::<FromMod>(options).unwrap(), FromMod::Options { values: values.clone() });
        assert_eq!(serde_json::to_string(&ToMod::Options { values }).unwrap(), options);
        assert_eq!(serde_json::from_str::<FromMod>(r#"{"t":"servers"}"#).unwrap(), FromMod::Servers);
        assert_eq!(serde_json::to_string(&ToMod::Servers).unwrap(), r#"{"t":"servers"}"#);
        let custom = r#"{"t":"level","level":"custom","fps":10,"render_distance":6}"#;
        assert_eq!(serde_json::from_str::<ToMod>(custom).unwrap(), ToMod::Level(Level::Custom { fps: 10, render_distance: 6 }));
    }

    #[test]
    fn pack_and_capture_wire_format_matches_the_mod_protocol() {
        assert_eq!(serde_json::to_string(&ToMod::Packs { policy: Packs::Ask }).unwrap(), r#"{"t":"packs","policy":"ask"}"#);
        assert_eq!(serde_json::to_string(&ToMod::Packs { policy: Packs::Accept }).unwrap(), r#"{"t":"packs","policy":"accept"}"#);
        assert_eq!(serde_json::to_string(&ToMod::Packs { policy: Packs::Decline }).unwrap(), r#"{"t":"packs","policy":"decline"}"#);
        assert_eq!(serde_json::to_string(&ToMod::Answer { id: "p-1".into(), accept: true }).unwrap(), r#"{"t":"answer","id":"p-1","accept":true}"#);
        assert_eq!(serde_json::to_string(&ToMod::Capture { width: 640 }).unwrap(), r#"{"t":"capture","width":640}"#);
        let held = r#"{"t":"state","kind":"offer","server":"mc.example:25565","reason":null,"cause":null,"offer":{"id":"p-1","required":true,"text":"Bitte laden"}}"#;
        let offer = Offer { id: "p-1".into(), required: true, text: Some("Bitte laden".into()) };
        assert_eq!(serde_json::from_str::<FromMod>(held).unwrap(), FromMod::State { kind: StateKind::Offer, server: Some("mc.example:25565".into()), reason: None, cause: None, offer: Some(offer) });
        let bare = r#"{"t":"state","kind":"offer","server":null,"reason":null,"cause":null,"offer":{"id":"p-2","required":false,"text":null}}"#;
        assert!(matches!(serde_json::from_str::<FromMod>(bare).unwrap(), FromMod::State { offer: Some(Offer { required: false, text: None, .. }), .. }));
    }

    #[test]
    fn registered_mod_connects_reports_and_receives() {
        let (server, events) = Server::start().unwrap();
        let token = server.register("a");
        let (mut stream, mut reader) = connect(&server, &hello("a", &token));
        assert!(matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Connected { instance, pid: 7, .. } if instance == "a"));
        stream.write_all(b"{\"t\":\"window\",\"visible\":false,\"focused\":false}\n").unwrap();
        let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(event, Event::Message { instance: "a".into(), message: FromMod::Window { visible: false, focused: false } });
        server.send("a", &ToMod::Reconnect).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "{\"t\":\"reconnect\"}\n");
        drop(stream);
        drop(reader);
        assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Disconnected { instance: "a".into() });
        assert!(!server.is_connected("a"));
    }

    #[test]
    fn silent_connection_is_dropped_after_the_hello_timeout() {
        let (server, _events) = Server::start().unwrap();
        let stream = TcpStream::connect(server.address()).unwrap();
        stream.set_read_timeout(Some(HELLO_TIMEOUT * 2)).unwrap();
        let mut buf = [0; 1];
        assert_eq!((&stream).read(&mut buf).unwrap_or(0), 0);
    }

    #[test]
    fn failed_send_closes_the_link() {
        let (server, events) = Server::start().unwrap();
        let token = server.register("a");
        let (stream, reader) = connect(&server, &hello("a", &token));
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(stream);
        drop(reader);
        assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Disconnected { instance: "a".into() });
        assert!(server.send("a", &ToMod::Hide).is_err());
    }

    #[test]
    fn wrong_token_is_refused() {
        let (server, events) = Server::start().unwrap();
        server.register("a");
        let (_stream, mut reader) = connect(&server, &hello("a", "guess"));
        let mut line = String::new();
        assert_eq!(reader.read_line(&mut line).unwrap(), 0);
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(server.send("a", &ToMod::Hide).is_err());
    }

    #[test]
    fn garbage_lines_are_skipped() {
        let (server, events) = Server::start().unwrap();
        let token = server.register("a");
        let (mut stream, _reader) = connect(&server, &hello("a", &token));
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        stream.write_all(b"not json\n{\"t\":\"unknown\"}\n{\"t\":\"preview\",\"seq\":3,\"w\":2,\"h\":1}\n").unwrap();
        assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Message { instance: "a".into(), message: FromMod::Preview { seq: 3, w: 2, h: 1 } });
    }

    #[test]
    fn reconnect_replaces_the_old_link_without_a_disconnect_event() {
        let (server, events) = Server::start().unwrap();
        let token = server.register("a");
        let first = connect(&server, &hello("a", &token));
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        let _second = connect(&server, &hello("a", &token));
        assert!(matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Connected { .. }));
        drop(first);
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(server.is_connected("a"));
    }

    #[test]
    fn a_reopen_request_is_passed_on_without_a_token() {
        let (server, events) = Server::start().unwrap();
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream.write_all(b"{\"t\":\"reopen\"}
").unwrap();
        assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Reopen);
        assert!(server.connected().is_empty());
    }

    #[test]
    fn a_play_request_names_the_instance_and_account_without_a_token() {
        let (server, events) = Server::start().unwrap();
        for (account, want) in [(Some("acc-1"), Some("acc-1".to_owned())), (None, None)] {
            let mut stream = TcpStream::connect(server.address()).unwrap();
            let line = serde_json::json!({ "t": "play", "instance": "abc", "account": account });
            stream.write_all(format!("{line}\n").as_bytes()).unwrap();
            assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Play { instance: "abc".into(), account: want });
        }
        assert!(server.connected().is_empty());
    }

    fn import_line(paths: &[&Path]) -> String {
        let paths: Vec<&str> = paths.iter().map(|p| p.to_str().unwrap()).collect();
        format!("{}\n", serde_json::json!({ "t": "import", "paths": paths }))
    }

    #[test]
    fn an_import_request_takes_existing_packs_and_nothing_else_without_a_token() {
        let dir = tempfile::tempdir().unwrap();
        let (pack, zip, other) = (dir.path().join("Farm.mrpack"), dir.path().join("Export.zip"), dir.path().join("notes.txt"));
        for p in [&pack, &zip, &other] {
            std::fs::write(p, b"x").unwrap();
        }
        let (server, events) = Server::start().unwrap();
        let send = |line: String| TcpStream::connect(server.address()).unwrap().write_all(line.as_bytes()).unwrap();
        send(import_line(&[&pack, &other, &zip, &dir.path().join("gone.mrpack")]));
        assert_eq!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Import { paths: vec![pack.clone(), zip] });
        send(import_line(&[dir.path(), &other, Path::new("Farm.mrpack")]));
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err(), "a folder, another file and a relative path are not imported");
        assert!(server.connected().is_empty());
    }

    #[test]
    fn a_line_that_is_not_an_opening_message_ends_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("Farm.mrpack");
        std::fs::write(&pack, b"x").unwrap();
        let (server, events) = Server::start().unwrap();
        let mut stream = TcpStream::connect(server.address()).unwrap();
        stream.write_all(format!("POST / HTTP/1.1\r\n{}", import_line(&[&pack])).as_bytes()).unwrap();
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err(), "an HTTP request line is no message and later lines are never read");
    }

    #[test]
    fn only_paths_on_a_local_drive_are_looked_at() {
        assert!(!local_drive(Path::new("Farm.mrpack")) && !local_drive(Path::new("sub/Farm.mrpack")));
        #[cfg(windows)]
        {
            assert!(local_drive(Path::new(r"C:\packs\Farm.mrpack")) && local_drive(Path::new(r"\\?\C:\packs\Farm.mrpack")));
            for remote in [r"\\server\share\Farm.mrpack", r"\\?\UNC\server\share\Farm.mrpack", r"\\.\pipe\Farm.mrpack", r"\Farm.mrpack", r"C:Farm.mrpack"] {
                assert!(!local_drive(Path::new(remote)), "{remote}");
            }
        }
        #[cfg(unix)]
        assert!(local_drive(Path::new("/packs/Farm.mrpack")));
    }

    #[test]
    fn a_restarted_server_takes_the_old_port_and_token() {
        let (first, _first_events) = Server::start().unwrap();
        let token = first.register("a");
        let (busy, _busy_events) = Server::start_on(Some(first.port())).unwrap();
        assert_ne!(busy.port(), first.port(), "a taken port falls back to a free one");
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (server, events) = Server::start_on(Some(free)).unwrap();
        assert_eq!(server.port(), free);
        server.register_with("a", &token);
        let _link = connect(&server, &hello("a", &token));
        assert!(matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Connected { instance, .. } if instance == "a"));
    }

    fn preview_bytes(seq: u32, width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [PREVIEW_MAGIC, seq, width, height] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(rgba);
        bytes
    }

    fn write_preview(path: &Path, seq: u32, rgba: &[u8; 8]) {
        std::fs::write(path, preview_bytes(seq, 2, 1, rgba)).unwrap();
    }

    #[test]
    fn preview_reader_reads_a_valid_frame_and_follows_in_place_rewrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.bin");
        let mut reader = PreviewReader::default();
        assert!(reader.read("a", &path).is_none());
        write_preview(&path, 8, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reader.read("a", &path).unwrap(), Preview { seq: 8, width: 2, height: 1, rgba: vec![1, 2, 3, 4, 5, 6, 7, 8] });
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(&preview_bytes(10, 2, 1, &[9; 8])).unwrap();
        assert_eq!(reader.read("a", &path).unwrap(), Preview { seq: 10, width: 2, height: 1, rgba: vec![9; 8] });
    }

    #[test]
    fn preview_reader_keeps_its_handle_while_the_file_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.bin");
        write_preview(&path, 2, &[1; 8]);
        let mut reader = PreviewReader::default();
        assert!(reader.read("a", &path).is_some());
        let first = reader.0["a"].file.metadata().unwrap();
        assert!(reader.read("a", &path).is_some());
        let second = reader.0["a"].file.metadata().unwrap();
        assert_eq!(identity(&first), identity(&second));
        assert_eq!(reader.0.len(), 1);
    }

    #[test]
    fn preview_reader_rejects_bad_headers_and_torn_frames() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.bin");
        let mut reader = PreviewReader::default();
        let frame = [1, 2, 3, 4, 5, 6, 7, 8];
        std::fs::write(&path, preview_bytes(9, 2, 1, &frame)).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(reader.0.contains_key("a"));
        std::fs::write(&path, preview_bytes(0, 0, 0, &[])).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(reader.0.contains_key("a"));
        let mut wrong_magic = preview_bytes(8, 2, 1, &frame);
        wrong_magic[0] ^= 1;
        std::fs::write(&path, wrong_magic).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(!reader.0.contains_key("a"));
        std::fs::write(&path, preview_bytes(8, u32::MAX, 1, &frame)).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(!reader.0.contains_key("a"));
    }

    #[test]
    fn preview_reader_drops_the_handle_on_a_short_file_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.bin");
        let mut reader = PreviewReader::default();
        let mut short = preview_bytes(8, 2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        short.pop();
        std::fs::write(&path, &short).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(!reader.0.contains_key("a"));
        std::fs::write(&path, &short[..PREVIEW_HEADER - 1]).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(!reader.0.contains_key("a"));
        write_preview(&path, 8, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reader.read("a", &path).unwrap().seq, 8);
    }

    #[test]
    fn preview_reader_reopens_a_recreated_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.bin");
        write_preview(&path, 2, &[1; 8]);
        let mut reader = PreviewReader::default();
        assert_eq!(reader.read("a", &path).unwrap().rgba, vec![1; 8]);
        std::fs::remove_file(&path).unwrap();
        assert!(reader.read("a", &path).is_none());
        assert!(!reader.0.contains_key("a"));
        write_preview(&path, 4, &[2; 8]);
        assert_eq!(reader.read("a", &path).unwrap().rgba, vec![2; 8]);
        let bigger = dir.path().join("bigger.bin");
        std::fs::write(&bigger, preview_bytes(6, 2, 1, &[3; 16])).unwrap();
        let old = reader.read("b", &path).unwrap();
        assert_eq!(old.seq, 4);
        std::fs::copy(&bigger, &path).unwrap();
        assert_eq!(reader.read("b", &path).unwrap().rgba, vec![3; 8]);
    }

    #[test]
    fn preview_reader_follows_a_changed_path_and_releases() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one.bin"), dir.path().join("two.bin"));
        write_preview(&one, 2, &[1; 8]);
        write_preview(&two, 4, &[2; 8]);
        let mut reader = PreviewReader::default();
        assert_eq!(reader.read("a", &one).unwrap().seq, 2);
        assert_eq!(reader.read("a", &two).unwrap().seq, 4);
        reader.release("a");
        assert!(reader.0.is_empty());
    }

    #[test]
    fn a_repeated_frame_is_no_change_until_the_game_restarts() {
        let frame = |seq, rgba: &[u8]| Preview { seq, width: 1, height: 1, rgba: rgba.to_vec() };
        let mut changes = PreviewChanges::default();
        assert!(changes.changed("a", &frame(2, &[1, 2, 3, 4])));
        assert!(!changes.changed("a", &frame(4, &[1, 2, 3, 4])));
        assert!(changes.changed("a", &frame(4, &[1, 2, 3, 4])));
        assert!(changes.changed("b", &frame(4, &[1, 2, 3, 4])));
        assert!(changes.changed("a", &frame(6, &[1, 2, 3, 5])));
        assert!(!changes.changed("a", &frame(8, &[1, 2, 3, 5])));
        assert!(changes.changed("a", &frame(2, &[1, 2, 3, 5])));
        assert!(!changes.changed("a", &frame(4, &[1, 2, 3, 5])));
        let wide = Preview { seq: 6, width: 2, height: 1, rgba: vec![1, 2, 3, 5] };
        assert!(changes.changed("a", &wide));
    }
}
