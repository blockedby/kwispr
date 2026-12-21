//! Live dictation for KDE Wayland: hold a key, watch the text grow, release, paste.

mod app;
mod audio;
mod clipboard;
mod config;
mod control;
mod hotkey;
mod keys;
mod keystate;
mod overlay;
mod paste;
mod recognizer;
mod state;
mod tray;
mod wav;

use std::{io::Write as _, path::PathBuf, time::SystemTime};

use config::Config;

const USAGE: &str = "usage:
  kwispr-live [--config FILE]                 run the app (tray icon and hotkey)
  kwispr-live [--config FILE] --print-config  show the effective configuration
  kwispr-live [--config FILE] [--full-speed] --wav FILE...
                                              recognize files instead of the microphone
  kwispr-live ctl start|stop|toggle|cancel|quit";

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
            "--print-config" => print = true,
            "--full-speed" => full_speed = true,
            "--wav" => files = Some(rest.by_ref().collect::<Vec<_>>()),
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}\n{USAGE}")),
        }
    }
    drop(rest);
    let path = path.unwrap_or_else(Config::default_path);
    let config = Config::load(&path)?;
    if print {
        print!("{}", config.print());
        return Ok(());
    }
    // SAFETY: no other thread exists yet.
    unsafe {
        std::env::set_var("ORT_DYLIB_PATH", &config.ort_library);
        if !config.gpu_id.is_empty() {
            std::env::set_var("GPUI_DEVICE_ID", &config.gpu_id);
        }
    }
    logger();
    match files {
        Some(files) if !files.is_empty() => wav::run(&config, &files, full_speed),
        Some(_) => Err(USAGE.into()),
        None => {
            let key = config.hotkey.parse()?;
            app::run(config, path, key)
        }
    }
}

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
