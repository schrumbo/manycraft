//! Worlds in the game folders of an instance: what their level.dat says, their size, backups and copies.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::instance::{self, Final};
use super::i18n::tr;
use super::trash;

const SAVES: &str = "saves";
const BACKUPS: &str = "backups";
const LEVEL: &str = "level.dat";
const ICON: &str = "icon.png";
const LOCK: &str = "session.lock";
const MAX_LEVEL: u64 = 32 << 20;
const MAX_DEPTH: u32 = 256;

/// How a world is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

/// What level.dat says about a world; every part may be missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    pub name: Option<String>,
    /// Unix milliseconds.
    pub last_played: Option<i64>,
    pub mode: Option<Mode>,
    pub hardcore: bool,
}

/// One world in the game folder of one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World {
    pub account: Uuid,
    pub folder: String,
    pub dir: PathBuf,
    pub level: Level,
    pub icon: Option<PathBuf>,
}

impl World {
    /// The name the game shows: LevelName, else the folder name.
    pub fn name(&self) -> &str {
        self.level.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&self.folder)
    }
}

/// A backup zip of a world in `<instance>/backups`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    pub account: Uuid,
    pub folder: String,
    pub name: String,
    /// Unix seconds.
    pub at: i64,
    pub size: u64,
}

/// Bytes done of bytes total, shared with the thread doing the work.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    /// Done, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 { 0. } else { (self.done.load(Ordering::Relaxed) as f64 / total as f64).min(1.) as f32 }
    }

    fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

#[derive(Serialize, Deserialize)]
struct Tag {
    account: Uuid,
    folder: String,
    name: String,
    at: i64,
}

/// Reads level.dat, gzipped or raw NBT.
pub fn parse_level(bytes: &[u8]) -> Result<Level> {
    let raw;
    let data = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes).take(MAX_LEVEL + 1).read_to_end(&mut out).context("level.dat is not valid gzip")?;
        if out.len() as u64 > MAX_LEVEL {
            bail!("level.dat is too large");
        }
        raw = out;
        &raw[..]
    } else {
        bytes
    };
    let mut r = Nbt { b: data, at: 0 };
    if r.u8()? != 10 {
        bail!("level.dat does not start with a compound");
    }
    r.string()?;
    let mut level = Level::default();
    loop {
        let tag = r.u8()?;
        if tag == 0 {
            return Ok(level);
        }
        let name = r.string()?;
        if tag == 10 && name == "Data" {
            r.data(&mut level)?;
        } else {
            r.skip(tag, 0)?;
        }
    }
}

struct Nbt<'a> {
    b: &'a [u8],
    at: usize,
}

impl Nbt<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.b.len()).context("level.dat ends early")?;
        let out = self.b.get(self.at..end).context("level.dat ends early")?;
        self.at = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into()?))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into()?))
    }

    fn len(&mut self) -> Result<usize> {
        usize::try_from(self.i32()?).context("negative length in level.dat")
    }

    fn string(&mut self) -> Result<String> {
        let n = u16::from_be_bytes(self.take(2)?.try_into()?);
        Ok(decode_mutf8(self.take(n.into())?))
    }

    fn skip(&mut self, tag: u8, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            bail!("level.dat nests too deep");
        }
        let fixed = |tag: u8| match tag {
            1 => Some(1),
            2 => Some(2),
            3 | 5 => Some(4),
            4 | 6 => Some(8),
            _ => None,
        };
        if let Some(n) = fixed(tag) {
            self.take(n)?;
            return Ok(());
        }
        match tag {
            7 | 11 | 12 => {
                let unit = match tag {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let n = self.len()?.checked_mul(unit).context("array too large in level.dat")?;
                self.take(n)?;
            }
            8 => {
                self.string()?;
            }
            9 => {
                let item = self.u8()?;
                let n = self.len()?;
                match fixed(item) {
                    Some(unit) => {
                        self.take(n.checked_mul(unit).context("list too large in level.dat")?)?;
                    }
                    None if n == 0 => {}
                    None => {
                        for _ in 0..n {
                            self.skip(item, depth + 1)?;
                        }
                    }
                }
            }
            10 => loop {
                let inner = self.u8()?;
                if inner == 0 {
                    break;
                }
                self.string()?;
                self.skip(inner, depth + 1)?;
            },
            _ => bail!("unknown tag {tag} in level.dat"),
        }
        Ok(())
    }

    fn data(&mut self, level: &mut Level) -> Result<()> {
        loop {
            let tag = self.u8()?;
            if tag == 0 {
                return Ok(());
            }
            let name = self.string()?;
            match (tag, name.as_str()) {
                (8, "LevelName") => level.name = Some(self.string()?),
                (4, "LastPlayed") => level.last_played = Some(self.i64()?),
                (3, "GameType") => {
                    level.mode = match self.i32()? {
                        0 => Some(Mode::Survival),
                        1 => Some(Mode::Creative),
                        2 => Some(Mode::Adventure),
                        3 => Some(Mode::Spectator),
                        _ => None,
                    }
                }
                (1, "hardcore") => level.hardcore = self.u8()? != 0,
                _ => self.skip(tag, 1)?,
            }
        }
    }
}

/// The game folders of `instance` with the account each belongs to.
pub fn game_dirs(instance_dir: &Path) -> Vec<(Uuid, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(instance::games_dir(instance_dir)) else { return Vec::new() };
    let mut dirs: Vec<(Uuid, PathBuf)> = entries.filter_map(Result::ok).filter(|e| e.path().is_dir()).filter_map(|e| Some((Uuid::try_parse(e.file_name().to_str()?).ok()?, e.path()))).collect();
    dirs.sort_by_key(|(id, _)| *id);
    dirs
}

/// The game folders of `instance` whose `sub` folder is a different place: accounts sharing one linked folder count once.
pub fn distinct_dirs(instance_dir: &Path, sub: &str) -> Vec<(Uuid, PathBuf)> {
    let mut seen = std::collections::HashSet::new();
    game_dirs(instance_dir).into_iter().filter(|(_, game)| std::fs::canonicalize(game.join(sub)).map_or(true, |real| seen.insert(real))).collect()
}

/// Every world in every game folder of the instance in `instance_dir`, last played first.
pub fn list(instance_dir: &Path) -> Vec<World> {
    let mut worlds = Vec::new();
    for (account, game) in distinct_dirs(instance_dir, SAVES) {
        let Ok(entries) = std::fs::read_dir(game.join(SAVES)) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let dir = entry.path();
            let Some(folder) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if folder.starts_with('.') || !dir.join(LEVEL).is_file() {
                continue;
            }
            let mut level = std::fs::read(dir.join(LEVEL)).ok().and_then(|b| parse_level(&b).ok()).unwrap_or_default();
            if level.last_played.is_none() {
                level.last_played = modified_millis(&dir.join(LEVEL));
            }
            let icon = Some(dir.join(ICON)).filter(|p| p.is_file());
            worlds.push(World { account, folder, dir, level, icon });
        }
    }
    worlds.sort_by(|a, b| b.level.last_played.cmp(&a.level.last_played).then_with(|| a.folder.cmp(&b.folder)));
    worlds
}

fn modified_millis(path: &Path) -> Option<i64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// Bytes in `dir` and below, links not followed.
pub fn size(dir: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return 0 };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries.filter_map(Result::ok).map(|e| size(&e.path())).sum()
}

/// Whether a running game has the world in `dir` open: it holds the lock on session.lock.
pub fn is_open(dir: &Path) -> bool {
    let path = dir.join(LOCK);
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return path.exists(),
    };
    locked(&file)
}

#[cfg(unix)]
fn locked(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    let ok = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } == 0;
    (ok && lock.l_type != libc::F_UNLCK as libc::c_short) || file.try_lock().is_err()
}

#[cfg(not(unix))]
fn locked(file: &std::fs::File) -> bool {
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

/// Folder holding the backups of the instance in `instance_dir`.
pub fn backups_dir(instance_dir: &Path) -> PathBuf {
    instance_dir.join(BACKUPS)
}

/// Every backup Manycraft made of a world of the instance in `instance_dir`, newest first. Zips without Manycraft's
/// tag are left out.
pub fn backups(instance_dir: &Path) -> Vec<Backup> {
    let Ok(entries) = std::fs::read_dir(backups_dir(instance_dir)) else { return Vec::new() };
    let mut found: Vec<Backup> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")))
        .filter_map(|path| {
            let file = std::fs::File::open(&path).ok()?;
            let size = file.metadata().ok()?.len();
            let zip = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
            let tag: Tag = serde_json::from_slice(zip.comment()).ok()?;
            if !one_folder(&tag.folder) {
                return None;
            }
            Some(Backup { path, account: tag.account, folder: tag.folder, name: tag.name, at: tag.at, size })
        })
        .collect();
    found.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.path.cmp(&b.path)));
    found
}

/// Zips `world` into the instance's backup folder as "<folder> <date>.zip". Leaves no half-written zip behind.
pub fn back_up(instance_dir: &Path, world: &World, progress: &Progress) -> Result<Backup> {
    let now = chrono::Local::now();
    back_up_at(instance_dir, world, now.timestamp(), &now.format("%Y-%m-%d %H-%M-%S").to_string(), progress)
}

fn back_up_at(instance_dir: &Path, world: &World, at: i64, stamp: &str, progress: &Progress) -> Result<Backup> {
    let dir = backups_dir(instance_dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = (1..).map(|n| if n == 1 { dir.join(format!("{} {stamp}.zip", world.folder)) } else { dir.join(format!("{} {stamp} ({n}).zip", world.folder)) }).find(|p| !p.exists()).context("no free backup name")?;
    let part = path.with_extension("zip.part");
    progress.total.store(size(&world.dir), Ordering::Relaxed);
    let written = (|| -> Result<()> {
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(&part).with_context(|| format!("cannot create {}", part.display()))?));
        let tag = Tag { account: world.account, folder: world.folder.clone(), name: world.name().to_owned(), at };
        zip.set_comment(serde_json::to_string(&tag)?)?;
        add_tree(&mut zip, &world.dir, &world.folder, progress)?;
        zip.finish()?.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &path).with_context(|| format!("cannot finish {}", path.display()))?;
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    Ok(Backup { path, account: world.account, folder: world.folder.clone(), name: world.name().to_owned(), at, size })
}

pub(super) fn add_tree<W: Write + std::io::Seek>(zip: &mut zip::ZipWriter<W>, dir: &Path, prefix: &str, progress: &Progress) -> Result<()> {
    let options = zip_options();
    let mut entries: Vec<_> = std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        let inner = format!("{prefix}/{name}");
        if meta.is_dir() {
            zip.add_directory(&inner, options)?;
            add_tree(zip, &path, &inner, progress)?;
        } else if meta.is_file() && name == LOCK {
            progress.add(meta.len());
        } else if meta.is_file() {
            add_file(zip, &path, &inner, progress)?;
        }
    }
    Ok(())
}

fn zip_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(false)
}

pub(super) fn add_file<W: Write + std::io::Seek>(zip: &mut zip::ZipWriter<W>, path: &Path, inner: &str, progress: &Progress) -> Result<()> {
    let mut file = std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let len = file.metadata()?.len();
    zip.start_file(inner, zip_options().large_file(len >= u32::MAX.into()))?;
    let mut buf = vec![0; 64 << 10];
    loop {
        let n = file.read(&mut buf).with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n])?;
        progress.add(n as u64);
    }
    Ok(())
}

/// What a restore did: where the world is now, and the trash entry of the world it replaced.
#[derive(Debug)]
pub struct Restored {
    pub world: PathBuf,
    pub replaced: Option<String>,
}

/// Unpacks `backup` into the game folder `game_dir` under its folder name. A world there goes to the instance's trash
/// first; when the unpacking fails, nothing changes.
pub fn restore(instance_dir: &Path, backup: &Backup, game_dir: &Path, progress: &Progress) -> Result<Restored> {
    if !one_folder(&backup.folder) {
        bail!("invalid world folder {:?}", backup.folder);
    }
    let saves = game_dir.join(SAVES);
    let target = saves.join(&backup.folder);
    let open = || Final(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst."));
    if is_open(&target) {
        bail!(open());
    }
    std::fs::create_dir_all(&saves).with_context(|| format!("cannot create {}", saves.display()))?;
    let temp = fresh_temp(&saves, &backup.folder, "restoring")?;
    if let Err(e) = unpack(&backup.path, Path::new(&backup.folder), &temp, progress) {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(e);
    }
    if is_open(&target) {
        let _ = std::fs::remove_dir_all(&temp);
        bail!(open());
    }
    let replaced = match std::fs::symlink_metadata(&target) {
        Ok(_) => match trash::put(instance_dir, &target) {
            Ok(entry) => Some(entry),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&temp);
                return Err(e);
            }
        },
        Err(_) => None,
    };
    if let Err(e) = std::fs::rename(&temp, &target) {
        let back = replaced.as_ref().is_none_or(|entry| trash::take_back(instance_dir, entry).is_ok());
        if back {
            let _ = std::fs::remove_dir_all(&temp);
        }
        return Err(anyhow::Error::new(e).context(format!("cannot move the restored world to {}", target.display())));
    }
    Ok(Restored { world: target, replaced })
}

fn unpack(zip_path: &Path, folder: &Path, into: &Path, progress: &Progress) -> Result<()> {
    let file = std::fs::File::open(zip_path).with_context(|| format!("cannot read {}", zip_path.display()))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).context("the backup is damaged")?;
    let total: u64 = (0..zip.len()).filter_map(|i| zip.by_index_raw(i).ok().map(|f| f.size())).sum();
    progress.total.store(total, Ordering::Relaxed);
    let mut any = false;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).context("the backup is damaged")?;
        let Some(name) = entry.enclosed_name() else { bail!("the backup holds an unsafe path") };
        let Ok(rel) = name.strip_prefix(folder) else { continue };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = into.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(&out).with_context(|| format!("cannot write {}", out.display()))?;
        let mut buf = vec![0; 64 << 10];
        loop {
            let n = entry.read(&mut buf).context("the backup is damaged")?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            progress.add(n as u64);
        }
        any = true;
    }
    if !any || !into.join(LEVEL).is_file() {
        bail!(Final(tr("In der Sicherung ist keine Welt.")));
    }
    Ok(())
}

/// Copies `world` into the saves of the game folder `game_dir`, under its folder name or "<name> (2)", … when that is
/// taken, and returns the new folder. A copy that fails halfway is removed again.
pub fn copy_to(world: &World, game_dir: &Path, progress: &Progress) -> Result<PathBuf> {
    if is_open(&world.dir) {
        bail!(Final(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst.")));
    }
    let saves = game_dir.join(SAVES);
    std::fs::create_dir_all(&saves).with_context(|| format!("cannot create {}", saves.display()))?;
    let target = (1..).map(|n| if n == 1 { saves.join(&world.folder) } else { saves.join(format!("{} ({n})", world.folder)) }).find(|p| std::fs::symlink_metadata(p).is_err()).context("no free world name")?;
    let temp = fresh_temp(&saves, &world.folder, "copying")?;
    progress.total.store(size(&world.dir), Ordering::Relaxed);
    let copied = copy_tree(&world.dir, &temp, progress).and_then(|()| std::fs::rename(&temp, &target).with_context(|| format!("cannot finish {}", target.display())));
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(e);
    }
    Ok(target)
}

/// Copies the world `source`, a folder with a level.dat or a .zip that holds one, into the saves of the game folder
/// `game_dir` under its name or "<name> (2)", … when that is taken, and returns the new folder. An import that fails
/// halfway is removed again.
pub fn import(source: &Path, game_dir: &Path, progress: &Progress) -> Result<PathBuf> {
    let stem = |p: &Path| p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (name, root) = if source.is_dir() {
        if !source.join(LEVEL).is_file() {
            bail!(Final(tr("In diesem Ordner ist keine Welt.")));
        }
        (source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), None)
    } else {
        let root = zip_world(source)?;
        let name = root.file_name().map_or_else(|| stem(source), |n| n.to_string_lossy().into_owned());
        (name, Some(root))
    };
    let folder = if one_folder(&name) && !name.starts_with('.') { name } else { tr("Welt") };
    let saves = game_dir.join(SAVES);
    std::fs::create_dir_all(&saves).with_context(|| format!("cannot create {}", saves.display()))?;
    let temp = fresh_temp(&saves, &folder, "importing")?;
    let copied = match &root {
        None => {
            progress.total.store(size(source), Ordering::Relaxed);
            copy_tree(source, &temp, progress)
        }
        Some(root) => unpack(source, root, &temp, progress),
    }
    .and_then(|()| place(&temp, &saves, &folder));
    if copied.is_err() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    copied
}

fn place(temp: &Path, saves: &Path, folder: &str) -> Result<PathBuf> {
    let mut last = None;
    for n in 1..100 {
        let target = if n == 1 { saves.join(folder) } else { saves.join(format!("{folder} ({n})")) };
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        match std::fs::rename(temp, &target) {
            Ok(()) => return Ok(target),
            Err(e) => last = Some(anyhow::Error::new(e).context(format!("cannot finish {}", target.display()))),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no free world name")))
}

fn zip_world(path: &Path) -> Result<PathBuf> {
    let file = std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let none = || Final(tr("In dieser Datei ist keine Welt."));
    let Ok(mut zip) = zip::ZipArchive::new(std::io::BufReader::new(file)) else { bail!(none()) };
    let mut best: Option<PathBuf> = None;
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(i) else { continue };
        let Some(name) = entry.enclosed_name() else { continue };
        if name.file_name().is_some_and(|n| n == LEVEL) {
            let root = name.parent().map(Path::to_path_buf).unwrap_or_default();
            if best.as_ref().is_none_or(|b| root.components().count() < b.components().count()) {
                best = Some(root);
            }
        }
    }
    best.ok_or_else(|| none().into())
}

/// A server of the list the games of an instance start from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub address: String,
    /// The PNG icon the game saved with the entry.
    pub icon: Option<Vec<u8>>,
    /// Where the entry stands in the file, hidden ones counted.
    pub at: usize,
}

/// The servers of the list at `path`, a servers.dat, in its order; empty when it is unreadable. A missing list shows the newest one of the game folders next to it, the one the next start adopts.
pub fn servers(path: &Path) -> Vec<Server> {
    let bytes = if std::fs::symlink_metadata(path).is_ok() { std::fs::read(path).ok() } else { super::sync::newest_servers(&game_folders(path)) };
    bytes.and_then(|bytes| parse_servers(&bytes).ok()).unwrap_or_default()
}

fn game_folders(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut folders: Vec<PathBuf> = std::fs::read_dir(instance::games_dir(dir)).into_iter().flatten().filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    folders
}

struct Raw {
    span: std::ops::Range<usize>,
    name: String,
    address: String,
    hidden: bool,
    icon: Option<Vec<u8>>,
}

impl Raw {
    fn server(&self, at: usize) -> Option<Server> {
        let address = self.address.trim().to_owned();
        if address.is_empty() || self.hidden {
            return None;
        }
        Some(Server { name: if self.name.trim().is_empty() { address.clone() } else { self.name.clone() }, address, icon: self.icon.clone(), at })
    }
}

struct Listed {
    kind_at: usize,
    kind: u8,
    count: usize,
    entries: Vec<Raw>,
}

struct Layout {
    list: Option<Listed>,
    end: usize,
}

fn layout(bytes: &[u8]) -> Result<Layout> {
    let mut r = Nbt { b: bytes, at: 0 };
    if r.u8()? != 10 {
        bail!("servers.dat does not start with a compound");
    }
    r.string()?;
    let mut list = None;
    loop {
        let end = r.at;
        let tag = r.u8()?;
        if tag == 0 {
            return Ok(Layout { list, end });
        }
        let name = r.string()?;
        if tag != 9 || name != "servers" || list.is_some() {
            r.skip(tag, 0)?;
            continue;
        }
        let kind_at = r.at;
        let kind = r.u8()?;
        let count = r.len()?;
        let mut entries = Vec::new();
        if kind != 10 {
            for _ in 0..count {
                r.skip(kind, 1)?;
            }
            list = Some(Listed { kind_at, kind, count, entries });
            continue;
        }
        for _ in 0..count {
            let start = r.at;
            let (mut name, mut address, mut hidden, mut icon) = (String::new(), String::new(), false, None);
            loop {
                let tag = r.u8()?;
                if tag == 0 {
                    break;
                }
                match (tag, r.string()?.as_str()) {
                    (8, "name") => name = r.string()?,
                    (8, "ip") => address = r.string()?,
                    (8, "icon") => icon = decode_icon(&r.string()?),
                    (1, "hidden") => hidden = r.u8()? != 0,
                    (tag, _) => r.skip(tag, 2)?,
                }
            }
            entries.push(Raw { span: start..r.at, name, address, hidden, icon });
        }
        list = Some(Listed { kind_at, kind, count, entries });
    }
}

fn parse_servers(bytes: &[u8]) -> Result<Vec<Server>> {
    let list = layout(bytes)?.list.map(|l| l.entries).unwrap_or_default();
    Ok(list.iter().enumerate().filter_map(|(at, e)| e.server(at)).collect())
}

fn decode_mutf8(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let cont = |k: usize| bytes.get(i + k).filter(|c| *c & 0xC0 == 0x80).map(|c| u16::from(c & 0x3F));
        let (unit, used) = match b {
            0..=0x7F => (Some(u16::from(b)), 1),
            0xC0..=0xDF => (cont(1).map(|c| u16::from(b & 0x1F) << 6 | c), 2),
            0xE0..=0xEF => (cont(1).zip(cont(2)).map(|(c1, c2)| u16::from(b & 0x0F) << 12 | c1 << 6 | c2), 3),
            _ => (None, 1),
        };
        units.push(unit.unwrap_or(0xFFFD));
        i += if unit.is_some() { used } else { 1 };
    }
    String::from_utf16_lossy(&units)
}

fn encode_mutf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            1..=0x7F => out.push(unit as u8),
            0 | 0x80..=0x7FF => out.extend_from_slice(&[0xC0 | (unit >> 6) as u8, 0x80 | (unit & 0x3F) as u8]),
            _ => out.extend_from_slice(&[0xE0 | (unit >> 12) as u8, 0x80 | ((unit >> 6) & 0x3F) as u8, 0x80 | (unit & 0x3F) as u8]),
        }
    }
    out
}

fn put_string(out: &mut Vec<u8>, name: &str, value: &str) -> Result<()> {
    let value = encode_mutf8(value);
    let len = u16::try_from(value.len()).map_err(|_| Final(tr("Der Text ist zu lang.")))?;
    out.push(8);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&value);
    Ok(())
}

fn broken() -> Final {
    Final(tr("Die Serverliste ist beschädigt und bleibt unverändert."))
}

fn read_servers(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_LEVEL => bail!(Final(tr("Die Serverliste ist zu groß."))),
        Ok(_) => std::fs::read(path).map(Some).with_context(|| format!("cannot read {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn list_head(entries: usize) -> Vec<u8> {
    let mut out = vec![9];
    out.extend_from_slice(&7u16.to_be_bytes());
    out.extend_from_slice(b"servers");
    out.push(10);
    out.extend_from_slice(&(entries as i32).to_be_bytes());
    out
}

fn insert_entry(bytes: Option<Vec<u8>>, at: usize, entry: &[u8]) -> Result<(Vec<u8>, usize)> {
    let Some(mut bytes) = bytes else {
        let mut out = vec![10, 0, 0];
        out.extend_from_slice(&list_head(1));
        out.extend_from_slice(entry);
        out.push(0);
        return Ok((out, 0));
    };
    let found = layout(&bytes).map_err(|_| broken())?;
    let Some(list) = found.list else {
        let mut head = list_head(1);
        head.extend_from_slice(entry);
        bytes.splice(found.end..found.end, head);
        return Ok((bytes, 0));
    };
    if list.kind != 10 && list.count != 0 {
        bail!(Final(tr("Die Serverliste hat ein unbekanntes Format und bleibt unverändert.")));
    }
    let at = at.min(list.entries.len());
    let place = match at.checked_sub(1).and_then(|p| list.entries.get(p)) {
        Some(before) => before.span.end,
        None => list.kind_at + 5,
    };
    bytes.splice(place..place, entry.iter().copied());
    bytes[list.kind_at] = 10;
    let count = i32::try_from(list.entries.len() + 1)?;
    bytes[list.kind_at + 1..list.kind_at + 5].copy_from_slice(&count.to_be_bytes());
    Ok((bytes, at))
}

fn checked(out: Vec<u8>, want: usize) -> Result<Vec<u8>> {
    let got = layout(&out)?.list.map_or(0, |l| l.entries.len());
    if got != want {
        bail!("servers.dat came out with {got} entries instead of {want}");
    }
    Ok(out)
}

fn entries_in(bytes: &Option<Vec<u8>>) -> Result<usize> {
    match bytes {
        Some(b) => Ok(layout(b).map_err(|_| broken())?.list.map_or(0, |l| l.entries.len())),
        None => Ok(0),
    }
}

fn adopted(path: &Path) -> Result<()> {
    super::sync::adopt_servers(path, &game_folders(path))
}

fn put_entry(path: &Path, entry: &[u8], at: impl FnOnce(&[u8]) -> Option<usize>) -> Result<usize> {
    super::sync::with_templates(|| {
        adopted(path)?;
        let bytes = read_servers(path)?;
        let before = entries_in(&bytes)?;
        let at = at(bytes.as_deref().unwrap_or_default()).unwrap_or(usize::MAX);
        let (out, placed) = insert_entry(bytes, at, entry)?;
        super::net::write_atomic(path, &checked(out, before + 1)?)?;
        Ok(placed)
    })
}

/// Appends a server to the list at `path`, a servers.dat made new when it is missing and no game folder has one; every other byte of the file stays. An empty name becomes the address. Returns the entry as the list shows it, which [`remove_server`] takes out again.
pub fn add_server(path: &Path, name: &str, address: &str) -> Result<Server> {
    let mut entry = Vec::new();
    put_string(&mut entry, "ip", address)?;
    put_string(&mut entry, "name", if name.trim().is_empty() { address } else { name })?;
    entry.push(0);
    let at = put_entry(path, &entry, |_| None)?;
    let name = if name.trim().is_empty() { address } else { name };
    Ok(Server { name: name.to_owned(), address: address.trim().to_owned(), icon: None, at })
}

/// An entry [`remove_server`] took out, with the neighbours it had, for [`restore_server`].
#[derive(Clone, Debug)]
pub struct Removed {
    entry: Vec<u8>,
    at: usize,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

/// Takes `server` out of the list at `path` and returns what [`restore_server`] needs; refused when the file no longer holds that server at that place.
pub fn remove_server(path: &Path, server: &Server) -> Result<Removed> {
    super::sync::with_templates(|| {
        adopted(path)?;
        let stale = || Final(tr("Die Serverliste hat sich geändert."));
        let mut bytes = read_servers(path)?.ok_or_else(stale)?;
        let found = layout(&bytes).map_err(|_| broken())?;
        let list = found.list.filter(|l| l.kind == 10).ok_or_else(stale)?;
        let raw = list.entries.get(server.at).ok_or_else(stale)?;
        if raw.server(server.at).as_ref() != Some(server) {
            return Err(stale().into());
        }
        let neighbour = |at: Option<usize>| at.and_then(|at| list.entries.get(at)).map(|e| bytes[e.span.clone()].to_vec());
        let removed = Removed { entry: bytes[raw.span.clone()].to_vec(), at: server.at, before: neighbour(server.at.checked_sub(1)), after: neighbour(Some(server.at + 1)) };
        bytes.drain(raw.span.clone());
        let count = i32::try_from(list.entries.len() - 1)?;
        bytes[list.kind_at + 1..list.kind_at + 5].copy_from_slice(&count.to_be_bytes());
        super::net::write_atomic(path, &checked(bytes, list.entries.len() - 1)?)?;
        Ok(removed)
    })
}

/// Puts an entry that [`remove_server`] took out back behind the neighbour it had before, or ahead of the one it had after, or at its old place when neither is left.
pub fn restore_server(path: &Path, back: &Removed) -> Result<()> {
    let at = |bytes: &[u8]| {
        let entries = layout(bytes).ok()?.list?.entries;
        let find = |want: &Option<Vec<u8>>| want.as_ref().and_then(|w| entries.iter().position(|e| bytes[e.span.clone()] == w[..]));
        find(&back.before).map(|p| p + 1).or_else(|| find(&back.after)).or(Some(back.at))
    };
    put_entry(path, &back.entry, at).map(|_| ())
}

fn decode_icon(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text.trim()).ok().filter(|b| !b.is_empty())
}

fn one_folder(folder: &str) -> bool {
    let mut parts = Path::new(folder).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) && !folder.contains(['/', '\\'])
}

fn fresh_temp(saves: &Path, folder: &str, what: &str) -> Result<PathBuf> {
    for n in 0..1000 {
        let temp = saves.join(format!(".{folder}.{n}.{what}"));
        match std::fs::create_dir(&temp) {
            Ok(()) => return Ok(temp),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot create {}", temp.display())),
        }
    }
    bail!("no free temporary folder in {}", saves.display())
}

pub(super) fn copy_tree(from: &Path, to: &Path, progress: &Progress) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("cannot create {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))? {
        let entry = entry?;
        let (path, name) = (entry.path(), entry.file_name());
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            copy_tree(&path, &to.join(&name), progress)?;
        } else if meta.is_file() && name == LOCK {
            progress.add(meta.len());
        } else if meta.is_file() {
            std::fs::copy(&path, to.join(&name)).with_context(|| format!("cannot copy {}", path.display()))?;
            progress.add(meta.len());
        }
    }
    Ok(())
}

/// Moves `world` to the instance's trash and returns the entry.
pub fn delete(instance_dir: &Path, world: &Path) -> Result<String> {
    if is_open(world) {
        bail!(Final(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst.")));
    }
    trash::put(instance_dir, world)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn tag(out: &mut Vec<u8>, kind: u8, name: &str) {
        out.push(kind);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }

    /// A gzipped level.dat with these values and some fields to skip around them.
    pub(crate) fn level_dat(name: &str, last_played: i64, game_type: i32, hardcore: bool) -> Vec<u8> {
        let mut b = Vec::new();
        tag(&mut b, 10, "");
        tag(&mut b, 10, "Data");
        tag(&mut b, 9, "ServerBrands");
        b.push(8);
        b.extend_from_slice(&1i32.to_be_bytes());
        b.extend_from_slice(&6u16.to_be_bytes());
        b.extend_from_slice(b"fabric");
        tag(&mut b, 10, "Version");
        tag(&mut b, 3, "Id");
        b.extend_from_slice(&4000i32.to_be_bytes());
        b.push(0);
        tag(&mut b, 12, "Seeds");
        b.extend_from_slice(&2i32.to_be_bytes());
        b.extend_from_slice(&[0; 16]);
        tag(&mut b, 8, "LevelName");
        b.extend_from_slice(&(name.len() as u16).to_be_bytes());
        b.extend_from_slice(name.as_bytes());
        tag(&mut b, 4, "LastPlayed");
        b.extend_from_slice(&last_played.to_be_bytes());
        tag(&mut b, 3, "GameType");
        b.extend_from_slice(&game_type.to_be_bytes());
        tag(&mut b, 1, "hardcore");
        b.push(u8::from(hardcore));
        tag(&mut b, 9, "Empty");
        b.push(0);
        b.extend_from_slice(&0i32.to_be_bytes());
        b.push(0);
        tag(&mut b, 3, "After");
        b.extend_from_slice(&1i32.to_be_bytes());
        b.push(0);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&b).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn level_dat_gives_name_last_played_mode_and_hardcore() {
        let level = parse_level(&level_dat("Meine Welt ü", 1_700_000_000_000, 1, true)).unwrap();
        assert_eq!(level, Level { name: Some("Meine Welt ü".into()), last_played: Some(1_700_000_000_000), mode: Some(Mode::Creative), hardcore: true });
        let level = parse_level(&level_dat("S", 1, 0, false)).unwrap();
        assert_eq!((level.mode, level.hardcore), (Some(Mode::Survival), false));
        assert_eq!(parse_level(&level_dat("X", 1, 9, false)).unwrap().mode, None);
    }

    #[test]
    fn broken_level_dats_are_errors_not_panics() {
        let good = level_dat("A", 1, 0, false);
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(&good[..]).read_to_end(&mut raw).unwrap();
        for cut in 0..raw.len() {
            assert!(parse_level(&raw[..cut]).is_err(), "{cut}");
        }
        assert!(parse_level(&[]).is_err());
        assert!(parse_level(&[0x1f, 0x8b, 0, 0]).is_err());
        let mut negative = Vec::new();
        tag(&mut negative, 10, "");
        tag(&mut negative, 7, "x");
        negative.extend_from_slice(&(-1i32).to_be_bytes());
        assert!(parse_level(&negative).is_err());
        let mut deep = Vec::new();
        tag(&mut deep, 10, "");
        for _ in 0..1000 {
            tag(&mut deep, 10, "a");
        }
        assert!(parse_level(&deep).is_err());
    }

    fn world_in(instance: &Path, account: Uuid, folder: &str) -> World {
        let dir = instance::games_dir(instance).join(account.simple().to_string()).join(SAVES).join(folder);
        std::fs::create_dir_all(dir.join("region")).unwrap();
        std::fs::write(dir.join(LEVEL), level_dat(folder, 5, 0, false)).unwrap();
        std::fs::write(dir.join("region").join("r.0.0.mca"), vec![7u8; 100_000]).unwrap();
        std::fs::write(dir.join(LOCK), "x").unwrap();
        list(instance).into_iter().find(|w| w.folder == folder && w.account == account).unwrap()
    }

    #[test]
    fn worlds_are_found_in_every_game_folder_with_their_account() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        world_in(dir.path(), a, "Eins");
        world_in(dir.path(), b, "Zwei");
        std::fs::create_dir_all(instance::games_dir(dir.path()).join(a.simple().to_string()).join(SAVES).join("kein level")).unwrap();
        let found = list(dir.path());
        assert_eq!(found.iter().map(|w| (w.account, w.name())).collect::<Vec<_>>(), vec![(a, "Eins"), (b, "Zwei")]);
        assert!(size(&found[0].dir) > 100_000);
    }

    #[test]
    fn backup_and_restore_round_trip_and_the_replaced_world_can_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let account = Uuid::from_u128(3);
        let world = world_in(dir.path(), account, "Farm");
        let progress = Progress::default();
        let backup = back_up_at(dir.path(), &world, 100, "2026-11-15 10-00-00", &progress).unwrap();
        assert_eq!(progress.fraction(), 1.);
        assert_eq!(backup.path.file_name().unwrap(), "Farm 2026-11-15 10-00-00.zip");
        let again = back_up_at(dir.path(), &world, 101, "2026-11-15 10-00-00", &Progress::default()).unwrap();
        assert_eq!(again.path.file_name().unwrap(), "Farm 2026-11-15 10-00-00 (2).zip");
        let listed = backups(dir.path());
        assert_eq!(listed.iter().map(|b| (b.at, b.account, b.folder.as_str(), b.name.as_str())).collect::<Vec<_>>(), vec![(101, account, "Farm", "Farm"), (100, account, "Farm", "Farm")]);
        std::fs::write(world.dir.join("region").join("r.0.0.mca"), b"griefed").unwrap();
        let game = instance::games_dir(dir.path()).join(account.simple().to_string());
        let restored = restore(dir.path(), &backup, &game, &Progress::default()).unwrap();
        assert_eq!(restored.world, world.dir);
        assert_eq!(std::fs::read(world.dir.join("region").join("r.0.0.mca")).unwrap(), vec![7u8; 100_000]);
        assert!(!world.dir.join(LOCK).exists());
        let entry = restored.replaced.unwrap();
        trash::put(dir.path(), &world.dir).unwrap();
        trash::take_back(dir.path(), &entry).unwrap();
        assert_eq!(std::fs::read(world.dir.join("region").join("r.0.0.mca")).unwrap(), b"griefed");
    }

    #[test]
    fn a_backup_restores_into_an_empty_game_folder_and_a_broken_one_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let account = Uuid::from_u128(4);
        let world = world_in(dir.path(), account, "Insel");
        let backup = back_up_at(dir.path(), &world, 1, "s", &Progress::default()).unwrap();
        std::fs::remove_dir_all(&world.dir).unwrap();
        let game = instance::games_dir(dir.path()).join(account.simple().to_string());
        let restored = restore(dir.path(), &backup, &game, &Progress::default()).unwrap();
        assert!(restored.replaced.is_none() && world.dir.join(LEVEL).is_file());
        std::fs::write(&backup.path, b"not a zip").unwrap();
        assert!(restore(dir.path(), &backup, &game, &Progress::default()).is_err());
        assert!(world.dir.join(LEVEL).is_file());
        assert!(std::fs::read_dir(game.join(SAVES)).unwrap().filter_map(Result::ok).all(|e| !e.file_name().to_string_lossy().starts_with('.')));
    }

    #[test]
    fn a_backup_tag_must_name_one_folder() {
        for bad in ["", ".", "..", "a/b", "a\\b", "/abs"] {
            assert!(!one_folder(bad), "{bad:?}");
        }
        assert!(one_folder("Neue Welt") && one_folder("Insel (2)"));
        let dir = tempfile::tempdir().unwrap();
        let account = Uuid::from_u128(5);
        let world = world_in(dir.path(), account, "Insel");
        let mut backup = back_up_at(dir.path(), &world, 1, "s", &Progress::default()).unwrap();
        backup.folder = String::new();
        let game = instance::games_dir(dir.path()).join(account.simple().to_string());
        assert!(restore(dir.path(), &backup, &game, &Progress::default()).is_err());
        assert!(world.dir.join(LEVEL).is_file());
    }

    #[test]
    fn copies_get_a_free_name_in_the_other_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Uuid::from_u128(5), Uuid::from_u128(6));
        let world = world_in(dir.path(), a, "Basis");
        world_in(dir.path(), b, "Basis");
        let game = instance::games_dir(dir.path()).join(b.simple().to_string());
        let copied = copy_to(&world, &game, &Progress::default()).unwrap();
        assert_eq!(copied.file_name().unwrap(), "Basis (2)");
        assert_eq!(size(&copied), size(&world.dir) - 1);
    }

    #[test]
    fn worlds_come_in_from_a_folder_or_a_zip_under_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let account = Uuid::from_u128(7);
        let world = world_in(dir.path(), account, "Basis");
        let game = instance::games_dir(dir.path()).join(account.simple().to_string());
        let from_folder = import(&world.dir, &game, &Progress::default()).unwrap();
        assert_eq!(from_folder.file_name().unwrap(), "Basis (2)");
        assert!(from_folder.join(LEVEL).is_file());
        let zipped = dir.path().join("download.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zipped).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("Insel/level.dat", options).unwrap();
        zip.write_all(&level_dat("Insel", 1, 0, false)).unwrap();
        zip.start_file("Insel/region/r.0.0.mca", options).unwrap();
        zip.write_all(b"r").unwrap();
        zip.start_file("readme.txt", options).unwrap();
        zip.finish().unwrap();
        let from_zip = import(&zipped, &game, &Progress::default()).unwrap();
        assert_eq!(from_zip.file_name().unwrap(), "Insel");
        assert!(from_zip.join("region").join("r.0.0.mca").is_file() && !from_zip.join("readme.txt").exists());
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(import(&empty, &game, &Progress::default()).is_err());
        assert!(import(&dir.path().join("readme.txt"), &game, &Progress::default()).is_err());
        assert!(std::fs::read_dir(game.join(SAVES)).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with('.')));
    }

    #[test]
    fn the_server_list_gives_names_and_addresses_in_order() {
        let mut b = Vec::new();
        tag(&mut b, 10, "");
        tag(&mut b, 9, "servers");
        b.push(10);
        b.extend_from_slice(&4i32.to_be_bytes());
        for (name, ip, hidden) in [("Farm", "farm.example:25570", 0), ("Minecraft Server", "quick.example", 1), ("", "10.0.0.2", 0), ("Leer", "  ", 0)] {
            if name == "Farm" {
                tag(&mut b, 8, "icon");
                b.extend_from_slice(&8u16.to_be_bytes());
                b.extend_from_slice(b"iVBORw0K");
            }
            tag(&mut b, 1, "hidden");
            b.push(hidden);
            tag(&mut b, 8, "name");
            b.extend_from_slice(&(name.len() as u16).to_be_bytes());
            b.extend_from_slice(name.as_bytes());
            tag(&mut b, 8, "ip");
            b.extend_from_slice(&(ip.len() as u16).to_be_bytes());
            b.extend_from_slice(ip.as_bytes());
            b.push(0);
        }
        b.push(0);
        let list = parse_servers(&b).unwrap();
        assert_eq!(
            list,
            vec![
                Server { name: "Farm".into(), address: "farm.example:25570".into(), icon: Some(vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a]), at: 0 },
                Server { name: "10.0.0.2".into(), address: "10.0.0.2".into(), icon: None, at: 2 }
            ]
        );
        for cut in 0..b.len() {
            assert!(parse_servers(&b[..cut]).is_err(), "{cut}");
        }
        assert!(servers(Path::new("missing/servers.dat")).is_empty());
    }

    fn text(out: &mut Vec<u8>, name: &str, value: &[u8]) {
        tag(out, 8, name);
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value);
    }

    fn entry(name: &str, ip: &str, hidden: Option<u8>, extra: bool) -> Vec<u8> {
        let mut b = Vec::new();
        if extra {
            tag(&mut b, 1, "acceptTextures");
            b.push(1);
        }
        if let Some(h) = hidden {
            tag(&mut b, 1, "hidden");
            b.push(h);
        }
        text(&mut b, "ip", ip.as_bytes());
        text(&mut b, "name", name.as_bytes());
        if extra {
            tag(&mut b, 10, "future");
            tag(&mut b, 3, "n");
            b.extend_from_slice(&7i32.to_be_bytes());
            b.push(0);
        }
        b.push(0);
        b
    }

    fn list_file(entries: &[Vec<u8>], kind: u8, before: bool, after: bool) -> Vec<u8> {
        let mut b = Vec::new();
        tag(&mut b, 10, "");
        if before {
            tag(&mut b, 3, "Before");
            b.extend_from_slice(&1i32.to_be_bytes());
        }
        tag(&mut b, 9, "servers");
        b.push(kind);
        b.extend_from_slice(&(entries.len() as i32).to_be_bytes());
        for e in entries {
            b.extend_from_slice(e);
        }
        if after {
            tag(&mut b, 8, "After");
            b.extend_from_slice(&2u16.to_be_bytes());
            b.extend_from_slice(b"ok");
        }
        b.push(0);
        b
    }

    fn rich() -> (Vec<Vec<u8>>, Vec<u8>) {
        let entries = vec![entry("Farm", "farm.example", None, true), entry("Quick", "quick.example", Some(1), false), entry("Zwei", "two.example:25570", None, true)];
        let file = list_file(&entries, 10, true, true);
        (entries, file)
    }

    #[test]
    fn adding_and_removing_a_server_keeps_every_other_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let (entries, file) = rich();
        std::fs::write(&path, &file).unwrap();
        let added = add_server(&path, "Neu", "new.example").unwrap();
        assert_eq!(added.at, 3);
        let after = std::fs::read(&path).unwrap();
        let want = list_file(&[entries.clone(), vec![entry("Neu", "new.example", None, false)]].concat(), 10, true, true);
        assert_eq!(after, want);
        assert_eq!(servers(&path).iter().map(|s| s.address.as_str()).collect::<Vec<_>>(), ["farm.example", "two.example:25570", "new.example"]);
        let gone = servers(&path).into_iter().find(|s| s.address == "new.example").unwrap();
        assert_eq!(gone, added);
        let removed = remove_server(&path, &gone).unwrap();
        assert_eq!(removed.entry, entry("Neu", "new.example", None, false));
        assert_eq!(std::fs::read(&path).unwrap(), file);
    }

    #[test]
    fn what_adding_returns_is_what_the_list_shows_and_removing_it_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let (_, file) = rich();
        std::fs::write(&path, &file).unwrap();
        let blank = add_server(&path, "  ", " b.example ").unwrap();
        let named = add_server(&path, " Bee ", "c.example").unwrap();
        assert_eq!(servers(&path).into_iter().filter(|s| s.at > 2).collect::<Vec<_>>(), [blank.clone(), named.clone()]);
        remove_server(&path, &blank).unwrap();
        assert_eq!(servers(&path).last(), Some(&Server { at: 3, ..named }));
        let fresh = dir.path().join("none.dat");
        let only = add_server(&fresh, "A", "a.example").unwrap();
        remove_server(&fresh, &only).unwrap();
        assert!(servers(&fresh).is_empty());
    }

    #[test]
    fn a_removed_server_comes_back_where_it_was_with_all_its_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let (entries, file) = rich();
        std::fs::write(&path, &file).unwrap();
        let first = servers(&path).remove(0);
        let removed = remove_server(&path, &first).unwrap();
        assert_eq!(removed.entry, entries[0]);
        assert_eq!(std::fs::read(&path).unwrap(), list_file(&entries[1..], 10, true, true));
        restore_server(&path, &removed).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), file);
        let second = servers(&path).remove(1);
        assert_eq!(second.at, 2);
        let removed = remove_server(&path, &second).unwrap();
        restore_server(&path, &removed).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), file);
    }

    fn plain() -> Vec<Vec<u8>> {
        vec![entry("A", "a.example", None, false), entry("B", "b.example", None, false), entry("C", "c.example", None, false)]
    }

    fn list_of(entries: &[Vec<u8>]) -> Vec<u8> {
        list_file(entries, 10, true, true)
    }

    fn undo_each(path: &Path, order: &[&str]) -> Vec<Removed> {
        order.iter().map(|a| remove_server(path, &servers(path).into_iter().find(|s| s.address == *a).unwrap()).unwrap()).collect()
    }

    #[test]
    fn undoing_removals_out_of_order_restores_the_original_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let file = list_of(&plain());
        std::fs::write(&path, &file).unwrap();
        let gone = undo_each(&path, &["a.example", "c.example"]);
        restore_server(&path, &gone[0]).unwrap();
        restore_server(&path, &gone[1]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), file);
        let gone = undo_each(&path, &["a.example", "b.example"]);
        restore_server(&path, &gone[0]).unwrap();
        restore_server(&path, &gone[1]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), file);
        let gone = undo_each(&path, &["b.example", "a.example", "c.example"]);
        for back in &gone {
            restore_server(&path, back).unwrap();
        }
        assert_eq!(servers(&path).len(), 3);
    }

    fn game_list(inst: &Path, account: &str, entries: &[Vec<u8>], age: u64) -> PathBuf {
        let folder = instance::games_dir(inst).join(account);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("servers.dat");
        std::fs::write(&file, list_of(entries)).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
        folder
    }

    #[test]
    fn adding_without_a_template_adopts_the_newest_game_list_and_a_start_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let three = plain();
        let older = game_list(dir.path(), "a1", &three[..2], 100);
        let newer = game_list(dir.path(), "a2", &three, 10);
        let path = dir.path().join("servers.dat");
        assert_eq!(servers(&path).len(), 3);
        add_server(&path, "Neu", "new.example").unwrap();
        assert_eq!(servers(&path).len(), 4);
        assert_eq!(std::fs::read(&path).unwrap(), list_of(&[three.clone(), vec![entry("Neu", "new.example", None, false)]].concat()));
        assert_eq!(std::fs::read(older.join("servers.dat.old-1")).unwrap(), list_of(&three[..2]));
        assert!(!newer.join("servers.dat.old-1").exists());
        crate::core::sync::copy_servers(&path, &older, std::slice::from_ref(&newer), true).unwrap();
        crate::core::sync::copy_servers(&path, &newer, std::slice::from_ref(&older), true).unwrap();
        assert_eq!(std::fs::read(older.join("servers.dat")).unwrap(), std::fs::read(&path).unwrap());
        assert_eq!(std::fs::read(newer.join("servers.dat")).unwrap(), std::fs::read(&path).unwrap());
        assert_eq!(servers(&newer.join("servers.dat")).len(), 4);
    }

    #[test]
    fn removing_without_a_template_adopts_too() {
        let dir = tempfile::tempdir().unwrap();
        let three = plain();
        let folder = game_list(dir.path(), "a1", &three, 10);
        let path = dir.path().join("servers.dat");
        let first = servers(&path).remove(0);
        remove_server(&path, &first).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), list_of(&three[1..]));
        assert_eq!(std::fs::read(folder.join("servers.dat")).unwrap(), list_of(&three));
    }

    #[test]
    fn an_empty_name_is_written_as_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        add_server(&path, "  ", "a.example").unwrap();
        add_server(&path, "", "b.example").unwrap();
        add_server(&path, " Bee ", "c.example").unwrap();
        let names: Vec<String> = parse_servers(&std::fs::read(&path).unwrap()).unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["a.example", "b.example", " Bee "]);
        let raw = layout(&std::fs::read(&path).unwrap()).unwrap().list.unwrap().entries;
        assert_eq!(raw[0].name, "a.example");
    }

    #[test]
    fn a_hidden_entry_is_skipped_when_a_visible_one_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let (entries, file) = rich();
        std::fs::write(&path, &file).unwrap();
        let two = servers(&path).remove(1);
        assert_eq!((two.address.as_str(), two.at), ("two.example:25570", 2));
        remove_server(&path, &two).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), list_file(&entries[..2], 10, true, true));
        assert_eq!(servers(&path).len(), 1);
    }

    #[test]
    fn a_stale_server_is_refused_and_the_file_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let (_, file) = rich();
        std::fs::write(&path, &file).unwrap();
        let mut stale = servers(&path).remove(0);
        stale.address = "other.example".into();
        assert!(remove_server(&path, &stale).is_err());
        let mut far = servers(&path).remove(0);
        far.at = 9;
        assert!(remove_server(&path, &far).is_err());
        assert!(remove_server(&dir.path().join("none.dat"), &far).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), file);
    }

    #[test]
    fn an_empty_list_of_any_kind_takes_a_server_and_a_missing_one_is_made() {
        let dir = tempfile::tempdir().unwrap();
        for kind in [0, 10] {
            let path = dir.path().join(format!("{kind}.dat"));
            std::fs::write(&path, list_file(&[], kind, true, true)).unwrap();
            add_server(&path, "A", "a.example").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), list_file(&[entry("A", "a.example", None, false)], 10, true, true));
        }
        let none = dir.path().join("made").join("servers.dat");
        add_server(&none, "A", "a.example").unwrap();
        assert_eq!(std::fs::read(&none).unwrap(), list_file(&[entry("A", "a.example", None, false)], 10, false, false));
        let mut bare = Vec::new();
        tag(&mut bare, 10, "");
        tag(&mut bare, 3, "Other");
        bare.extend_from_slice(&5i32.to_be_bytes());
        bare.push(0);
        let path = dir.path().join("bare.dat");
        std::fs::write(&path, &bare).unwrap();
        add_server(&path, "A", "a.example").unwrap();
        let out = std::fs::read(&path).unwrap();
        assert!(out.starts_with(&bare[..bare.len() - 1]));
        assert_eq!(servers(&path).len(), 1);
    }

    #[test]
    fn a_damaged_or_foreign_list_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let (_, file) = rich();
        let path = dir.path().join("servers.dat");
        std::fs::write(&path, &file[..file.len() - 3]).unwrap();
        assert!(add_server(&path, "A", "a.example").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), &file[..file.len() - 3]);
        let mut strings = Vec::new();
        tag(&mut strings, 10, "");
        tag(&mut strings, 9, "servers");
        strings.push(8);
        strings.extend_from_slice(&1i32.to_be_bytes());
        strings.extend_from_slice(&1u16.to_be_bytes());
        strings.push(b'x');
        strings.push(0);
        std::fs::write(&path, &strings).unwrap();
        assert!(add_server(&path, "A", "a.example").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), strings);
        assert!(add_server(&path, &"x".repeat(70000), "a.example").is_err());
    }

    #[test]
    fn names_with_emoji_umlauts_and_nul_round_trip_as_java_writes_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.dat");
        let name = "Bärenhöhle 🐻\0ü";
        add_server(&path, name, "bär.example").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(2).any(|w| w == [0xC0, 0x80]));
        assert!(bytes.windows(6).any(|w| w == [0xED, 0xA0, 0xBD, 0xED, 0xB0, 0xBB]));
        assert!(!bytes.windows(4).any(|w| w == "🐻".as_bytes()));
        let got = servers(&path);
        assert_eq!((got[0].name.as_str(), got[0].address.as_str()), (name, "bär.example"));
        assert_eq!(decode_mutf8(&[b'a', 0xFF, 0xC3]), "a\u{FFFD}\u{FFFD}");
        assert_eq!(decode_mutf8(&[0xED, 0xA0]), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn a_held_session_lock_means_open() {
        let dir = tempfile::tempdir().unwrap();
        let world = world_in(dir.path(), Uuid::from_u128(7), "Offen");
        assert!(!is_open(&world.dir));
        let held = std::fs::OpenOptions::new().read(true).write(true).open(world.dir.join(LOCK)).unwrap();
        held.lock().unwrap();
        assert!(is_open(&world.dir));
        drop(held);
        assert!(!is_open(&world.dir));
    }
}
