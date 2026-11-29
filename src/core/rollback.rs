//! Going back to a Manycraft older than this one without losing what it cannot read. Before the updater puts the older
//! version back, [`park`] sets aside what that version would mangle, where it does not look, and [`restore`] puts it
//! back when this version starts again. Every step is one rename or one atomic write and repeats harmlessly, so a crash
//! between any two of them loses nothing.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::history::{self, Entry, Kind};
use super::i18n::trf;
use super::updater::release;
use super::{instance, keychain, modrinth, net, store};

/// The first version that knows batches playing no instance; older ones try to move them into an instance and fail.
pub const HEADLESS_SINCE: &str = "0.10.0-beta.8";
/// The first version that keeps every secret in one keychain item on macOS.
pub const POOLED_SINCE: &str = "0.10.0-beta.11";
/// The first version after 0.9; older ones drop fields, history events and ledger columns they do not know.
pub const FIELDS_SINCE: &str = "0.10.0-beta.1";

const BATCHES: &str = "batches";
const PARKED: &str = ".parked";
const STASH: &str = "rollback-kept.json";
const BATCH_FILE: &str = "batch.json";
const SETTINGS_FILE: &str = "settings.json";
const WINDOW_FILE: &str = "window.json";
const BATCH_FIELDS: &[&[&str]] = &[&["headless_version"], &["mode"], &["conduct"], &["screenshots"], &["packs"], &["after_death"]];
const INSTANCE_FIELDS: &[&[&str]] = &[&["options", "hide_login"]];
const SETTINGS_FIELDS: &[&[&str]] = &[&["notifications", "nearby"]];
const WINDOW_FIELDS: &[&[&str]] = &[&["sidebar_width"], &["rail"], &["chat_open"], &["chat_width"]];

/// What the older version would drop when it saves, kept until this version starts again.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stash {
    batches: BTreeMap<String, Value>,
    instances: BTreeMap<String, Value>,
    settings: Option<Value>,
    window: Option<Value>,
    /// Every history entry of the games whose history the older version cannot read, by instance id and game folder.
    histories: BTreeMap<String, BTreeMap<String, Vec<Entry>>>,
}

impl Stash {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Before going back to version `to`: puts the secrets of the shared macOS keychain item back into the items each had
/// before, as versions older than [`POOLED_SINCE`] read them, and empties the shared item so this version takes the
/// older one's refreshed sign-ins over when it starts again. Runs in the app, which has the keychain's trust.
pub fn hand_back_secrets(to: &str) -> Result<()> {
    if !keychain::pooled() || !release::is_newer(POOLED_SINCE, to) {
        return Ok(());
    }
    keychain::unpool().map_err(|e| instance::Final(trf("Die Anmeldungen ließen sich nicht für Version %@ bereitlegen, deshalb bleibt diese Version: %@", &[&to, &format!("{e:#}")])).into())
}

/// Before going back to version `to` with no Manycraft running: first puts back anything an earlier going back set aside,
/// then sets aside in the data folder `root` what `to` would mangle: the fields it would drop when saving, history
/// entries it cannot read, the extra ledger columns, and batches that play no instance. Fails, with nothing lost, when
/// something set aside earlier cannot go back first.
pub fn park(root: &Path, to: &str) -> Result<()> {
    let problems = restore(root);
    if !problems.is_empty() {
        bail!(instance::Final(problems.join("\n")));
    }
    if release::is_newer(FIELDS_SINCE, to) {
        stash(root)?;
        for dir in instance_dirs(root)? {
            modrinth::plain_ledger(&dir)?;
        }
    }
    if release::is_newer(HEADLESS_SINCE, to) {
        park_batches(root)?;
    }
    Ok(())
}

/// Puts back in the data folder `root` what [`park`] set aside; nothing to do when nothing is. Returns a line in
/// everyday German for each thing that has to stay aside for now; it is tried again at the next start.
pub fn restore(root: &Path) -> Vec<String> {
    let mut problems = unpark_batches(root);
    if let Err(e) = unstash(root) {
        problems.push(trf("Was die ältere Version nicht kannte, ließ sich noch nicht zurückholen: %@", &[&format!("{e:#}")]));
    }
    problems
}

fn stash(root: &Path) -> Result<()> {
    let mut kept = Stash::default();
    for (folder, value) in batch_files(&root.join(BATCHES))? {
        if !stranded(&folder, &value)
            && let Some(part) = pick(&value, BATCH_FIELDS)
        {
            kept.batches.insert(folder, part);
        }
    }
    let mut readable = Vec::new();
    for dir in instance_dirs(root)? {
        let Some(value) = read_json(&dir.join(instance::FILE))? else { continue };
        let Some(id) = value.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
        if let Some(part) = pick(&value, INSTANCE_FIELDS) {
            kept.instances.insert(id.clone(), part);
        }
        for (game, path) in history_files(&dir) {
            let log = history::load(&path);
            if log.iter().all(|e| known_to_old(e.kind)) {
                continue;
            }
            readable.push((path, log.iter().filter(|e| known_to_old(e.kind)).cloned().collect::<Vec<Entry>>()));
            kept.histories.entry(id.clone()).or_default().insert(game, log.into_iter().collect());
        }
    }
    kept.settings = read_json(&root.join(SETTINGS_FILE))?.and_then(|v| pick(&v, SETTINGS_FIELDS));
    kept.window = read_json(&root.join(WINDOW_FILE))?.and_then(|v| pick(&v, WINDOW_FIELDS));
    if kept.is_empty() {
        return Ok(());
    }
    net::write_atomic(&root.join(STASH), &serde_json::to_vec_pretty(&kept)?)?;
    for (path, entries) in readable {
        net::write_atomic(&path, &serde_json::to_vec(&entries)?)?;
    }
    Ok(())
}

fn unstash(root: &Path) -> Result<()> {
    let path = root.join(STASH);
    let Some(bytes) = read(&path)? else { return Ok(()) };
    let kept: Stash = serde_json::from_slice(&bytes).with_context(|| format!("{} is damaged; it was left untouched", path.display()))?;
    for (id, part) in &kept.batches {
        fill_file(&root.join(BATCHES).join(id).join(BATCH_FILE), part)?;
    }
    let mut dirs = BTreeMap::new();
    for dir in instance_dirs(root)? {
        if let Some(id) = read_json(&dir.join(instance::FILE))?.and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)) {
            dirs.entry(id).or_insert(dir);
        }
    }
    for (id, part) in &kept.instances {
        if let Some(dir) = dirs.get(id) {
            fill_file(&dir.join(instance::FILE), part)?;
        }
    }
    for (id, games) in &kept.histories {
        let Some(dir) = dirs.get(id) else { continue };
        for (game, entries) in games {
            merge_history(&instance::games_dir(dir).join(game), entries)?;
        }
    }
    if let Some(part) = &kept.settings {
        fill_file(&root.join(SETTINGS_FILE), part)?;
    }
    if let Some(part) = &kept.window {
        fill_file(&root.join(WINDOW_FILE), part)?;
    }
    fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))
}

fn park_batches(root: &Path) -> Result<()> {
    let batches = root.join(BATCHES);
    let parked = batches.join(PARKED);
    for (folder, value) in batch_files(&batches)? {
        if !stranded(&folder, &value) {
            continue;
        }
        let to = parked.join(&folder);
        if fs::symlink_metadata(&to).is_ok() {
            bail!(instance::Final(trf("Der Batch „%@“ liegt schon beiseite und bleibt, wo er ist.", &[&name_of(&value, &folder)])));
        }
        fs::create_dir_all(&parked).with_context(|| format!("cannot create {}", parked.display()))?;
        fs::rename(batches.join(&folder), &to).map_err(|e| instance::Final(trf("Der Batch „%@“ ließ sich nicht beiseitelegen: %@", &[&name_of(&value, &folder), &e.to_string()])))?;
    }
    Ok(())
}

fn unpark_batches(root: &Path) -> Vec<String> {
    let batches = root.join(BATCHES);
    let parked = batches.join(PARKED);
    let entries = match fs::read_dir(&parked) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => return vec![format!("cannot read {}: {e}", parked.display())],
    };
    let mut problems = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let name = read_json(&entry.path().join(BATCH_FILE)).ok().flatten().map_or_else(|| folder.clone(), |v| name_of(&v, &folder));
        let to = batches.join(&folder);
        if fs::symlink_metadata(&to).is_ok() {
            problems.push(trf("Der Batch „%@“ bleibt beiseite in %@: Ein Batch mit seiner Kennung ist schon da.", &[&name, &parked.display().to_string()]));
            continue;
        }
        if let Err(e) = fs::rename(entry.path(), &to) {
            problems.push(trf("Der Batch „%@“ ließ sich noch nicht zurückholen: %@", &[&name, &e.to_string()]));
        }
    }
    let _ = fs::remove_dir(&parked);
    problems
}

/// Whether the batch in folder `folder` is one a version before [`HEADLESS_SINCE`] takes for a batch from before 0.9 and
/// fails to move into an instance at every start: it plays no instance and names no Minecraft version to make one of.
fn stranded(folder: &str, value: &Value) -> bool {
    let filled = |key: &str| value.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    instance::valid_id(folder) && value.get("id").and_then(Value::as_str) == Some(folder) && !filled("instance_id") && !filled("game_version")
}

fn known_to_old(kind: Kind) -> bool {
    match kind {
        Kind::Connected | Kind::Disconnected | Kind::Kicked | Kind::Banned | Kind::Crashed => true,
        Kind::StartFailed | Kind::Died | Kind::Respawned => false,
    }
}

fn merge_history(game: &Path, kept: &[Entry]) -> Result<()> {
    if !game.is_dir() {
        return Ok(());
    }
    let path = game.join(history::FILE);
    let now: Vec<Entry> = history::load(&path).into_iter().collect();
    let mut merged: Vec<Entry> = kept.to_vec();
    for entry in &now {
        if !merged.contains(entry) {
            merged.push(entry.clone());
        }
    }
    merged.sort_by_key(|e| e.at);
    let cut = merged.len().saturating_sub(history::KEPT);
    merged.drain(..cut);
    if merged == now {
        return Ok(());
    }
    net::write_atomic(&path, &serde_json::to_vec(&merged)?)
}

fn name_of(value: &Value, folder: &str) -> String {
    value.get("name").and_then(Value::as_str).unwrap_or(folder).to_owned()
}

/// The fields at `fields` that `value` has, as an object of only those; `None` when it has none.
fn pick(value: &Value, fields: &[&[&str]]) -> Option<Value> {
    let mut out = Map::new();
    for path in fields {
        let Some((last, parents)) = path.split_last() else { continue };
        let Some(found) = path.iter().try_fold(value, |v, key| v.get(key)) else { continue };
        let mut at = &mut out;
        for key in parents {
            at = at.entry(*key).or_insert_with(|| Value::Object(Map::new())).as_object_mut()?;
        }
        at.insert((*last).to_owned(), found.clone());
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// Adds to `target` every field of `part` it lacks, into nested objects too; true when anything was added.
fn fill(target: &mut Value, part: &Value) -> bool {
    let (Some(target), Some(part)) = (target.as_object_mut(), part.as_object()) else { return false };
    let mut changed = false;
    for (key, value) in part {
        match target.get_mut(key) {
            None => {
                target.insert(key.clone(), value.clone());
                changed = true;
            }
            Some(existing) => changed |= fill(existing, value),
        }
    }
    changed
}

fn fill_file(path: &Path, part: &Value) -> Result<()> {
    let Some(mut value) = read_json(path)? else { return Ok(()) };
    if fill(&mut value, part) {
        store::replace::<Value>(path, &serde_json::to_vec_pretty(&value)?)?;
    }
    Ok(())
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn read_json(path: &Path) -> Result<Option<Value>> {
    Ok(read(path)?.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).filter(Value::is_object))
}

fn visible_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", root.display())),
    };
    let mut dirs: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    dirs.sort();
    Ok(dirs)
}

fn batch_files(batches: &Path) -> Result<Vec<(String, Value)>> {
    let mut found = Vec::new();
    for (folder, dir) in visible_dirs(batches)? {
        if let Some(value) = read_json(&dir.join(BATCH_FILE))? {
            found.push((folder, value));
        }
    }
    Ok(found)
}

fn instance_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(visible_dirs(&root.join("instances"))?.into_iter().map(|(_, dir)| dir).filter(|dir| dir.join(instance::FILE).is_file()).collect())
}

fn history_files(dir: &Path) -> Vec<(String, PathBuf)> {
    visible_dirs(&instance::games_dir(dir)).unwrap_or_default().into_iter().map(|(game, path)| (game, path.join(history::FILE))).filter(|(_, path)| path.is_file()).collect()
}

#[cfg(test)]
mod tests;
