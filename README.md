<h1 align="center">Manycraft</h1>

<p align="center">A Minecraft launcher built for many accounts at once.</p>

Manycraft is a full Minecraft Java launcher with one extra skill: it runs many accounts side by side behind one calm window. Play one account in a real game window while the others idle as live tiles, or let accounts stay on a server without a game at all. Accounts that need you (signed out, banned, crashed, dropped from the server) are highlighted and counted, never shouted.

Built with Rust and [Freya](https://freyaui.dev). Runs on Windows, macOS and Linux.

## Launcher

- **Instances:** Vanilla, Fabric, Quilt, Forge and NeoForge, with readable folders you can open from the app
- **Discover:** mods, resource packs, shaders and modpacks from Modrinth, with update checks; add a mod from a file
- **Worlds, screenshots, logs:** backups and restore for worlds, a screenshot gallery, logs with live tail and crash reasons
- **Accounts:** Microsoft and offline accounts; tokens stay in the OS keychain
- **Import:** instances and accounts from Prism Launcher and Modrinth packs

## Many accounts

- **Batches:** a group of accounts on one instance and one server; start, stop and reconnect them together
- **Grid:** a live tile per account; click one and the real game window takes its place at full speed
- **Without a game:** a batch can keep accounts on a server through a lightweight connection, with pictures of what each account sees, its menus and its chat, at a fraction of the memory
- **Chat:** one merged feed, or the selected account alone; lines and commands go to the accounts you choose
- **Light on resources:** hidden games drop to a background profile you pick per batch; shared game files exist once on disk
- **Attention:** a tile shows what needs you, one quiet notification per incident, optionally on your phone
- **Proxies:** one per account, for login and game connection

## Install

Download the latest build from [GitHub Releases](https://github.com/schrumbo/manycraft/releases/latest).

| OS | File |
|---|---|
| Windows | `Manycraft-Setup-<version>-windows-x64.exe` |
| macOS | `Manycraft-<version>-macos-universal.dmg` |
| Linux | `.deb` or `Manycraft-<version>-linux-x86_64.AppImage` (`chmod +x`, then run) |

Java is downloaded automatically. Add an account, create an instance or a batch, press Play.

Updates download in the background, are signature-checked and install on the next start.

## Fair use

Manycraft manages your own game clients; it is not a bot. It never moves, types or chats on its own: it sends only what you write and your fixed join commands. Server rules are yours to check before running several accounts. See the [Code of Conduct](CODE_OF_CONDUCT.md).

## Repository

| Path | What |
|---|---|
| `src/core/` | Accounts, install, launch, batches, the connection-only client and its renderer |
| `src/app/` | State and the reducer that turns events into effects |
| `src/view/` | The Freya interface |
| `agent/` | The companion agent every game runs: previews, background profile, status, proxy |
| `patches/` | Patched Freya crates |

## Build from source

Requires a current stable [Rust](https://rustup.rs) toolchain and Java 25: the companion agent is built with Gradle and embedded during `cargo build`.

```sh
git clone https://github.com/schrumbo/manycraft.git
cd manycraft
cargo run
```

To skip the Gradle step, point `MANYCRAFT_AGENT_JAR` at a prebuilt agent jar.

On Debian or Ubuntu, install the system libraries first:

```sh
sudo apt-get install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libgl1-mesa-dev \
  libegl1-mesa-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libdbus-1-dev libasound2-dev pkg-config
```

Run the tests with `cargo test`.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Copyright (c) 2026 Schrumbo. Licensed under the [GNU Affero General Public License v3.0](LICENSE).

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
