//! Spike: can GPUI drive a dictation overlay on KDE Plasma Wayland?

mod hotkey;
mod overlay;
mod tray;

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use futures::{StreamExt, channel::mpsc};
use gpui::{App, QuitMode};

/// Log with a Unix timestamp so that it can be lined up with injected keys.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {
        eprintln!("{:.3} {}", $crate::now(), format!($($arg)*))
    };
}

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub enum Event {
    Show,
    Hide,
    Toggle,
    /// Start (true) or stop (false) feeding the fake phrase.
    Feed(bool),
    Stats,
    Quit,
    Hotkey {
        id: String,
        pressed: bool,
    },
}

pub type Sender = mpsc::UnboundedSender<Event>;

#[derive(Default)]
struct Options {
    backend: Option<String>,
    binds: Vec<(String, String)>,
    hold: bool,
    show: bool,
    no_tray: bool,
    no_feed: bool,
    throttle: bool,
}

const USAGE: &str = "usage:
  kwispr-overlay-spike [--hotkey kglobalaccel|portal] [--bind ID=Ctrl+Shift+F19]... [--hold]
                       [--show] [--no-feed] [--no-tray] [--throttle]
  kwispr-overlay-spike ctl show|hide|toggle|feed|pause|stats|quit
  kwispr-overlay-spike unregister kglobalaccel|portal ID...";

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR is not set");
    PathBuf::from(dir).join("kwispr-overlay-spike.sock")
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--hotkey" => options.backend = Some(value()?),
            "--bind" => {
                let bind = value()?;
                let (id, keys) = bind.split_once('=').ok_or("--bind wants ID=KEYS")?;
                options.binds.push((id.into(), keys.into()));
            }
            "--hold" => options.hold = true,
            "--show" => options.show = true,
            "--no-tray" => options.no_tray = true,
            "--no-feed" => options.no_feed = true,
            "--throttle" => options.throttle = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(options)
}

fn listen(sender: Sender) -> std::io::Result<()> {
    let path = socket_path();
    if UnixStream::connect(&path).is_ok() {
        return Err(std::io::Error::other("another instance is running"));
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(path)?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let event = match line.as_str() {
                    "show" => Event::Show,
                    "hide" => Event::Hide,
                    "toggle" => Event::Toggle,
                    "feed" => Event::Feed(true),
                    "pause" => Event::Feed(false),
                    "stats" => Event::Stats,
                    "quit" => Event::Quit,
                    other => {
                        say!("unknown control command {other:?}");
                        continue;
                    }
                };
                let _ = sender.unbounded_send(event);
            }
        }
    });
    Ok(())
}

fn main() {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("ctl") => {
            let command = args.get(1).expect(USAGE);
            let mut stream =
                UnixStream::connect(socket_path()).expect("the overlay is not running");
            writeln!(stream, "{command}").expect("send failed");
        }
        Some("unregister") => {
            let backend = args.get(1).expect(USAGE);
            if let Err(error) = hotkey::unregister(backend, &args[2..]) {
                say!("unregister failed: {error}");
                std::process::exit(1);
            }
        }
        _ => match parse(&args) {
            Ok(options) => run(options),
            Err(error) => {
                eprintln!("{error}\n{USAGE}");
                std::process::exit(2);
            }
        },
    }
}

fn run(options: Options) {
    let (sender, mut receiver) = mpsc::unbounded();
    if let Err(error) = listen(sender.clone()) {
        say!("control socket: {error}");
        std::process::exit(1);
    }
    let tray = (!options.no_tray)
        .then(|| tray::spawn(sender.clone()))
        .flatten();
    if let Some(backend) = options.backend.clone() {
        hotkey::spawn(backend, options.binds.clone(), sender.clone());
    }

    gpui_platform::application()
        // The overlay window is destroyed on hide; the tray keeps the app alive.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            let _tray = tray;
            let mut held = std::collections::HashSet::new();
            let mut overlay = overlay::Controller::new(!options.no_feed, options.throttle);
            if options.show {
                overlay.show(cx);
            }
            say!("ready");
            cx.spawn(async move |cx| {
                let _tray = _tray;
                while let Some(event) = receiver.next().await {
                    cx.update(|cx| match event {
                        Event::Show => overlay.show(cx),
                        Event::Hide => overlay.hide(cx),
                        Event::Toggle => overlay.toggle(cx),
                        Event::Feed(on) => overlay.set_feeding(on, cx),
                        Event::Stats => overlay.stats(),
                        Event::Quit => {
                            overlay.stats();
                            let _ = std::fs::remove_file(socket_path());
                            cx.quit();
                        }
                        Event::Hotkey { id, pressed } => {
                            // Lift Ctrl+Shift before F19 and autorepeat then matches a bare
                            // F19 binding, which gets a release but never got a press.
                            let known = if pressed {
                                held.insert(id.clone())
                            } else {
                                held.remove(&id)
                            };
                            if !known {
                                say!("app ignored unpaired event for {id}");
                                return;
                            }
                            say!("app got {id} {}", if pressed { "PRESS" } else { "RELEASE" });
                            if options.hold {
                                if pressed {
                                    overlay.show(cx)
                                } else {
                                    overlay.hide(cx)
                                }
                            }
                        }
                    });
                }
            })
            .detach();
        });
}
