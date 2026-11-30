use std::process::{Command, Output};

fn run(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_manycraft")).args(args).env("MANYCRAFT_HOME", home).output().unwrap()
}

fn entries(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    found.sort();
    found
}

fn commands(home: &std::path::Path) -> Vec<String> {
    let out = String::from_utf8(run(home, &["help"]).stdout).unwrap();
    let list = out.lines().find_map(|l| l.strip_prefix("commands: ")).unwrap();
    list.split(", ").map(str::to_owned).chain(["apply-update".to_owned()]).collect()
}

fn subcommands(home: &std::path::Path, command: &str) -> Vec<String> {
    let out = String::from_utf8(run(home, &[command, "--help"]).stdout).unwrap();
    let prefix = format!("manycraft {command} ");
    let mut subs: Vec<String> = out.lines().filter_map(|l| l.split_once(&prefix)).filter_map(|(_, rest)| rest.split_whitespace().next()).map(str::to_owned).collect();
    subs.dedup();
    subs
}

#[test]
fn help_anywhere_prints_usage_and_touches_nothing() {
    let home = tempfile::tempdir().unwrap();
    let mut lines: Vec<Vec<String>> = Vec::new();
    for command in commands(home.path()) {
        lines.push(vec![command.clone(), "--help".into()]);
        lines.push(vec![command.clone(), "-h".into()]);
        for sub in subcommands(home.path(), &command) {
            for tail in [&["--help"][..], &["name", "-h"], &["--x", "--help", "name"]] {
                lines.push([command.as_str(), sub.as_str()].into_iter().chain(tail.iter().copied()).map(str::to_owned).collect());
            }
        }
    }
    assert!(lines.len() > 40, "only {} lines tried", lines.len());
    std::thread::scope(|scope| {
        for line in &lines {
            let home = home.path();
            scope.spawn(move || {
                let args: Vec<&str> = line.iter().map(String::as_str).collect();
                let out = run(home, &args);
                assert_eq!(out.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
                assert!(!out.stdout.is_empty(), "{args:?} prints no usage");
            });
        }
    });
    assert!(entries(home.path()).is_empty(), "the data folder was touched: {:?}", entries(home.path()));
}

#[test]
fn a_name_that_looks_like_an_option_is_refused() {
    let home = tempfile::tempdir().unwrap();
    for args in [["batch", "create", "--x"], ["instance", "create", "--x"], ["batch", "create", "-x"], ["instance", "create", "--help-me"]] {
        let out = run(home.path(), &args);
        assert_ne!(out.status.code(), Some(0), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("cannot start with -"), "{args:?}");
        for folder in ["batches", "instances"] {
            let dir = home.path().join(folder);
            assert!(!dir.exists() || entries(&dir).is_empty(), "{args:?} made something in {folder}");
        }
    }
}
