//! App-wide settings in `settings.json`: chat, notifications, how instances reconnect and restart. Missing keys take their defaults.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::headless::render::hud::Parts;
use super::instance::DEFAULT_MEMORY_MB;
use super::options::{Gpu, MEMORY_FLOOR_MB, MEMORY_MIN_FLOOR_MB, WindowSize};
use super::{paths, phone, store};

const FILE: &str = "settings.json";
const MAX_ATTEMPTS: u32 = 100;
const MAX_SECS: u64 = 24 * 3600;
const MEMORY_RANGE: (u32, u32) = (MEMORY_FLOOR_MB, 1 << 20);

/// How a dropped instance comes back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reconnect {
    pub enabled: bool,
    /// Waits in seconds before try 1, 2, …; later tries reuse the last entry.
    pub backoff_secs: Vec<u64>,
    /// Waits for a full server or a kick, which only get worse when hammered.
    pub patient_secs: Vec<u64>,
    /// Random spread of every wait, in percent either side.
    pub jitter_percent: u32,
    pub max_attempts: u32,
}

impl Default for Reconnect {
    fn default() -> Self {
        Self { enabled: true, backoff_secs: vec![10, 30, 90, 300], patient_secs: vec![60, 180, 600, 1800], jitter_percent: 25, max_attempts: 5 }
    }
}

/// Whether a game that exits with an error starts again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrashRestart {
    pub enabled: bool,
    pub backoff_secs: Vec<u64>,
    pub jitter_percent: u32,
    pub max_attempts: u32,
}

impl Default for CrashRestart {
    fn default() -> Self {
        Self { enabled: true, backoff_secs: vec![10, 30, 90, 300], jitter_percent: 25, max_attempts: 3 }
    }
}

/// Which events raise an OS notification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// One per batch when an account is disconnected, banned, crashed or needs to sign in.
    pub attention: bool,
    /// Kept for Manycraft 0.9, which notifies whispers when set; unused here.
    pub whispers: bool,
    /// One per batch when a player who is none of the user's accounts comes near a connection-only account.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub nearby: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self { attention: true, whispers: true, nearby: false }
    }
}

/// What a game starts with when its instance sets nothing of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Game {
    pub memory_mb: u32,
    /// The memory games start with (`-Xms`); Java decides while `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_min_mb: Option<u32>,
    /// Used only where it fits the game version; otherwise the runtime Mojang names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowSize>,
    /// Whether games played alone open in fullscreen.
    pub fullscreen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<Gpu>,
}

impl Default for Game {
    fn default() -> Self {
        Self { memory_mb: DEFAULT_MEMORY_MB, memory_min_mb: None, java: None, window: None, fullscreen: false, gpu: None }
    }
}

/// Whether the window is light, dark, or follows the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_true(value: &bool) -> bool {
    *value
}

/// What the manager window does while a game plays alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhilePlaying {
    /// Minimized, as other launchers do.
    #[default]
    Minimize,
    /// Away in the notification area.
    Tray,
    /// Stays as it is.
    Keep,
}

/// How often the tiles on screen refresh their previews, against what it costs the games.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewRate {
    /// Half as often.
    Saving,
    #[default]
    Normal,
    /// Twice as often.
    Smooth,
}

/// Everything configurable app-wide.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub reconnect: Reconnect,
    pub crash_restart: CrashRestart,
    /// Whether the chat of all instances is collected into the Chat page.
    pub merged_chat: bool,
    /// Whether the Chat page can send a line to one instance or a whole batch.
    pub broadcast: bool,
    pub notifications: Notifications,
    /// Whether attention also goes to the phone, and how.
    pub phone: phone::Phone,
    /// Whether a newer release found by the daily check is downloaded right away and installed when the app quits.
    #[serde(alias = "update_check")]
    pub auto_update: bool,
    /// Whether pre-releases count as updates.
    pub prereleases: bool,
    /// Which parts the screenshots of accounts without a game draw over the world.
    #[serde(skip_serializing_if = "is_default")]
    pub headless_hud: Parts,
    /// Dims the picture of a connection-only account while other players are near it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dim_nearby: bool,
    /// Whether each game shows a small badge with the account's name and colour in its corner.
    pub game_badge: bool,
    /// Whether the computer is kept from sleeping on its own while a game runs.
    pub prevent_sleep: bool,
    /// Whether Discord shows what runs while games play.
    #[serde(skip_serializing_if = "is_true")]
    pub discord_status: bool,
    /// Whether the hint that closing the window keeps Manycraft in the notification area was seen.
    pub tray_explained: bool,
    /// What the manager window does while a game plays alone; it stays as it is while a batch runs.
    #[serde(skip_serializing_if = "is_default")]
    pub while_playing: WhilePlaying,
    /// Whether the manager window comes back when the last game played alone ends.
    #[serde(skip_serializing_if = "is_true")]
    pub reopen_after: bool,
    /// Whether the first game shown in the manager's place showed how to close it and get back.
    pub swap_explained: bool,
    pub appearance: Appearance,
    /// The id of the chosen theme; none or a theme that is gone means the default.
    pub theme: Option<String>,
    pub preview_rate: PreviewRate,
    /// Whether version pickers also offer snapshots, pre-releases and old versions.
    pub all_versions: bool,
    /// The account that plays an instance alone when the instance names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_account: Option<uuid::Uuid>,
    /// The launcher defaults instances inherit.
    pub game: Game,
    /// `de` or `en`; none follows the system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Whether the window wears the desktop's own frame on Linux instead of the app's title bar buttons.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub system_frame: bool,
    /// Fields a newer version wrote that this one does not know, written back unchanged.
    #[serde(flatten)]
    pub kept: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { reconnect: Reconnect::default(), crash_restart: CrashRestart::default(), merged_chat: true, broadcast: true, notifications: Notifications::default(), headless_hud: Parts::default(), dim_nearby: false, phone: phone::Phone::default(), auto_update: true, prereleases: false, game_badge: true, prevent_sleep: true, discord_status: true, tray_explained: false, while_playing: WhilePlaying::Minimize, reopen_after: true, swap_explained: false, appearance: Appearance::System, theme: None, preview_rate: PreviewRate::Normal, all_versions: false, active_account: None, game: Game::default(), language: None, system_frame: false, kept: serde_json::Map::new() }
    }
}

/// The chords the companion mod listens for inside a game, as the mod's defaults have them.
pub const HOTKEYS: [(&str, &str); 4] = [("Nächste Instanz", "ctrl+alt+right"), ("Vorherige Instanz", "ctrl+alt+left"), ("Nächste, die dich braucht", "ctrl+alt+down"), ("Zurück zum Raster", "ctrl+alt+g")];

impl Settings {
    /// The same settings with values a hand-edited file could break put back in range: empty schedules, zero waits, huge counts.
    pub fn sanitized(mut self) -> Self {
        let fix = |secs: &mut Vec<u64>, fallback: &[u64]| {
            if secs.is_empty() {
                *secs = fallback.to_vec();
            }
            for s in secs.iter_mut() {
                *s = (*s).clamp(1, MAX_SECS);
            }
        };
        let (reconnect, crash) = (Reconnect::default(), CrashRestart::default());
        fix(&mut self.reconnect.backoff_secs, &reconnect.backoff_secs);
        fix(&mut self.reconnect.patient_secs, &reconnect.patient_secs);
        fix(&mut self.crash_restart.backoff_secs, &crash.backoff_secs);
        self.reconnect.jitter_percent = self.reconnect.jitter_percent.min(100);
        self.crash_restart.jitter_percent = self.crash_restart.jitter_percent.min(100);
        self.reconnect.max_attempts = self.reconnect.max_attempts.min(MAX_ATTEMPTS);
        self.crash_restart.max_attempts = self.crash_restart.max_attempts.min(MAX_ATTEMPTS);
        self.game.memory_mb = self.game.memory_mb.clamp(MEMORY_RANGE.0, MEMORY_RANGE.1);
        self.game.memory_min_mb = self.game.memory_min_mb.map(|min| min.clamp(MEMORY_MIN_FLOOR_MB, self.game.memory_mb));
        self.game.window = self.game.window.filter(|w| w.width > 0 && w.height > 0);
        if !self.language.as_deref().is_some_and(super::i18n::supported) {
            self.language = None;
        }
        self
    }
}

/// Loads `settings.json` from the data folder; an absent file gives the defaults, a damaged one its backup or the defaults.
pub fn load() -> Result<Settings> {
    load_from(&paths::data_dir())
}

fn load_from(dir: &Path) -> Result<Settings> {
    Ok(store::load::<Settings>(&dir.join(FILE))?.unwrap_or_default().sanitized())
}

fn save_to(dir: &Path, settings: &Settings) -> Result<()> {
    store::replace::<Settings>(&dir.join(FILE), &serde_json::to_vec_pretty(settings)?)
}

static ACTIVE: RwLock<Option<&'static Settings>> = RwLock::new(None);
static WRITING: Mutex<()> = Mutex::new(());
static LOAD_ERROR: Mutex<Option<anyhow::Error>> = Mutex::new(None);

/// Loads the settings once for the whole run. An unreadable file leaves the defaults in force and is returned as the
/// error, to the first caller.
pub fn activate() -> Result<&'static Settings> {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let active = load_once();
    LOAD_ERROR.lock().unwrap_or_else(|e| e.into_inner()).take().map_or(Ok(active), Err)
}

/// The settings in force, loaded first when nothing loaded them yet; an unreadable file waits for `activate` to report it.
pub fn loaded() -> &'static Settings {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    load_once()
}

fn load_once() -> &'static Settings {
    if let Some(settings) = *ACTIVE.read().unwrap_or_else(|e| e.into_inner()) {
        return settings;
    }
    let read = if cfg!(test) { Ok(Settings::default()) } else { load() };
    let settings = read.unwrap_or_else(|e| {
        *LOAD_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
        Settings::default()
    });
    install(settings)
}

/// The settings in force: the loaded ones, or the defaults before `activate`.
pub fn active() -> &'static Settings {
    static DEFAULT: OnceLock<Settings> = OnceLock::new();
    let current = *ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    current.unwrap_or_else(|| DEFAULT.get_or_init(Settings::default))
}

fn install(settings: Settings) -> &'static Settings {
    let leaked: &'static Settings = Box::leak(Box::new(settings.sanitized()));
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(leaked);
    leaked
}

/// Changes the settings in force with `edit`, one writer at a time on every thread, and returns them before and after.
/// Settings not loaded yet are loaded first, so a change never lands on the defaults over the saved file.
/// Settings change a handful of times in a run, so each old value is simply kept.
pub fn update(edit: impl FnOnce(&mut Settings)) -> (&'static Settings, &'static Settings) {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let before = load_once();
    let mut next = before.clone();
    edit(&mut next);
    if next == *before {
        return (before, before);
    }
    (before, install(next))
}

/// Saves the settings in force, atomically. Called after every `update`, it always writes the newest value, however saves are ordered.
pub fn persist() -> Result<()> {
    static SAVING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    save_to(&paths::data_dir(), active())
}

/// The keys of a chord like `ctrl+alt+right` as they are printed on this system's keyboard.
pub fn chord_keys(chord: &str) -> Vec<String> {
    let mac = cfg!(target_os = "macos");
    chord
        .split('+')
        .map(|key| match key {
            "ctrl" if mac => "⌃".to_owned(),
            "ctrl" => super::i18n::tr("Strg"),
            "alt" if mac => "⌥".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" if mac => "⇧".to_owned(),
            "shift" => super::i18n::tr("Umschalt"),
            "cmd" | "meta" | "super" => if mac { "⌘".to_owned() } else { "Win".to_owned() },
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            other => other.to_uppercase(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), Settings::default());
    }

    #[test]
    fn old_files_draw_every_part_of_a_headless_shot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"reconnect":{"max_attempts":2}}"#).unwrap();
        assert_eq!(load_from(dir.path()).unwrap().headless_hud, Parts::default());
        std::fs::write(dir.path().join(FILE), r#"{"headless_hud":{"chat":false}}"#).unwrap();
        let hud = load_from(dir.path()).unwrap().headless_hud;
        assert!(!hud.chat && hud.hotbar && hud.hand && hud.vignette && hud.titles);
    }

    #[test]
    fn partial_files_keep_defaults_for_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"reconnect":{"max_attempts":2}}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert_eq!(s.reconnect.max_attempts, 2);
        assert_eq!(s.reconnect.backoff_secs, Reconnect::default().backoff_secs);
        assert_eq!(s.crash_restart, CrashRestart::default());
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.reconnect.enabled = false;
        s.crash_restart.max_attempts = 1;
        save_to(dir.path(), &s).unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), s);
    }

    #[test]
    fn a_damaged_file_without_backup_gives_the_defaults_and_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, br#"{"reconnect": oops"#).unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), Settings::default());
        assert_eq!(std::fs::read(store::damaged_path(&path)).unwrap(), br#"{"reconnect": oops"#);
    }

    #[test]
    fn new_keys_default_on_and_old_files_keep_working() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"reconnect":{"enabled":false}}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert!(!s.reconnect.enabled);
        assert!(s.merged_chat && s.broadcast && s.notifications.attention && s.auto_update && !s.prereleases && s.prevent_sleep);
        std::fs::write(dir.path().join(FILE), r#"{"merged_chat":false,"notifications":{"whispers":true},"phone":{"whispers":true}}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert!(!s.merged_chat && s.notifications.attention && !s.phone.enabled);
        std::fs::write(dir.path().join(FILE), r#"{"update_check":false}"#).unwrap();
        assert!(!load_from(dir.path()).unwrap().auto_update);
        std::fs::write(dir.path().join(FILE), r#"{"appearance":"dark","theme":"tinte","preview_rate":"smooth"}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert_eq!((s.appearance, s.theme.as_deref(), s.preview_rate), (Appearance::Dark, Some("tinte"), PreviewRate::Smooth));
        assert_eq!(load_from(tempfile::tempdir().unwrap().path()).unwrap().appearance, Appearance::System);
    }

    #[test]
    fn concurrent_updates_lose_no_change() {
        let kept = active().theme.clone();
        let (threads, each) = (8, 200);
        std::thread::scope(|scope| {
            for t in 0..threads {
                scope.spawn(move || {
                    let mark = char::from(b'a' + t);
                    for _ in 0..each {
                        update(|s| s.theme.get_or_insert_with(String::new).push(mark));
                    }
                });
            }
        });
        let theme = active().theme.clone().unwrap_or_default();
        for t in 0..threads {
            assert_eq!(theme.chars().filter(|c| *c == char::from(b'a' + t)).count(), each);
        }
        update(|s| s.theme = kept);
    }

    #[test]
    fn all_versions_is_off_by_default_and_remembered() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!Settings::default().all_versions);
        std::fs::write(dir.path().join(FILE), r#"{"merged_chat":false}"#).unwrap();
        assert!(!load_from(dir.path()).unwrap().all_versions);
        let mut s = Settings::default();
        s.all_versions = true;
        save_to(dir.path(), &s).unwrap();
        assert!(load_from(dir.path()).unwrap().all_versions);
    }

    #[test]
    fn a_file_of_another_shape_is_an_error_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), br#"{"reconnect":5}"#).unwrap();
        assert!(load_from(dir.path()).unwrap_err().downcast_ref::<store::Untouched>().is_some());
        assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), br#"{"reconnect":5}"#);
        save_to(dir.path(), &Settings::default()).unwrap();
        assert_eq!(std::fs::read(store::damaged_path(&dir.path().join(FILE))).unwrap(), br#"{"reconnect":5}"#);
    }

    #[test]
    fn a_damaged_file_comes_back_from_the_previous_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = Settings::default();
        first.merged_chat = false;
        save_to(dir.path(), &first).unwrap();
        save_to(dir.path(), &Settings::default()).unwrap();
        std::fs::write(dir.path().join(FILE), b"{ hand edited").unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), first);
        assert_eq!(load_from(dir.path()).unwrap(), first);
    }

    #[test]
    fn a_healthy_file_leaves_no_backup() {
        let dir = tempfile::tempdir().unwrap();
        save_to(dir.path(), &Settings::default()).unwrap();
        load_from(dir.path()).unwrap();
        assert!(!store::backup_path(&dir.path().join(FILE)).exists());
    }

    #[test]
    fn game_defaults_and_language_survive_a_save_and_old_files_get_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"merged_chat":false}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert_eq!((s.game.clone(), s.language.clone()), (Game::default(), None));
        let mut s = Settings::default();
        s.game = Game { memory_mb: 6144, memory_min_mb: Some(1024), java: Some(PathBuf::from("java")), window: Some(WindowSize { width: 1280, height: 720 }), fullscreen: true, gpu: Some(Gpu::HighPerformance) };
        s.language = Some("en".into());
        save_to(dir.path(), &s).unwrap();
        assert_eq!(load_from(dir.path()).unwrap(), s);
        std::fs::write(dir.path().join(FILE), r#"{"game":{"memory_mb":0,"window":{"width":0,"height":5}},"language":"fr"}"#).unwrap();
        let s = load_from(dir.path()).unwrap();
        assert_eq!((s.game.memory_mb, s.game.window, s.language), (MEMORY_RANGE.0, None, None));
    }

    #[test]
    fn the_starting_memory_is_kept_between_its_floor_and_the_most() {
        let fixed = |json: &str| serde_json::from_str::<Settings>(json).unwrap().sanitized().game;
        assert_eq!(fixed(r#"{"game":{"memory_mb":4096,"memory_min_mb":64}}"#).memory_min_mb, Some(MEMORY_MIN_FLOOR_MB));
        assert_eq!(fixed(r#"{"game":{"memory_mb":2048,"memory_min_mb":9000}}"#).memory_min_mb, Some(2048));
        assert_eq!(fixed(r#"{"game":{"memory_mb":2048}}"#).memory_min_mb, None);
    }

    #[test]
    fn broken_values_are_put_back_in_range() {
        let mut s = Settings::default();
        s.reconnect.backoff_secs = Vec::new();
        s.reconnect.patient_secs = vec![0, u64::MAX];
        s.reconnect.jitter_percent = 900;
        s.crash_restart.max_attempts = u32::MAX;
        let s = s.sanitized();
        assert_eq!(s.reconnect.backoff_secs, Reconnect::default().backoff_secs);
        assert_eq!(s.reconnect.patient_secs, vec![1, MAX_SECS]);
        assert_eq!(s.reconnect.jitter_percent, 100);
        assert_eq!(s.crash_restart.max_attempts, MAX_ATTEMPTS);
    }

    #[test]
    fn chords_print_as_keys() {
        let keys = chord_keys("ctrl+alt+right");
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[2], "→");
        assert_eq!(chord_keys("ctrl+alt+g").last().map(String::as_str), Some("G"));
    }

    #[test]
    fn every_hotkey_has_a_label_and_a_chord() {
        for (label, chord) in HOTKEYS {
            assert!(!label.is_empty() && chord.contains('+'));
        }
    }
}
