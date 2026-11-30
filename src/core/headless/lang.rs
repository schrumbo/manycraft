//! The game's own texts by translation key, read once from what the game install left on disk: English from the client
//! jar, German from the asset index objects. Nothing is fetched; a missing file leaves the built-in texts to answer, and
//! the next lookup after a few seconds tries again.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::render::VERSION;
use crate::core::i18n;
use crate::core::install::assets::object_path;

type Table = HashMap<String, String>;

const MAX_BYTES: u64 = 8 << 20;
const RETRY: Duration = Duration::from_secs(10);
const ENGLISH: &str = "assets/minecraft/lang/en_us.json";
const GERMAN: &str = "minecraft/lang/de_de.json";

enum Slot {
    Empty,
    Failed(Instant),
    Ready(&'static Table),
}

static EN: Mutex<Slot> = Mutex::new(Slot::Empty);
static DE: Mutex<Slot> = Mutex::new(Slot::Empty);

#[cfg(test)]
thread_local! {
    static TEST: std::cell::Cell<Option<&'static Table>> = const { std::cell::Cell::new(None) };
}

/// The text of `key` in the game's language for the app's: German when the app speaks German and the game has it, else English.
pub(super) fn lookup(key: &str) -> Option<&'static str> {
    tables().into_iter().flatten().find_map(|t| t.get(key)).map(String::as_str)
}

fn tables() -> [Option<&'static Table>; 2] {
    #[cfg(test)]
    if let Some(table) = TEST.with(std::cell::Cell::get) {
        return [Some(table), None];
    }
    let german = i18n::german().then(|| table(&DE, german)).flatten();
    [german, table(&EN, english)]
}

#[cfg(not(test))]
fn data_root() -> std::path::PathBuf {
    crate::core::paths::data_dir()
}

#[cfg(test)]
fn data_root() -> std::path::PathBuf {
    std::env::temp_dir().join("manycraft-no-game-data")
}

fn table(slot: &Mutex<Slot>, load: fn(&Path) -> Result<Table>) -> Option<&'static Table> {
    let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
    match &*slot {
        Slot::Ready(t) => return Some(t),
        Slot::Failed(at) if at.elapsed() < RETRY => return None,
        _ => {}
    }
    match load(&data_root()) {
        Ok(t) => {
            let t: &'static Table = Box::leak(Box::new(t));
            *slot = Slot::Ready(t);
            Some(t)
        }
        Err(_) => {
            *slot = Slot::Failed(Instant::now());
            None
        }
    }
}

fn parse(bytes: &[u8]) -> Result<Table> {
    let table: Table = serde_json::from_slice(bytes).context("not a language file")?;
    ensure!(!table.is_empty(), "empty language file");
    Ok(table)
}

fn english(root: &Path) -> Result<Table> {
    let jar = root.join("versions").join(VERSION).join(format!("{VERSION}.jar"));
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(&jar).context("no client jar")?)).context("not a jar")?;
    let entry = zip.by_name(ENGLISH).context("the jar has no English texts")?;
    ensure!(entry.size() <= MAX_BYTES, "language file too big");
    let mut bytes = Vec::new();
    entry.take(MAX_BYTES).read_to_end(&mut bytes)?;
    parse(&bytes)
}

fn german(root: &Path) -> Result<Table> {
    let version = root.join("versions").join(VERSION).join(format!("{VERSION}.json"));
    let profile: serde_json::Value = serde_json::from_slice(&std::fs::read(version).context("no version file")?)?;
    let id = profile.pointer("/assetIndex/id").and_then(|v| v.as_str()).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))).context("no asset index")?;
    let assets = root.join("assets");
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(assets.join("indexes").join(format!("{id}.json"))).context("no asset index file")?)?;
    let hash = index.pointer("/objects").and_then(|o| o.get(GERMAN)).and_then(|o| o.get("hash")).and_then(|h| h.as_str()).context("the game has no German texts")?;
    let path = object_path(&assets, hash)?;
    ensure!(std::fs::metadata(&path)?.len() <= MAX_BYTES, "language file too big");
    parse(&std::fs::read(path)?)
}

#[cfg(test)]
pub(super) fn with_table<T>(pairs: &[(&str, &str)], run: impl FnOnce() -> T) -> T {
    let table: &'static Table = Box::leak(Box::new(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()));
    TEST.with(|t| t.set(Some(table)));
    let out = run();
    TEST.with(|t| t.set(None));
    out
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn root() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("versions").join(VERSION);
        std::fs::create_dir_all(&version).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(version.join(format!("{VERSION}.jar"))).unwrap());
        zip.start_file(ENGLISH, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(br#"{"commands.op.success":"Made %s a server operator"}"#).unwrap();
        zip.finish().unwrap();
        std::fs::write(version.join(format!("{VERSION}.json")), r#"{"assetIndex":{"id":"idx"}}"#).unwrap();
        let assets = dir.path().join("assets");
        std::fs::create_dir_all(assets.join("indexes")).unwrap();
        std::fs::write(assets.join("indexes").join("idx.json"), format!(r#"{{"objects":{{"{GERMAN}":{{"hash":"{HASH}","size":9}}}}}}"#)).unwrap();
        std::fs::create_dir_all(assets.join("objects").join("01")).unwrap();
        std::fs::write(assets.join("objects").join("01").join(HASH), r#"{"commands.op.success":"%s ist jetzt Operator"}"#).unwrap();
        dir
    }

    #[test]
    fn english_comes_from_the_jar_and_german_from_the_asset_objects() {
        let dir = root();
        assert_eq!(english(dir.path()).unwrap()["commands.op.success"], "Made %s a server operator");
        assert_eq!(german(dir.path()).unwrap()["commands.op.success"], "%s ist jetzt Operator");
    }

    #[test]
    fn missing_or_broken_files_are_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        assert!(english(dir.path()).is_err() && german(dir.path()).is_err());
        let dir = root();
        std::fs::write(dir.path().join("assets").join("objects").join("01").join(HASH), "{").unwrap();
        assert!(german(dir.path()).is_err());
        std::fs::write(dir.path().join("versions").join(VERSION).join(format!("{VERSION}.json")), r#"{"assetIndex":{"id":"../x"}}"#).unwrap();
        assert!(german(dir.path()).is_err());
    }
}
