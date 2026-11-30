/// The identity of Manycraft to the operating system: window class, Windows AppUserModelID, macOS bundle identifier and the Linux desktop entry.
pub const APP_ID: &str = "io.github.schrumbo.manycraft";

pub mod account;
pub mod adopt;
pub mod auth;
pub mod awake;
pub mod backup;
#[allow(dead_code)]
pub mod batch;
pub mod bin;
pub mod browser;
pub mod chat_pace;
pub mod chat_text;
pub mod cli;
#[allow(dead_code)]
pub mod companion;
pub mod compat;
#[allow(dead_code)]
pub mod content;
#[cfg(test)]
mod downgrade;
pub mod discord;
#[allow(dead_code)]
pub mod drive;
pub mod drive_link;
#[allow(dead_code)]
pub mod fit;
pub mod fleet;
pub mod headless;
pub mod folders;
pub mod game_icon;
pub mod game_window;
pub mod gpu;
#[allow(dead_code)]
pub mod history;
pub mod i18n;
pub mod instance;
pub mod install;
#[allow(dead_code)]
pub mod ipc;
pub mod keychain;
pub mod javas;
pub mod launch;
pub mod logs;
pub mod manager_window;
#[allow(dead_code)]
pub mod lock;
pub mod measured;
pub mod playtime;
pub mod migrate;
pub mod modicons;
#[allow(dead_code)]
pub mod modmeta;
pub mod modrinth;
pub mod motd;
pub mod mrpack;
pub mod net;
pub mod online;
pub mod options;
pub mod origin;
pub mod packs;
pub mod paths;
pub mod phone;
pub mod ping;
pub mod place;
pub mod launchers;
pub mod prism;
pub mod proxy;
pub mod ratelimit;
pub mod reconnect;
pub mod rollback;
pub mod scale;
pub mod scrub;
pub mod skins;
pub mod smoke;
pub mod snapshot;
pub mod stagger;
#[allow(dead_code)]
pub mod settings;
pub mod share;
pub mod shortcut;
pub mod shots;
#[cfg(any(windows, target_os = "macos"))]
pub mod signin_window;
pub mod skin;
pub mod skin_change;
pub mod still;
pub mod store;
pub mod sync;
#[allow(dead_code)]
pub mod themes;
pub mod trash;
pub mod updater;
pub mod vault;
pub mod versions;
pub mod wardrobe;
pub mod webauth;
pub mod winstate;
pub mod worlds;
