//! Instances: one game version, one loader, one mod list and one config, played alone or by any number of batches.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::batch::ModRef;
use super::options::LaunchOptions;
use super::{folders, paths, store};

/// File holding an instance in its folder.
pub const FILE: &str = "instance.json";
/// Memory a new instance gets.
pub const DEFAULT_MEMORY_MB: u32 = 2048;
const GAMES: &str = "games";
const TRASH: &str = ".trash";
pub(super) const FUTURE_MILLIS: u64 = 24 * 60 * 60 * 1000;
const COPIED: [&str; 7] = ["mods", "config", "resourcepacks", "shaderpacks", "datapacks", "options.txt", "servers.dat"];

/// The mod loader of an instance, with its pinned version; `None` follows the newest one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loader {
    Vanilla,
    Fabric(Option<String>),
    Quilt(Option<String>),
    Forge(Option<String>),
    #[serde(rename = "neoforge")]
    NeoForge(Option<String>),
}

impl Default for Loader {
    fn default() -> Self {
        Self::Fabric(None)
    }
}

/// The loader kinds in the order the create sheet offers them.
pub const LOADERS: [Loader; 5] = [Loader::Vanilla, Loader::Fabric(None), Loader::Quilt(None), Loader::Forge(None), Loader::NeoForge(None)];

impl Loader {
    /// The loader's name as people know it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Vanilla => "Vanilla",
            Self::Fabric(_) => "Fabric",
            Self::Quilt(_) => "Quilt",
            Self::Forge(_) => "Forge",
            Self::NeoForge(_) => "NeoForge",
        }
    }

    /// The pinned loader version; always `None` for Vanilla.
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Vanilla => None,
            Self::Fabric(v) | Self::Quilt(v) | Self::Forge(v) | Self::NeoForge(v) => v.as_deref(),
        }
    }

    /// The same kind pinned to `version`.
    pub fn with_version(&self, version: Option<String>) -> Self {
        match self {
            Self::Vanilla => Self::Vanilla,
            Self::Fabric(_) => Self::Fabric(version),
            Self::Quilt(_) => Self::Quilt(version),
            Self::Forge(_) => Self::Forge(version),
            Self::NeoForge(_) => Self::NeoForge(version),
        }
    }

    /// Whether both are the same loader, whatever their versions.
    pub fn same_kind(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Whether the loader runs mods at all.
    pub fn takes_mods(&self) -> bool {
        !matches!(self, Self::Vanilla)
    }

}

/// What a game is played with: version, loader, mods and memory. Its folder holds the shared `mods/`, `config/`,
/// `resourcepacks/`, `shaderpacks/` and `datapacks/`, the `options.txt` and `servers.dat` templates, and one game folder per account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub game_version: String,
    #[serde(default)]
    pub loader: Loader,
    #[serde(default)]
    pub mods: Vec<ModRef>,
    /// File names in the shared mods folder that are not on Modrinth; syncing never deletes them.
    #[serde(default)]
    pub local_mods: Vec<String>,
    /// File names (as listed in `mods` or `local_mods`) of mods that are switched off; in the shared mods folder their file ends in `.disabled`.
    #[serde(default)]
    pub disabled: Vec<String>,
    /// The memory of [`Instance::own_memory`]; older versions read only this.
    #[serde(default = "default_memory")]
    pub memory_mb: u32,
    /// Whether `memory_mb` is the instance's own choice even where it equals the old default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory_own: bool,
    /// The memory the game starts with (`-Xms`) that this instance chose itself; `None` follows the launcher default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_min_mb: Option<u32>,
    #[serde(default)]
    pub jvm_args: Vec<String>,
    #[serde(default, skip_serializing_if = "LaunchOptions::is_default")]
    pub options: LaunchOptions,
    /// The account that last played this instance alone.
    #[serde(default)]
    pub last_account: Option<Uuid>,
    /// The account this instance always plays with alone; the active account when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_account: Option<Uuid>,
    /// The Modrinth project of the modpack this instance was installed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// Whether a game played alone starts with the companion agent; batches always do.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub companion: bool,
    /// The library group this instance is listed under; ungrouped when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Whether this instance stays out of the sync and keeps its own files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_out: bool,
    /// Fields a newer version wrote that this one does not know, written back unchanged.
    #[serde(flatten)]
    pub kept: serde_json::Map<String, serde_json::Value>,
}

fn default_memory() -> u32 {
    DEFAULT_MEMORY_MB
}

impl Instance {
    /// The memory this instance chose itself; `None` follows the launcher default.
    pub fn own_memory(&self) -> Option<u32> {
        (self.memory_own || self.memory_mb != DEFAULT_MEMORY_MB).then_some(self.memory_mb)
    }

    /// The memory each game of this instance gets: its own, else the launcher default.
    pub fn memory(&self) -> u32 {
        self.own_memory().unwrap_or_else(|| super::settings::active().game.memory_mb)
    }

    /// Makes `mb` the instance's own memory, or with `None` lets it follow the launcher default.
    pub fn set_memory(&mut self, mb: Option<u32>) {
        self.memory_mb = mb.unwrap_or(DEFAULT_MEMORY_MB);
        self.memory_own = mb.is_some();
    }

    /// The starting memory this instance chose itself; `None` follows the launcher default.
    pub fn own_memory_min(&self) -> Option<u32> {
        self.memory_min_mb
    }

    /// The memory each game of this instance starts with, never above [`Instance::memory`]: its own, else the launcher
    /// default; `None` leaves the start to Java.
    pub fn memory_min(&self) -> Option<u32> {
        self.memory_min_mb.or_else(|| super::settings::active().game.memory_min_mb).map(|min| min.min(self.memory()))
    }

    /// Makes `mb` the instance's own starting memory, or with `None` lets it follow the launcher default.
    pub fn set_memory_min(&mut self, mb: Option<u32>) {
        self.memory_min_mb = mb;
    }

    /// A new instance for `game_version` with `loader`, a fresh id and no mods.
    pub fn new(name: &str, game_version: &str, loader: Loader) -> Self {
        Self {
            id: Uuid::new_v4().simple().to_string(),
            name: name.to_owned(),
            icon: None,
            game_version: game_version.to_owned(),
            loader,
            mods: Vec::new(),
            local_mods: Vec::new(),
            disabled: Vec::new(),
            memory_mb: DEFAULT_MEMORY_MB,
            memory_min_mb: None,
            memory_own: false,
            jvm_args: Vec::new(),
            options: LaunchOptions::default(),
            last_account: None,
            default_account: None,
            pack: None,
            companion: false,
            group: None,
            sync_out: false,
            kept: serde_json::Map::new(),
        }
    }

    /// Folder holding `instance.json`, the shared folders, the templates and the game folders, found by the id in
    /// its `instance.json`. An instance that has no folder (any more) gets a path no instance is in.
    pub fn dir(&self) -> PathBuf {
        dir_in(&instances_dir(), &self.id)
    }

    /// The picture the instance shows in place of its initial, when it has one.
    pub fn icon_path(&self) -> Option<PathBuf> {
        self.icon.as_deref().filter(|name| icon_name(name)).map(|name| self.dir().join(name))
    }

    /// Shared mod folder every game of the instance links to.
    pub fn mods_dir(&self) -> PathBuf {
        self.dir().join("mods")
    }

    /// Shared config folder every game of the instance links to.
    pub fn config_dir(&self) -> PathBuf {
        self.dir().join("config")
    }

    /// Shared resource pack folder every game of the instance links to.
    pub fn resourcepacks_dir(&self) -> PathBuf {
        self.dir().join("resourcepacks")
    }

    /// Shared shader pack folder every game of the instance links to.
    pub fn shaderpacks_dir(&self) -> PathBuf {
        self.dir().join("shaderpacks")
    }

    /// Shared data pack folder every game of the instance links to, loaded into new worlds by a mod like Global Packs.
    pub fn datapacks_dir(&self) -> PathBuf {
        self.dir().join("datapacks")
    }

    /// Game options every game starts from; a game that saves its options updates the keys it changed.
    pub fn options_template(&self) -> PathBuf {
        self.dir().join("options.txt")
    }

    /// Server list every game starts from; a game that saves its list replaces it.
    pub fn servers_template(&self) -> PathBuf {
        self.dir().join("servers.dat")
    }

    /// Folder holding one game folder per account.
    pub fn games_dir(&self) -> PathBuf {
        games_dir(&self.dir())
    }

    /// Game folder of `account` in this instance, shared by every batch that plays it and by solo play.
    pub fn game_dir(&self, account: Uuid) -> PathBuf {
        self.games_dir().join(account.simple().to_string())
    }

    /// When a game of this instance last started, read from the newest game log; None when none ever did.
    pub fn last_played(&self) -> Option<std::time::SystemTime> {
        std::fs::read_dir(self.games_dir()).ok()?.filter_map(Result::ok).filter_map(|e| std::fs::metadata(e.path().join("logs").join("latest.log")).and_then(|m| m.modified()).ok()).max()
    }

    /// Game folders that exist, other than the one of `account`.
    pub fn other_games(&self, account: Uuid) -> Vec<PathBuf> {
        let own = account.simple().to_string();
        let Ok(entries) = std::fs::read_dir(self.games_dir()) else { return Vec::new() };
        entries.filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy() != own && e.path().is_dir()).map(|e| e.path()).collect()
    }

    /// "Minecraft 26.3 · Fabric 0.16.5", the version line of the instance page.
    pub fn version_line(&self) -> String {
        match (&self.loader, self.loader.version()) {
            (Loader::Vanilla, _) => format!("Minecraft {}", self.game_version),
            (loader, Some(v)) => format!("Minecraft {} · {} {v}", self.game_version, loader.name()),
            (loader, None) => format!("Minecraft {} · {}", self.game_version, loader.name()),
        }
    }
}

pub(super) fn dir_in(root: &Path, id: &str) -> PathBuf {
    folders::find(root, id).unwrap_or_else(|| root.join(id))
}

/// The folder of instance `id`, checked against its `instance.json`; an error when it has none.
pub fn existing(id: &str) -> Result<PathBuf> {
    existing_in(&instances_dir(), id)
}

pub(super) fn existing_in(root: &Path, id: &str) -> Result<PathBuf> {
    if !valid_id(id) {
        bail!("invalid instance id {id:?}");
    }
    folders::find_fresh(root, id).with_context(|| super::i18n::tr("Diese Instanz gibt es nicht mehr."))
}

/// `games/` inside the instance folder `dir`.
pub fn games_dir(dir: &Path) -> PathBuf {
    dir.join(GAMES)
}

/// Folder holding one subfolder per instance.
pub fn instances_dir() -> PathBuf {
    paths::instances_dir()
}

/// All saved instances, sorted by name. An instance whose file cannot be read is an error, never skipped silently.
pub fn load_all() -> Result<Vec<Instance>> {
    load_all_in(&instances_dir())
}

/// Saves `instance` atomically under a lock, refusing to overwrite a change another Manycraft made since this thread loaded it.
pub fn save(instance: &Instance) -> Result<()> {
    save_in(&instances_dir(), instance)
}

/// A name for a new instance from `wanted` that no instance in `taken` has: "Farm", "Farm 2", ….
pub fn free_name(wanted: &str, taken: &[String]) -> String {
    let wanted = wanted.trim();
    let base = if wanted.is_empty() { "Minecraft" } else { wanted };
    let used = |n: &str| taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    if !used(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|n| !used(n)).unwrap_or_else(|| base.to_owned())
}

pub(super) fn load_all_in(root: &Path) -> Result<Vec<Instance>> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", root.display())),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file = entry.path().join(FILE);
        if entry.file_name().to_string_lossy().starts_with('.') || !store::exists(&file) {
            continue;
        }
        if let Some(instance) = store::load::<Instance>(&file)? {
            found.push((entry.file_name(), instance));
        }
    }
    let kept = folders::settle(root, &found.iter().map(|(f, i)| (f.clone(), i.id.clone(), i.name.clone())).collect::<Vec<_>>());
    let mut instances: Vec<Instance> = found.into_iter().filter(|(f, _)| kept.contains(f)).map(|(_, i)| i).collect();
    instances.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    Ok(instances)
}

pub(super) fn save_in(root: &Path, instance: &Instance) -> Result<()> {
    if !valid_id(&instance.id) {
        bail!("invalid instance id {:?}", instance.id);
    }
    match folders::find_fresh(root, &instance.id) {
        Some(dir) => save_into(root, &dir, instance),
        None => {
            folders::may_create(root, &instance.id)?;
            let dir = folders::create(root, &instance.name)?;
            save_into(root, &dir, instance).inspect_err(|_| {
                let _ = std::fs::remove_dir(&dir);
            })
        }
    }
}

/// Saves `instance` into `dir`, a folder under `root` that holds it or was just made for it.
pub(super) fn save_into(root: &Path, dir: &Path, instance: &Instance) -> Result<()> {
    if !valid_id(&instance.id) {
        bail!("invalid instance id {:?}", instance.id);
    }
    let file = dir.join(FILE);
    let created = std::fs::symlink_metadata(&file).is_err();
    if created {
        store::forget(&file);
    }
    store::write::<Instance>(&file, &serde_json::to_vec_pretty(instance)?, |_| Ok(()))?;
    folders::remember(root, &instance.id, dir);
    if created && let Err(e) = super::origin::record(dir, instance) {
        eprintln!("the start of {} was not kept: {e:#}", instance.name);
    }
    Ok(())
}

const ICON_MAX_BYTES: u64 = 4 * 1024 * 1024;
const ICON_TYPES: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];

fn icon_name(name: &str) -> bool {
    let path = Path::new(name);
    name.starts_with("icon-") && path.file_name().is_some_and(|n| n == name) && path.extension().is_some_and(|e| ICON_TYPES.iter().any(|t| e.eq_ignore_ascii_case(t)))
}

/// Copies the picture at `source` into the folder of instance `id` as its icon, or takes the icon away when `source`
/// is `None`, and returns the instance as saved. Only an icon this function placed is ever removed.
pub fn set_icon(id: &str, source: Option<&Path>) -> Result<Instance> {
    set_icon_in(&instances_dir(), id, source)
}

pub(super) fn set_icon_in(root: &Path, id: &str, source: Option<&Path>) -> Result<Instance> {
    let mut made = load_all_in(root)?.into_iter().find(|i| i.id == id).ok_or_else(|| Final(super::i18n::tr("Diese Instanz gibt es nicht mehr.")))?;
    let dir = existing_in(root, &made.id)?;
    let old = made.icon.clone().filter(|n| icon_name(n));
    made.icon = match source {
        None => None,
        Some(source) => {
            let ext = source.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).filter(|e| ICON_TYPES.contains(&e.as_str()));
            let fits = std::fs::metadata(source).is_ok_and(|m| m.is_file() && m.len() <= ICON_MAX_BYTES);
            let Some(ext) = ext.filter(|_| fits && image::ImageReader::open(source).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok()).is_some()) else {
                bail!(Final(super::i18n::tr("Das Bild lässt sich nicht lesen. Nimm ein PNG, JPG, WebP oder GIF bis 4 MB.")));
            };
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            let name = format!("icon-{stamp}.{ext}");
            let temp = dir.join(format!(".{name}.part"));
            if let Err(e) = std::fs::copy(source, &temp) {
                let _ = std::fs::remove_file(&temp);
                return Err(anyhow::Error::new(e).context(format!("cannot copy {}", source.display())));
            }
            if let Err(e) = std::fs::rename(&temp, dir.join(&name)) {
                let _ = std::fs::remove_file(&temp);
                return Err(anyhow::Error::new(e).context("cannot place the icon"));
            }
            Some(name)
        }
    };
    if let Err(e) = save_in(root, &made) {
        if let Some(new) = made.icon.as_deref() {
            let _ = std::fs::remove_file(dir.join(new));
        }
        return Err(e);
    }
    if let Some(old) = old.filter(|o| made.icon.as_deref() != Some(o.as_str())) {
        let _ = std::fs::remove_file(dir.join(old));
    }
    Ok(made)
}

/// Remembers that instance `id` came from the Modrinth project `project`, and returns the instance as saved.
pub fn set_pack(id: &str, project: &str) -> Result<Instance> {
    set_pack_in(&instances_dir(), id, project)
}

pub(super) fn set_pack_in(root: &Path, id: &str, project: &str) -> Result<Instance> {
    let mut made = load_all_in(root)?.into_iter().find(|i| i.id == id).ok_or_else(|| Final(super::i18n::tr("Diese Instanz gibt es nicht mehr.")))?;
    made.pack = Some(project.to_owned());
    save_in(root, &made)?;
    Ok(made)
}

/// Saves `instance` under its new name and moves its folder to match. Refused while a game of it runs; a save that
/// fails moves the folder back.
pub fn save_renamed(instance: &Instance) -> Result<()> {
    save_renamed_in(&instances_dir(), instance, &folders::running)
}

pub(super) fn save_renamed_in(root: &Path, instance: &Instance, busy: &dyn Fn(&str) -> bool) -> Result<()> {
    let moving = folders::rename_in(root, &instance.id, &instance.name, busy)?;
    if let Err(e) = save_into(root, &moving.to, instance) {
        if let Err(back) = moving.undo(root, &instance.id) {
            eprintln!("{} stays in {}: {back:#}", instance.name, moving.to.display());
        }
        return Err(e);
    }
    Ok(())
}

/// Whether `id` can name a folder without escaping it.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Deletes the instance with its mods, configs, worlds and game folders. Callers check first that no batch uses
/// it and no game of it runs.
pub fn delete(instance: &Instance) -> Result<()> {
    delete_in(&instances_dir(), instance)?;
    if instance.options.gpu.is_some() {
        let _ = super::gpu::release(&instance.id);
    }
    Ok(())
}

pub(super) fn delete_in(root: &Path, instance: &Instance) -> Result<()> {
    if !valid_id(&instance.id) {
        bail!("invalid instance id {:?}", instance.id);
    }
    let Some(dir) = folders::find_fresh(root, &instance.id) else { return Ok(()) };
    folders::verify(&dir, &instance.id)?;
    folders::forget(root, &instance.id);
    for file in [store::backup_path(&dir.join(FILE)), dir.join(FILE)] {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).with_context(|| format!("cannot delete {}", dir.display())),
            _ => {}
        }
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("cannot delete {}", dir.display()))?;
    }
    Ok(())
}

/// Moves the instance folder out of `instances/` into its own entry `.trash/<id>-<unix_millis>` on the same volume, and
/// returns the entry name [`untrash`] and [`purge`] take. Callers check first that no batch uses it and no game of it runs.
pub fn trash(instance: &Instance) -> Result<String> {
    trash_in(&instances_dir(), instance, now_millis())
}

pub(super) fn trash_dir(root: &Path) -> PathBuf {
    root.join(TRASH)
}

pub(super) fn trash_in(root: &Path, instance: &Instance, millis: u64) -> Result<String> {
    if !valid_id(&instance.id) {
        bail!("invalid instance id {:?}", instance.id);
    }
    let entry = format!("{}-{millis}", instance.id);
    let trash = root.join(TRASH);
    let from = existing_in(root, &instance.id)?;
    folders::verify(&from, &instance.id)?;
    let to = trash.join(&entry);
    if std::fs::symlink_metadata(&to).is_ok() {
        bail!("trash entry {entry} exists already");
    }
    std::fs::create_dir_all(&trash).with_context(|| format!("cannot create {}", trash.display()))?;
    folders::move_dir(&from, &to).with_context(|| format!("cannot move {} to the trash", from.display()))?;
    folders::forget(root, &instance.id);
    Ok(entry)
}

/// A refusal no retry changes; its text is plain German.
#[derive(Debug)]
pub struct Final(pub String);

impl std::fmt::Display for Final {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Final {}

/// Moves the trash entry `entry` back to `instances/` and returns the instance. Refused for good ([`Final`]) when an
/// instance with that id exists again, the entry is gone or its instance file is damaged.
pub fn untrash(entry: &str) -> Result<Instance> {
    untrash_in(&instances_dir(), entry)
}

pub(super) fn untrash_in(root: &Path, entry: &str) -> Result<Instance> {
    let missing = || Final(super::i18n::tr("Die Instanz liegt nicht mehr im Papierkorb."));
    let (id, _) = parse_entry(entry).ok_or_else(|| anyhow::Error::new(missing()).context(format!("invalid trash entry {entry:?}")))?;
    let from = root.join(TRASH).join(entry);
    let _naming = folders::naming(root)?;
    if folders::find_fresh(root, id).is_some() {
        bail!(Final(super::i18n::tr("Es gibt schon eine Instanz mit dieser Kennung.")));
    }
    if std::fs::symlink_metadata(&from).is_err() {
        bail!(missing());
    }
    let name = [from.join(FILE), store::backup_path(&from.join(FILE))].iter().find_map(|f| std::fs::read(f).ok().and_then(|b| serde_json::from_slice::<Instance>(&b).ok())).map(|i| i.name).unwrap_or_default();
    let to = folders::claim(root, &name);
    folders::move_dir(&from, &to).with_context(|| format!("cannot move {} back", from.display()))?;
    let file = to.join(FILE);
    let damaged = |e: anyhow::Error| {
        let text = Final(super::i18n::tr("Die Instanz im Papierkorb ist beschädigt. Ihre Dateien bleiben dort unverändert."));
        anyhow::Error::new(text).context(format!("{} is damaged: {e:#}", file.display()))
    };
    let parse = |path: &Path| -> Result<Instance, (bool, anyhow::Error)> {
        let bytes = std::fs::read(path).map_err(|e| (e.kind() == std::io::ErrorKind::NotFound, e.into()))?;
        serde_json::from_slice(&bytes).map_err(|e| (store::damage(&bytes, &e), e.into()))
    };
    let loaded = match parse(&file) {
        Ok(instance) => Ok(instance),
        Err((true, e)) => parse(&store::backup_path(&file)).map_err(|_| damaged(e)),
        Err((false, e)) => Err(damaged(e)),
    };
    match loaded {
        Ok(instance) if instance.id == id => {
            folders::remember(root, id, &to);
            Ok(instance)
        }
        Ok(_) => {
            let _ = std::fs::rename(&to, &from);
            Err(damaged(anyhow::anyhow!("the instance file names another instance")))
        }
        Err(e) => {
            let _ = std::fs::rename(&to, &from);
            Err(e)
        }
    }
}

/// Deletes the trash entry `entry` for good; not being there is fine.
pub fn purge(entry: &str) -> Result<()> {
    purge_in(&instances_dir(), entry)
}

pub(super) fn purge_in(root: &Path, entry: &str) -> Result<()> {
    parse_entry(entry).with_context(|| format!("invalid trash entry {entry:?}"))?;
    remove_dir(&root.join(TRASH).join(entry))
}

/// Deletes the trash entries of deleted instances and of resets older than `older_than` or stamped more than a day ahead of now, one entry at a time; names that are not entries stay.
pub fn purge_stale(older_than: Duration) -> Result<()> {
    purge_stale_in(&instances_dir(), now_millis(), older_than)
}

pub(super) fn purge_stale_in(root: &Path, now: u64, older_than: Duration) -> Result<()> {
    let trash = root.join(TRASH);
    let entries = match std::fs::read_dir(&trash) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", trash.display())),
    };
    let cutoff = now.saturating_sub(u64::try_from(older_than.as_millis()).unwrap_or(u64::MAX));
    let ahead = now.saturating_add(FUTURE_MILLIS);
    let mut first = Ok(());
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(millis) = name.to_str().and_then(|n| parse_entry(n).map(|(_, millis)| millis).or_else(|| super::origin::parse_reset(n))) else { continue };
        if entry.path().join(super::origin::KEEP).exists() {
            continue;
        }
        if (millis < cutoff || millis > ahead)
            && let Err(e) = remove_dir(&entry.path())
            && first.is_ok()
        {
            first = Err(e);
        }
    }
    first
}

/// Held, besides the shared one of the install, while a game of instance `id` runs; a reset of that instance refuses while it is held.
pub(super) fn hold(id: &str) -> Option<super::lock::Guard> {
    hold_in(&instances_dir(), id)
}

pub(super) fn hold_in(root: &Path, id: &str) -> Option<super::lock::Guard> {
    if !valid_id(id) {
        return None;
    }
    super::lock::try_shared(&folders::in_use_lock(root, id)).ok().flatten()
}

/// Takes the exclusive hold on instance `id`; refused with a short reason while a game of it runs, here or in another window.
pub(super) fn quiet_in(root: &Path, id: &str) -> Result<super::lock::Guard> {
    if !valid_id(id) {
        bail!("invalid instance id {id:?}");
    }
    super::lock::try_exclusive(&folders::in_use_lock(root, id))?.with_context(|| super::i18n::tr("Gerade laufen Spiele. Stoppe sie zuerst."))
}

pub(super) fn parse_entry(entry: &str) -> Option<(&str, u64)> {
    let (id, millis) = entry.split_once('-')?;
    if !valid_id(id) || millis.is_empty() || !millis.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, millis.parse().ok()?))
}

pub(super) fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn remove_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("cannot delete {}", dir.display())),
        _ => Ok(()),
    }
}

/// A copy of `source` named `name` with a fresh id: its settings, mods, configs, packs and templates. Game folders
/// and worlds stay with `source`; links are not followed. A copy that fails halfway is removed again.
pub fn clone(source: &Instance, name: &str) -> Result<Instance> {
    clone_in(&instances_dir(), source, name)
}

pub(super) fn clone_in(root: &Path, source: &Instance, name: &str) -> Result<Instance> {
    if !valid_id(&source.id) {
        bail!("invalid instance id {:?}", source.id);
    }
    let made = Instance { id: Uuid::new_v4().simple().to_string(), name: name.to_owned(), last_account: None, ..source.clone() };
    let from = existing_in(root, &source.id)?;
    let to = folders::create(root, &made.name)?;
    let copied = (|| -> Result<()> {
        for item in COPIED.iter().copied().chain(made.icon.as_deref().filter(|n| icon_name(n))) {
            copy_tree(&from.join(item), &to.join(item))?;
        }
        save_into(root, &to, &made)
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&to);
        return Err(e);
    }
    Ok(made)
}

pub(super) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(from) else { return Ok(()) };
    if meta.is_dir() {
        std::fs::create_dir_all(to).with_context(|| format!("cannot create {}", to.display()))?;
        for entry in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        std::fs::copy(from, to).with_context(|| format!("cannot copy {}", from.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_is_saved_when_set_and_absent_from_the_file_when_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut made = Instance::new("Farm", "26.3", Loader::Vanilla);
        save_in(dir.path(), &made).unwrap();
        let plain = std::fs::read_to_string(dir_in(dir.path(), &made.id).join(FILE)).unwrap();
        assert!(!plain.contains("group"));
        made.group = Some("Fabrik".into());
        save_in(dir.path(), &made).unwrap();
        assert_eq!(load_all_in(dir.path()).unwrap()[0].group.as_deref(), Some("Fabrik"));
        let cloned = clone_in(dir.path(), &made, "Farm 2").unwrap();
        assert_eq!(cloned.group.as_deref(), Some("Fabrik"));
    }

    #[test]
    fn a_missing_root_is_no_instances_and_a_broken_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_all_in(&dir.path().join("none")).unwrap().is_empty());
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(load_all_in(&file).is_err());
    }

    #[test]
    fn deleting_twice_is_fine_and_a_blocked_delete_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let made = Instance::new("Gone", "26.3", Loader::Vanilla);
        save_in(dir.path(), &made).unwrap();
        let games = games_dir(&dir_in(dir.path(), &made.id));
        std::fs::create_dir_all(games.join(Uuid::from_u128(1).simple().to_string())).unwrap();
        std::fs::create_dir_all(games.join(Uuid::from_u128(2).simple().to_string())).unwrap();
        std::fs::write(games.join("stray.txt"), "x").unwrap();
        delete_in(dir.path(), &made).unwrap();
        assert!(!dir_in(dir.path(), &made.id).exists());
        delete_in(dir.path(), &made).unwrap();
        let blocked = Instance::new("Blocked", "26.3", Loader::Vanilla);
        save_in(dir.path(), &blocked).unwrap();
        std::fs::create_dir_all(store::backup_path(&dir_in(dir.path(), &blocked.id).join(FILE)).join("held")).unwrap();
        assert!(delete_in(dir.path(), &blocked).is_err());
    }

    #[test]
    fn round_trip_and_sorted_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = Instance::new("zeta", "26.3", Loader::Fabric(Some("0.16.5".into())));
        b.jvm_args = vec!["-XX:+UseG1GC".into()];
        b.last_account = Some(Uuid::from_u128(7));
        let a = Instance::new("Alpha", "26.3", Loader::Vanilla);
        save_in(dir.path(), &b).unwrap();
        save_in(dir.path(), &a).unwrap();
        assert_eq!(load_all_in(dir.path()).unwrap(), vec![a, b]);
    }

    #[test]
    fn memory_follows_the_launcher_default_until_the_instance_picks_its_own() {
        let mut i = Instance::new("A", "26.3", Loader::Vanilla);
        assert_eq!((i.own_memory(), i.memory()), (None, crate::core::settings::active().game.memory_mb));
        i.set_memory(Some(DEFAULT_MEMORY_MB));
        assert_eq!(i.own_memory(), Some(DEFAULT_MEMORY_MB));
        let back: Instance = serde_json::from_str(&serde_json::to_string(&i).unwrap()).unwrap();
        assert_eq!(back.own_memory(), Some(DEFAULT_MEMORY_MB));
        i.set_memory(None);
        let json = serde_json::to_string(&i).unwrap();
        assert!(!json.contains("memory_own") && json.contains(&format!("\"memory_mb\":{DEFAULT_MEMORY_MB}")));
        let old: Instance = serde_json::from_str(r#"{"id":"a1","name":"A","game_version":"26.3","memory_mb":3072}"#).unwrap();
        assert_eq!(old.own_memory(), Some(3072));
    }

    #[test]
    fn the_starting_memory_is_the_instances_own_or_the_launchers_and_never_above_the_most() {
        let mut i = Instance::new("A", "26.3", Loader::Vanilla);
        assert_eq!(i.own_memory_min(), None);
        assert!(!serde_json::to_string(&i).unwrap().contains("memory_min_mb"));
        i.set_memory(Some(2048));
        i.set_memory_min(Some(1024));
        assert_eq!((i.own_memory_min(), i.memory_min()), (Some(1024), Some(1024)));
        let back: Instance = serde_json::from_str(&serde_json::to_string(&i).unwrap()).unwrap();
        assert_eq!(back.own_memory_min(), Some(1024));
        i.set_memory(Some(512));
        assert_eq!(i.memory_min(), Some(512), "the start never asks for more than the game may grow to");
        let old: Instance = serde_json::from_str(r#"{"id":"a1","name":"A","game_version":"26.3","memory_mb":3072}"#).unwrap();
        assert_eq!(old.own_memory_min(), None);
    }

    #[test]
    fn loaders_serialize_compactly_and_old_files_get_defaults() {
        let json = |l: &Loader| serde_json::to_string(l).unwrap();
        assert_eq!(json(&Loader::Vanilla), r#""vanilla""#);
        assert_eq!(json(&Loader::Fabric(Some("0.16.5".into()))), r#"{"fabric":"0.16.5"}"#);
        assert_eq!(json(&Loader::NeoForge(None)), r#"{"neoforge":null}"#);
        for l in LOADERS {
            assert_eq!(serde_json::from_str::<Loader>(&json(&l)).unwrap(), l);
        }
        let i: Instance = serde_json::from_str(r#"{"id":"a1","name":"A","game_version":"26.3"}"#).unwrap();
        assert_eq!(i.loader, Loader::Fabric(None));
        assert_eq!(i.memory_mb, DEFAULT_MEMORY_MB);
        assert!(i.mods.is_empty() && i.local_mods.is_empty() && i.disabled.is_empty() && i.jvm_args.is_empty() && i.icon.is_none() && i.last_account.is_none());
    }

    #[test]
    fn loader_kinds_versions_and_lines() {
        let f = Loader::Fabric(Some("0.16".into()));
        assert_eq!(f.version(), Some("0.16"));
        assert!(f.same_kind(&Loader::Fabric(None)) && !f.same_kind(&Loader::Quilt(None)));
        assert_eq!(Loader::Vanilla.with_version(Some("1".into())), Loader::Vanilla);
        assert_eq!(Loader::Forge(None).with_version(Some("47".into())), Loader::Forge(Some("47".into())));
        assert!(f.takes_mods() && Loader::Quilt(None).takes_mods() && !Loader::Vanilla.takes_mods());
        let mut i = Instance::new("A", "26.3", f);
        assert_eq!(i.version_line(), "Minecraft 26.3 · Fabric 0.16");
        i.loader = Loader::Fabric(None);
        assert_eq!(i.version_line(), "Minecraft 26.3 · Fabric");
        i.loader = Loader::Vanilla;
        assert_eq!(i.version_line(), "Minecraft 26.3");
    }

    #[test]
    fn free_names_count_up_ignoring_case() {
        let taken = vec!["Farm".to_owned(), "farm 2".to_owned()];
        assert_eq!(free_name("Farm", &taken), "Farm 3");
        assert_eq!(free_name(" Spawn ", &taken), "Spawn");
        assert_eq!(free_name("", &[]), "Minecraft");
    }

    #[test]
    fn ids_that_could_escape_the_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut i = Instance::new("x", "26.3", Loader::Vanilla);
        i.id = "../evil".into();
        assert!(save_in(dir.path(), &i).is_err());
        assert!(delete_in(dir.path(), &i).is_err());
    }

    #[test]
    fn delete_removes_only_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let a = Instance::new("a", "26.3", Loader::Vanilla);
        let b = Instance::new("b", "26.3", Loader::Vanilla);
        save_in(dir.path(), &a).unwrap();
        save_in(dir.path(), &b).unwrap();
        std::fs::create_dir_all(dir_in(dir.path(), &a.id).join("games").join("x").join("saves")).unwrap();
        delete_in(dir.path(), &a).unwrap();
        assert!(!dir_in(dir.path(), &a.id).exists());
        assert_eq!(load_all_in(dir.path()).unwrap(), vec![b]);
    }

    #[test]
    fn a_clone_copies_settings_and_shared_files_but_no_games() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Instance::new("Farm", "26.3", Loader::Fabric(Some("0.16.5".into())));
        a.memory_mb = 3072;
        a.last_account = Some(Uuid::from_u128(1));
        save_in(dir.path(), &a).unwrap();
        let src = dir_in(dir.path(), &a.id);
        std::fs::create_dir_all(src.join("mods")).unwrap();
        std::fs::create_dir_all(src.join("config").join("deep")).unwrap();
        std::fs::write(src.join("mods").join("a.jar"), b"jar").unwrap();
        std::fs::write(src.join("config").join("deep").join("c.toml"), b"c").unwrap();
        std::fs::write(src.join("options.txt"), b"fov:1
").unwrap();
        std::fs::create_dir_all(src.join("games").join("x").join("saves")).unwrap();
        let b = clone_in(dir.path(), &a, "Farm 2").unwrap();
        let dst = dir_in(dir.path(), &b.id);
        assert_ne!(a.id, b.id);
        assert_eq!((b.name.as_str(), b.memory_mb, &b.loader, b.last_account), ("Farm 2", 3072, &a.loader, None));
        assert_eq!(std::fs::read(dst.join("mods").join("a.jar")).unwrap(), b"jar");
        assert_eq!(std::fs::read(dst.join("config").join("deep").join("c.toml")).unwrap(), b"c");
        assert_eq!(std::fs::read(dst.join("options.txt")).unwrap(), b"fov:1
");
        assert!(!dst.join("games").exists());
        assert!(src.join("games").join("x").join("saves").is_dir());
        assert_eq!(load_all_in(dir.path()).unwrap().len(), 2);
    }

    #[test]
    fn an_icon_is_copied_in_replaced_cloned_and_removed_and_nothing_else_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let made = Instance::new("Farm", "26.3", Loader::Vanilla);
        save_in(dir.path(), &made).unwrap();
        let home = dir_in(dir.path(), &made.id);
        let png = dir.path().join("Pack Logo.PNG");
        image::RgbaImage::new(2, 2).save_with_format(&png, image::ImageFormat::Png).unwrap();
        std::fs::write(home.join("icon.png"), b"the user's own").unwrap();
        let first = set_icon_in(dir.path(), &made.id, Some(&png)).unwrap();
        let name = first.icon.clone().unwrap();
        assert!(name.starts_with("icon-") && name.ends_with(".png") && home.join(&name).is_file(), "{name}");
        assert_eq!(load_all_in(dir.path()).unwrap()[0].icon, first.icon);
        let copy = clone_in(dir.path(), &first, "Farm 2").unwrap();
        assert!(dir_in(dir.path(), &copy.id).join(&name).is_file());
        std::thread::sleep(Duration::from_millis(5));
        let second = set_icon_in(dir.path(), &made.id, Some(&png)).unwrap();
        assert!(second.icon != first.icon && !home.join(&name).exists());
        let text = dir.path().join("notes.png");
        std::fs::write(&text, b"not a picture").unwrap();
        assert!(set_icon_in(dir.path(), &made.id, Some(&text)).is_err());
        assert_eq!(load_all_in(dir.path()).unwrap().into_iter().find(|i| i.id == made.id).unwrap().icon, second.icon);
        let cleared = set_icon_in(dir.path(), &made.id, None).unwrap();
        assert!(cleared.icon.is_none() && !home.join(second.icon.unwrap()).exists());
        assert_eq!(std::fs::read(home.join("icon.png")).unwrap(), b"the user's own");
        let mut odd = cleared;
        odd.icon = Some("../escape-icon.png".into());
        assert!(odd.icon_path().is_none());
    }

    fn trashed_setup(dir: &Path) -> (Instance, PathBuf) {
        let root = dir.join("instances");
        let made = Instance::new("Farm", "26.3", Loader::Fabric(None));
        save_in(&root, &made).unwrap();
        let home = dir_in(&root, &made.id);
        let world = home.join("games").join("x").join("saves").join("W").join("region");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("r.0.0.mca"), [0u8, 159, 146, 150, 255]).unwrap();
        std::fs::write(home.join("games").join("x").join("options.txt"), b"fov:1").unwrap();
        std::fs::create_dir_all(home.join("mods")).unwrap();
        std::fs::write(home.join("mods").join("a.jar"), b"jar").unwrap();
        (made, root)
    }

    #[test]
    fn trash_and_untrash_round_trip_keeps_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        let entry = trash_in(&root, &made, 1234).unwrap();
        assert_eq!(entry, format!("{}-1234", made.id));
        assert!(!dir_in(&root, &made.id).exists());
        assert!(load_all_in(&root).unwrap().is_empty());
        assert!(root.join(TRASH).join(&entry).join(FILE).is_file());
        let back = untrash_in(&root, &entry).unwrap();
        assert_eq!(back, made);
        assert!(!root.join(TRASH).join(&entry).exists());
        let home = dir_in(&root, &made.id);
        assert_eq!(std::fs::read(home.join("games").join("x").join("saves").join("W").join("region").join("r.0.0.mca")).unwrap(), [0u8, 159, 146, 150, 255]);
        assert_eq!(std::fs::read(home.join("games").join("x").join("options.txt")).unwrap(), b"fov:1");
        assert_eq!(std::fs::read(home.join("mods").join("a.jar")).unwrap(), b"jar");
        assert_eq!(load_all_in(&root).unwrap(), vec![made]);
    }

    #[test]
    fn two_deletes_of_one_id_are_two_entries_and_untrash_takes_the_given_one() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        std::fs::write(dir_in(&root, &made.id).join("marker.txt"), "first").unwrap();
        let first = trash_in(&root, &made, 100).unwrap();
        std::fs::create_dir_all(dir_in(&root, &made.id)).unwrap();
        std::fs::write(dir_in(&root, &made.id).join(FILE), serde_json::to_vec(&made).unwrap()).unwrap();
        std::fs::write(dir_in(&root, &made.id).join("marker.txt"), "second").unwrap();
        let second = trash_in(&root, &made, 200).unwrap();
        assert_ne!(first, second);
        untrash_in(&root, &second).unwrap();
        assert_eq!(std::fs::read(dir_in(&root, &made.id).join("marker.txt")).unwrap(), b"second");
        assert_eq!(std::fs::read(root.join(TRASH).join(&first).join("marker.txt")).unwrap(), b"first");
    }

    #[test]
    fn a_missing_folder_cannot_be_trashed_and_an_entry_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        std::fs::create_dir_all(root.join(TRASH).join(format!("{}-5", made.id))).unwrap();
        assert!(trash_in(&root, &made, 5).is_err());
        assert!(dir_in(&root, &made.id).join(FILE).is_file());
        let ghost = Instance::new("Ghost", "26.3", Loader::Vanilla);
        assert!(trash_in(&root, &ghost, 5).is_err());
    }

    #[test]
    fn untrash_is_refused_when_the_id_exists_again_or_the_entry_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        let entry = trash_in(&root, &made, 7).unwrap();
        save_into(&root, &folders::create(&root, &made.name).unwrap(), &made).unwrap();
        let again = dir_in(&root, &made.id);
        assert!(untrash_in(&root, &entry).is_err());
        assert!(root.join(TRASH).join(&entry).join(FILE).is_file());
        assert_eq!(dir_in(&root, &made.id), again);
        delete_in(&root, &made).unwrap();
        assert!(untrash_in(&root, "nothere-1").is_err());
    }

    #[test]
    fn a_damaged_trash_entry_goes_back_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        let entry = trash_in(&root, &made, 9).unwrap();
        std::fs::write(root.join(TRASH).join(&entry).join(FILE), "{").unwrap();
        assert!(untrash_in(&root, &entry).is_err());
        assert!(!dir_in(&root, &made.id).exists());
        assert!(root.join(TRASH).join(&entry).join("mods").join("a.jar").is_file());
    }

    #[test]
    fn a_damaged_trash_entry_with_a_good_backup_comes_back_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        save_in(&root, &Instance { name: "Renamed".into(), ..made.clone() }).unwrap();
        let entry = trash_in(&root, &made, 9).unwrap();
        std::fs::write(root.join(TRASH).join(&entry).join(FILE), "{").unwrap();
        assert_eq!(untrash_in(&root, &entry).unwrap(), made);
        assert_eq!(std::fs::read(dir_in(&root, &made.id).join(FILE)).unwrap(), b"{");
        assert_eq!(load_all_in(&root).unwrap(), vec![made]);
    }

    #[test]
    fn a_trash_entry_from_a_newer_version_stays_in_the_trash_despite_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        save_in(&root, &Instance { name: "Renamed".into(), ..made.clone() }).unwrap();
        let entry = trash_in(&root, &made, 9).unwrap();
        std::fs::write(root.join(TRASH).join(&entry).join(FILE), br#"{"id":5}"#).unwrap();
        assert!(untrash_in(&root, &entry).unwrap_err().downcast_ref::<Final>().is_some());
        assert!(!dir_in(&root, &made.id).exists());
        assert_eq!(std::fs::read(root.join(TRASH).join(&entry).join(FILE)).unwrap(), br#"{"id":5}"#);
    }

    #[test]
    fn a_damaged_instance_file_comes_back_from_the_previous_save_and_delete_takes_both() {
        let dir = tempfile::tempdir().unwrap();
        let made = Instance::new("A", "26.3", Loader::Vanilla);
        save_in(dir.path(), &made).unwrap();
        save_in(dir.path(), &Instance { memory_mb: made.memory_mb + 512, ..made.clone() }).unwrap();
        let file = dir_in(dir.path(), &made.id).join(FILE);
        std::fs::write(&file, b"{\"id\":").unwrap();
        assert_eq!(load_all_in(dir.path()).unwrap(), vec![made.clone()]);
        assert_eq!(std::fs::read(store::damaged_path(&file)).unwrap(), b"{\"id\":");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(load_all_in(dir.path()).unwrap(), vec![made.clone()]);
        std::fs::write(&file, br#"{"id":5}"#).unwrap();
        assert!(load_all_in(dir.path()).unwrap_err().downcast_ref::<store::Untouched>().is_some());
        assert_eq!(std::fs::read(&file).unwrap(), br#"{"id":5}"#);
        delete_in(dir.path(), &made).unwrap();
        assert!(!dir_in(dir.path(), &made.id).exists());
        assert!(load_all_in(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn purge_removes_one_entry_only() {
        let dir = tempfile::tempdir().unwrap();
        let (a, root) = trashed_setup(dir.path());
        let b = Instance::new("B", "26.3", Loader::Vanilla);
        save_in(&root, &b).unwrap();
        let (ea, eb) = (trash_in(&root, &a, 1).unwrap(), trash_in(&root, &b, 1).unwrap());
        purge_in(&root, &ea).unwrap();
        assert!(!root.join(TRASH).join(&ea).exists() && root.join(TRASH).join(&eb).exists());
        purge_in(&root, &ea).unwrap();
    }

    #[test]
    fn purge_stale_keeps_fresh_entries_and_leaves_other_names_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (a, root) = trashed_setup(dir.path());
        let b = Instance::new("B", "26.3", Loader::Vanilla);
        save_in(&root, &b).unwrap();
        let (old, fresh) = (trash_in(&root, &a, 1_000).unwrap(), trash_in(&root, &b, 700_000).unwrap());
        let others = ["notes", "x-", "-5", "a b-5", "abc-1x", "abc-1-2", "loose.txt"];
        for name in others {
            std::fs::create_dir_all(root.join(TRASH).join(name)).unwrap();
        }
        purge_stale_in(&root, 800_000, Duration::from_secs(600)).unwrap();
        assert!(!root.join(TRASH).join(&old).exists());
        assert!(root.join(TRASH).join(&fresh).join(FILE).is_file());
        for name in others {
            assert!(root.join(TRASH).join(name).exists(), "{name}");
        }
        purge_stale_in(&root, 800_000, Duration::from_secs(60)).unwrap();
        assert!(!root.join(TRASH).join(&fresh).exists());
        assert!(root.join(TRASH).is_dir());
        purge_stale_in(&dir.path().join("none"), 1, Duration::ZERO).unwrap();
    }

    #[test]
    fn a_game_of_one_instance_blocks_the_hold_of_that_instance_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for id in ["a", "b"] {
            std::fs::create_dir_all(root.join(id)).unwrap();
        }
        let running = hold_in(root, "a").unwrap();
        let second = hold_in(root, "a").unwrap();
        assert!(quiet_in(root, "a").is_err());
        drop(running);
        assert!(quiet_in(root, "a").is_err());
        drop(second);
        let quiet = quiet_in(root, "a").unwrap();
        assert!(hold_in(root, "a").is_none());
        let other = hold_in(root, "b");
        assert!(other.is_some() && quiet_in(root, "b").is_err());
        drop(quiet);
        assert!(hold_in(root, "../a").is_none());
    }

    #[test]
    fn the_companion_setting_is_a_top_level_field_that_old_files_lack_and_old_versions_keep() {
        let old = r#"{"id":"a","name":"A","game_version":"26.3"}"#;
        let mut made: Instance = serde_json::from_str(old).unwrap();
        assert!(!made.companion);
        assert!(!serde_json::to_string(&made).unwrap().contains("companion"));
        made.companion = true;
        let text = serde_json::to_string(&made).unwrap();
        assert!(text.contains(r#""companion":true"#));
        assert!(serde_json::from_str::<Instance>(&text).unwrap().companion);
    }

    #[test]
    fn purge_stale_leaves_an_entry_marked_as_kept_and_a_reset_entry_goes_when_old() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("instances");
        let (kept, old) = (root.join(TRASH).join("abc-1.reset"), root.join(TRASH).join("abc-2.reset"));
        for entry in [&kept, &old] {
            std::fs::create_dir_all(entry.join("mods")).unwrap();
        }
        std::fs::write(kept.join(super::super::origin::KEEP), b"").unwrap();
        purge_stale_in(&root, 800_000, Duration::from_secs(600)).unwrap();
        assert!(kept.join("mods").is_dir());
        assert!(!old.exists());
    }

    #[test]
    fn purge_stale_also_removes_entries_stamped_more_than_a_day_ahead() {
        let dir = tempfile::tempdir().unwrap();
        let (a, root) = trashed_setup(dir.path());
        let b = Instance::new("B", "26.3", Loader::Vanilla);
        save_in(&root, &b).unwrap();
        let now = 5 * FUTURE_MILLIS;
        let (soon, far) = (trash_in(&root, &a, now + FUTURE_MILLIS).unwrap(), trash_in(&root, &b, now + FUTURE_MILLIS + 1).unwrap());
        purge_stale_in(&root, now, Duration::from_secs(600)).unwrap();
        assert!(root.join(TRASH).join(&soon).join(FILE).is_file());
        assert!(!root.join(TRASH).join(&far).exists());
    }

    #[test]
    fn untrash_failures_that_no_retry_changes_are_final() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        let entry = trash_in(&root, &made, 7).unwrap();
        let is_final = |e: anyhow::Error| e.chain().any(|c| c.downcast_ref::<Final>().is_some());
        assert!(is_final(untrash_in(&root, "nothere-1").unwrap_err()));
        assert!(is_final(untrash_in(&root, "bad entry").unwrap_err()));
        std::fs::write(root.join(TRASH).join(&entry).join(FILE), "{").unwrap();
        assert!(is_final(untrash_in(&root, &entry).unwrap_err()));
        std::fs::create_dir_all(dir_in(&root, &made.id)).unwrap();
        assert!(is_final(untrash_in(&root, &entry).unwrap_err()));
    }

    #[test]
    fn invalid_entry_names_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("instances");
        std::fs::create_dir_all(root.join(TRASH).join("keep-1")).unwrap();
        for bad in ["", "..", "../evil-1", "a-1/../..", "a-1\\b", "a", "a-", "-1", "a-b", "a/b-1", "a-1 "] {
            assert!(untrash_in(&root, bad).is_err(), "{bad}");
            assert!(purge_in(&root, bad).is_err(), "{bad}");
        }
        assert!(root.join(TRASH).join("keep-1").is_dir());
        let mut i = Instance::new("x", "26.3", Loader::Vanilla);
        i.id = "../evil".into();
        assert!(trash_in(&root, &i, 1).is_err());
    }

    #[test]
    fn the_trash_is_never_loaded_as_an_instance() {
        let dir = tempfile::tempdir().unwrap();
        let (made, root) = trashed_setup(dir.path());
        let other = Instance::new("Other", "26.3", Loader::Vanilla);
        save_in(&root, &other).unwrap();
        trash_in(&root, &made, 3).unwrap();
        assert!(root.join(TRASH).is_dir());
        assert_eq!(load_all_in(&root).unwrap(), vec![other]);
    }
}
