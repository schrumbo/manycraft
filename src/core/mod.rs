/// The identity of Manycraft to the operating system: window class, Windows AppUserModelID, macOS bundle identifier and the Linux desktop entry.
#[cfg_attr(all(target_os = "linux", not(test)), expect(dead_code))]
pub const APP_ID: &str = "io.github.schrumbo.manycraft";

pub mod account;
pub mod adopt;
pub mod auth;
pub mod awake;
pub mod backup;
pub mod batch;
pub mod bin;
pub mod browser;
pub mod chat_pace;
pub mod chat_text;
pub mod cli;
pub mod companion;
pub mod compat;
pub mod content;
#[cfg(test)]
mod downgrade;
pub mod discord;
pub mod drive;
pub mod drive_link;
pub mod fit;
pub mod fleet;
pub mod headless;
pub mod folders;
pub mod game_icon;
pub mod game_window;
pub mod gpu;
pub mod history;
pub mod i18n;
pub mod instance;
pub mod install;
pub mod ipc;
pub mod keychain;
pub mod javas;
pub mod launch;
pub mod logs;
pub mod manager_window;
pub mod lock;
pub mod measured;
pub mod playtime;
pub mod migrate;
pub mod modicons;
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
pub mod themes;
pub mod trash;
pub mod updater;
pub mod vault;
pub mod versions;
pub mod wardrobe;
pub mod webauth;
pub mod winstate;
pub mod worlds;

#[cfg(test)]
mod tests {
    #[test]
    fn the_app_identity_matches_the_packaging() {
        let id = super::APP_ID;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging");
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        assert!(read("macos/Info.plist").contains(&format!("<string>{id}</string>")));
        assert!(read("linux/manycraft.desktop").contains(&format!("StartupWMClass={id}")));
        let installer = read("windows/installer.nsi");
        assert!(installer.contains(&format!("!define APP_ID \"{id}\"")));
        let key = "HKCU \"Software\\Classes\\AppUserModelId\\${APP_ID}\"";
        assert!(installer.contains(&format!("WriteRegStr {key} \"DisplayName\"")));
        assert!(installer.contains(&format!("DeleteRegKey {key}")));
    }
}
