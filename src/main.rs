#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod app;
mod core;
mod runner;
mod view;

fn main() {
    core::drive::check();
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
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
    match core::adopt::claim() {
        Ok(core::adopt::Claim::Manager) => {}
        Ok(core::adopt::Claim::Taken) => {
            let handed = match core::shortcut::Play::parse(&args) {
                Some(play) => core::adopt::play_first(&play),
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
    view::run(core::shortcut::Play::parse(&args));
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
