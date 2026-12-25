//! Live dictation for KDE Wayland: hold a key, watch the text grow, release, paste.

mod app;
mod audio;
mod autostart;
// The settings page that will call it is being built apart; drop the allow with it.
mod clients;
mod clipboard;
mod compute;
mod config;
mod control;
mod cuda;
mod devices;
mod files;
mod history;
mod hotkey;
mod http;
mod instance;
mod keys;
mod keystate;
mod lan;
mod mcp;
mod models;
mod options;
mod overlay;
mod paste;
mod quiet;
mod recognizer;
mod refine;
mod remote;
mod sample;
mod service;
mod settings;
mod state;
mod theme;
mod tray;
mod update;
mod wav;
mod words;

/// The version of the whole repository, which `build.rs` reads from its `VERSION` file.
pub const VERSION: &str = env!("KWISPR_VERSION");

use std::{io::Write as _, path::PathBuf, time::SystemTime};

use config::Config;

const USAGE: &str = "usage:
  kwispr-live [--config FILE]                 run the app (tray icon and hotkey);
                                              opens the settings if it already runs
  kwispr-live [--config FILE] --transcribe FILE... | --settings      run it and show the settings window
  kwispr-live [--config FILE] --background    run it; do nothing if it already runs
  kwispr-live [--config FILE] --print-config  show the effective configuration
  kwispr-live [--config FILE] [--full-speed] [--model ID] --wav FILE...
                                              recognize files instead of the microphone
  kwispr-live [--config FILE] mcp             serve AI agents over stdin and stdout (MCP)
  kwispr-live ctl start|stop|toggle|cancel|settings|quit";

fn logger() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,kwispr_live=info"),
    )
    .format(|out, record| {
        // Unix time, so that the log lines up with injected keys.
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        writeln!(
            out,
            "{:.3} {} {}",
            now.as_secs_f64(),
            record.level(),
            record.args()
        )
    })
    .init();
}

fn run(mut args: Vec<String>) -> Result<(), String> {
    if args.first().is_some_and(|a| a == "ctl") {
        return match args.get(1) {
            Some(command) if args.len() == 2 && control::COMMANDS.contains(&command.as_str()) => {
                control::send(command)
            }
            _ => Err(USAGE.into()),
        };
    }
    let (mut path, mut print, mut full_speed, mut files) = (None, false, false, None);
    let mut model = None;
    let mut launch = app::Launch::Plain;
    let mut rest = args.drain(..);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--config" => {
                let value = rest.next().ok_or(USAGE)?;
                if !PathBuf::from(&value).is_file() {
                    return Err(format!("no config file {value}"));
                }
                path = Some(PathBuf::from(value));
            }
            // Before the config is loaded and anything may print: stdout is the protocol.
            "mcp" => {
                if rest.next().is_some() {
                    return Err(USAGE.into());
                }
                return mcp::run();
            }
            "--print-config" => print = true,
            "--settings" => launch = app::Launch::Settings,
            // Queued in the running copy, or in this one once it is up.
            "--transcribe" => {
                let paths = rest.by_ref().map(std::path::absolute);
                let paths = paths
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                if paths.is_empty() {
                    return Err(USAGE.into());
                }
                launch = app::Launch::Transcribe(paths);
            }
            "--background" => launch = app::Launch::Background,
            "--full-speed" => full_speed = true,
            "--model" => model = Some(rest.next().ok_or(USAGE)?),
            "--wav" => files = Some(rest.by_ref().collect::<Vec<_>>()),
            "--version" => {
                println!("kwispr-live {VERSION}");
                return Ok(());
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}\n{USAGE}")),
        }
    }
    drop(rest);
    // Absolute, since the autostart entry may carry it.
    let path = match path {
        Some(path) => std::path::absolute(path).map_err(|e| e.to_string())?,
        None => Config::default_path(),
    };
    let loaded = Config::load(&path);
    if print {
        let config = loaded?;
        print!("{}", config.print());
        return Ok(());
    }
    // The app itself starts on a broken file and says so in its window.
    let (config, file_error) = match loaded {
        Ok(config) => (config, None),
        Err(error) if files.is_none() => (Config::default(), Some(error)),
        Err(error) => return Err(error),
    };
    // SAFETY: no other thread exists yet.
    unsafe {
        std::env::set_var("ORT_DYLIB_PATH", &config.ort_library);
        if !config.gpu_id.is_empty() {
            std::env::set_var("GPUI_DEVICE_ID", &config.gpu_id);
        }
    }
    logger();
    match files {
        Some(files) if !files.is_empty() => {
            let model = model.unwrap_or_else(|| config.model.clone());
            wav::run(&config, &model, &files, full_speed)
        }
        Some(_) => Err(USAGE.into()),
        None => app::run(config, path, launch, file_error),
    }
}

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
