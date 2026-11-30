/// Runs a developer subcommand when the first argument names one, returning the exit code.
pub fn run(args: &[String]) -> Option<i32> {
    let (cmd, rest) = args.split_first()?;
    #[cfg(any(windows, target_os = "macos"))]
    if cmd == super::webauth::SUBCOMMAND {
        return Some(super::signin_window::cli(rest));
    }
    let run = COMMANDS.iter().find(|(name, ..)| name == cmd)?.2;
    attach_console();
    if !matches!(cmd.as_str(), "apply-update" | "folders" | "help" | "--help" | "-h") {
        for problem in super::migrate::run().problems {
            eprintln!("{problem}");
        }
        super::settings::loaded();
    }
    Some(run(rest))
}

/// Prints the usage of the subcommand `args` ask help for, returning the exit code; nothing is read or written.
pub fn answer_help(args: &[String]) -> Option<i32> {
    let (cmd, rest) = args.split_first()?;
    let (_, usage, _) = COMMANDS.iter().find(|(name, ..)| name == cmd)?;
    let asked = matches!(cmd.as_str(), "help" | "--help" | "-h") || rest.first().is_some_and(|a| a == "help") || rest.iter().any(|a| matches!(a.as_str(), "--help" | "-h"));
    if !asked {
        return None;
    }
    attach_console();
    println!("{usage}");
    Some(0)
}

type Command = (&'static str, &'static str, fn(&[String]) -> i32);

const HELP: &str = "manycraft [--play <instance> [--account <id>]] [file.mrpack]

commands: login, launch, batch, instance, mods, prism, launchers, mrpack, clean, smoke, headless, folders, help";

const COMMANDS: [Command; 16] = [
    ("login", super::auth::USAGE, super::auth::cli),
    ("launch", super::launch::USAGE, super::launch::cli),
    ("batch", super::fleet::USAGE, super::fleet::cli),
    ("instance", super::fleet::INSTANCE_USAGE, super::fleet::instance_cli),
    ("mods", super::modrinth::USAGE, super::modrinth::cli),
    ("prism", super::prism::USAGE, super::prism::cli),
    ("launchers", super::launchers::USAGE, super::launchers::cli),
    ("mrpack", super::mrpack::USAGE, super::mrpack::cli),
    ("clean", super::install::clean::USAGE, super::install::clean::cli),
    ("smoke", super::smoke::USAGE, super::smoke::cli),
    ("headless", super::headless::USAGE, super::headless::cli),
    ("folders", super::folders::USAGE, super::folders::cli),
    ("apply-update", super::updater::install::USAGE, super::updater::install::cli),
    ("help", HELP, help),
    ("--help", HELP, help),
    ("-h", HELP, help),
];

/// Whether `first` names a subcommand that runs without a window.
pub fn is_command(first: &str) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    if first == super::webauth::SUBCOMMAND {
        return true;
    }
    COMMANDS.iter().any(|(name, ..)| *name == first)
}

/// What a start without a subcommand asks the manager for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Play(super::shortcut::Play),
    /// Import these modpacks, as absolute paths to existing files.
    Import(Vec<std::path::PathBuf>),
}

/// What the command line asks for: a play, else the modpack files a file manager opens Manycraft with.
pub fn start(args: &[std::ffi::OsString]) -> Option<Start> {
    let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    if let Some(play) = super::shortcut::Play::parse(&text) {
        return Some(Start::Play(play));
    }
    if args.first().and_then(|a| a.to_str()).is_some_and(|a| a.starts_with('-') || is_command(a)) {
        return None;
    }
    let paths: Option<Vec<std::path::PathBuf>> = args.iter().map(|a| Some(std::path::Path::new(a)).filter(|p| p.is_file() && super::mrpack::importable(p)).and_then(|p| std::path::absolute(p).ok())).collect();
    paths.filter(|p| !p.is_empty()).map(Start::Import)
}

fn help(_: &[String]) -> i32 {
    println!("{HELP}");
    0
}

/// Lets output reach the console this process was started from.
#[cfg(windows)]
pub fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Lets output reach the console this process was started from.
#[cfg(not(windows))]
pub fn attach_console() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(parts: &[&str]) -> Vec<std::ffi::OsString> {
        parts.iter().map(std::ffi::OsString::from).collect()
    }

    #[test]
    fn one_modpack_file_is_an_import_with_an_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("Farm.mrpack");
        std::fs::write(&pack, b"x").unwrap();
        let Some(Start::Import(paths)) = start(&line(&[pack.to_str().unwrap()])) else { panic!("no import") };
        assert_eq!(paths.len(), 1);
        assert!(paths[0].is_absolute() && paths[0].is_file());
        assert_eq!(paths[0].file_name(), pack.file_name());
    }

    #[test]
    fn several_files_are_one_import_and_one_bad_one_spoils_it() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("A.mrpack"), dir.path().join("B.zip"), dir.path().join("c.png"));
        for p in [&a, &b, &c] {
            std::fs::write(p, b"x").unwrap();
        }
        let both = line(&[a.to_str().unwrap(), b.to_str().unwrap()]);
        assert!(matches!(start(&both), Some(Start::Import(paths)) if paths.len() == 2));
        assert_eq!(start(&line(&[a.to_str().unwrap(), c.to_str().unwrap()])), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_name_is_no_text_is_still_found() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let mut name = b"odd-\xff".to_vec();
        name.extend_from_slice(b".mrpack");
        let pack = dir.path().join(std::ffi::OsString::from_vec(name));
        std::fs::write(&pack, b"x").unwrap();
        assert!(matches!(start(&[pack.into_os_string()]), Some(Start::Import(paths)) if paths.len() == 1));
    }

    #[test]
    fn a_play_wins_over_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("Farm.mrpack");
        std::fs::write(&pack, b"x").unwrap();
        let file = pack.to_str().unwrap();
        let play = Some(Start::Play(super::super::shortcut::Play { instance: "abc".into(), account: None }));
        assert_eq!(start(&line(&["--play", "abc", file])), play);
        assert_eq!(start(&line(&[file, "--play", "abc"])), play);
    }

    #[test]
    fn a_subcommand_a_flag_a_missing_path_or_another_file_is_no_import() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("shot.png");
        let folder = dir.path().join("Folder.mrpack");
        std::fs::write(&other, b"x").unwrap();
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(start(&[]), None);
        assert_eq!(start(&line(&["login"])), None);
        assert_eq!(start(&line(&["--help"])), None);
        assert_eq!(start(&line(&[dir.path().join("gone.mrpack").to_str().unwrap()])), None);
        assert_eq!(start(&line(&[other.to_str().unwrap()])), None);
        assert_eq!(start(&line(&[folder.to_str().unwrap()])), None, "a folder is no file");
        let pack = dir.path().join("Farm.mrpack");
        std::fs::write(&pack, b"x").unwrap();
        assert_eq!(start(&line(&[pack.to_str().unwrap(), "extra"])), None, "a name that is no file spoils it");
    }
}
