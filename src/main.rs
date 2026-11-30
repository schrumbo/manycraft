#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod app;
mod core;
mod runner;
mod view;

fn main() {
    core::drive::check();
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if let Some(code) = core::cli::answer_help(&args) {
        std::process::exit(code);
    }
    if args.first().is_none_or(|a| a != "apply-update")
        && let Err(e) = core::backup::before_first_start(env!("CARGO_PKG_VERSION"))
    {
        if !core::updater::install::boot(env!("CARGO_PKG_VERSION")) {
            refuse_start(&e, !args.first().is_some_and(|a| core::cli::is_command(a)));
        }
        std::process::exit(1);
    }
    if let Some(code) = core::cli::run(&args) {
        std::process::exit(code);
    }
    log_panics();
    if core::updater::install::boot(env!("CARGO_PKG_VERSION")) {
        return;
    }
    let start = core::cli::start(&std::env::args_os().skip(1).collect::<Vec<_>>());
    match core::adopt::claim() {
        Ok(core::adopt::Claim::Manager) => {}
        Ok(core::adopt::Claim::Taken) => {
            let handed = match &start {
                Some(core::cli::Start::Play(play)) => core::adopt::play_first(play),
                Some(core::cli::Start::Import(paths)) if paths.iter().any(|p| p.to_str().is_none()) => {
                    refuse_import(paths);
                    core::adopt::reopen_first()
                }
                Some(core::cli::Start::Import(paths)) => core::adopt::import_first(paths),
                None => core::adopt::reopen_first(),
            };
            if !handed {
                eprintln!("another Manycraft runs on this data folder and does not answer");
            }
            return;
        }
        Err(e) => eprintln!("manager lock: {e:#}"),
    }
    let lang = std::env::var("MANYCRAFT_LANG").ok().filter(|l| !l.is_empty()).or_else(|| core::settings::loaded().language.clone());
    core::i18n::init(lang.as_deref().unwrap_or_default());
    view::run(start);
}

fn refuse_start(error: &anyhow::Error, window: bool) {
    core::cli::attach_console();
    eprintln!("backup before the first start: {error:#}");
    if window {
        core::i18n::init(&std::env::var("MANYCRAFT_LANG").unwrap_or_default());
        let text = core::i18n::trf("Vor dem ersten Start dieser Version sichert Manycraft deine Accounts, Instanzen, Batches und Einstellungen. Das hat nicht geklappt, deshalb wurde nichts verändert. Prüfe, ob genug Speicherplatz frei ist, und starte Manycraft dann erneut.\n\nDetails: %@", &[&format!("{error:#}")]);
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(core::i18n::tr("Manycraft kann nicht starten")).set_description(text).set_buttons(rfd::MessageButtons::Ok).show();
    }
}

fn refuse_import(paths: &[std::path::PathBuf]) {
    core::i18n::init(&std::env::var("MANYCRAFT_LANG").unwrap_or_default());
    let name = paths.iter().find(|p| p.to_str().is_none()).map(|p| p.display().to_string()).unwrap_or_default();
    let text = core::i18n::trf("Der Pfad „%@“ lässt sich nicht an das laufende Manycraft übergeben, weil er Zeichen enthält, die kein Text sind. Ziehe die Datei stattdessen auf das Fenster.", &[&name]);
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title(core::i18n::tr("Datei nicht geöffnet")).set_description(text).set_buttons(rfd::MessageButtons::Ok).show();
}

fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = core::paths::data_dir().join("logs");
        let text = format!("{info}
{}
", std::backtrace::Backtrace::force_capture());
        if std::fs::create_dir_all(&dir).is_ok() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("manycraft-panic.log")) {
                let _ = f.write_all(text.as_bytes());
            }
        }
        previous(info);
    }));
}
