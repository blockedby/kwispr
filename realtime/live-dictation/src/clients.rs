//! Connects `kwispr-live mcp` to the AI clients on this computer, through their own command
//! lines at user scope; their files are never touched here. What they print may hold other
//! servers' settings and secrets, so none of it is logged or put into an error.

use std::{
    ffi::{OsStr, OsString},
    fmt, io,
    io::Read,
    os::unix::{ffi::OsStrExt as _, fs::PermissionsExt as _, process::CommandExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use futures::channel::oneshot;

/// The name of our entry in every client.
const NAME: &str = "kwispr";
/// For one call of a client, which may start a wrapper, Node and a health check.
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    ClaudeCode,
    Codex,
}

impl Client {
    pub const ALL: [Self; 2] = [Self::ClaudeCode, Self::Codex];

    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The client is not installed.
    Missing,
    Disconnected,
    /// `NAME` runs the given program with `mcp`.
    Connected,
    /// `NAME` is taken by another path or a server the user added: ask before replacing.
    /// `command` is what it runs, unless it is not a local program. `arguments` are given
    /// only for our own program, started wrongly: those of another may hold its secrets.
    Other {
        command: Option<String>,
        arguments: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Foreign,
    Timeout,
    Failed,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "Программа не установлена.",
            Self::Foreign => "Имя kwispr занято другим сервером.",
            Self::Timeout => "Программа не отвечает. Попробуйте ещё раз.",
            Self::Failed => "Программа вернула ошибку. Проверьте, что она запускается.",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub client: Client,
    pub status: Result<Status, Error>,
}

/// Every client with its state for `program`, the full path of `kwispr-live`.
pub fn list(program: PathBuf) -> oneshot::Receiver<Vec<Entry>> {
    background(move || Finder::user().list(&program))
}

/// `replace` overwrites a [`Status::Other`] entry, after the user has agreed.
pub fn connect(
    client: Client,
    program: PathBuf,
    replace: bool,
) -> oneshot::Receiver<Result<(), Error>> {
    background(move || Finder::user().connect(client, &program, replace))
}

/// Removes the entry only if it runs `program`.
pub fn disconnect(client: Client, program: PathBuf) -> oneshot::Receiver<Result<(), Error>> {
    background(move || Finder::user().disconnect(client, &program))
}

/// The receiver is cancelled only if `work` panics.
fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (sender, receiver) = oneshot::channel();
    thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
}

/// The `PATH` of the app, then where installers put programs: a desktop session often has
/// none of the latter, and asking a login shell could run anything.
fn directories(home: Option<&Path>, path: &OsStr) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .collect();
    if let Some(home) = home {
        found.extend(
            [
                ".local/bin",
                ".claude/local",
                ".npm-global/bin",
                ".vite-plus/bin",
                ".bun/bin",
                ".volta/bin",
                ".local/share/pnpm",
                ".yarn/bin",
                ".local/share/mise/shims",
                ".asdf/shims",
                ".local/share/fnm/aliases/default/bin",
                ".nix-profile/bin",
            ]
            .map(|directory| home.join(directory)),
        );
        // nvm has no stable link: take the newest Node first.
        let mut versions: Vec<(Vec<u32>, PathBuf)> =
            std::fs::read_dir(home.join(".nvm/versions/node"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let version = name
                        .trim_start_matches('v')
                        .split('.')
                        .map(|part| part.parse().unwrap_or(0))
                        .collect();
                    (version, entry.path().join("bin"))
                })
                .collect();
        versions.sort();
        found.extend(versions.into_iter().rev().map(|(_, path)| path));
    }
    found.extend(["/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    found
}

/// What `NAME` is in a client.
enum Found {
    Nothing,
    Ours,
    /// Ours, but switched off in the client: connecting turns it on again.
    Off,
    /// `replaceable` is false for an entry outside the user's own settings.
    Other {
        command: Option<String>,
        arguments: Option<String>,
        replaceable: bool,
    },
}

struct Finder {
    directories: Vec<PathBuf>,
    limit: Duration,
}

impl Finder {
    fn user() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self {
            directories: directories(home.as_deref(), &path),
            limit: LIMIT,
        }
    }

    fn find(&self, client: Client) -> Option<PathBuf> {
        self.directories
            .iter()
            .map(|directory| directory.join(client.program()))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
            })
    }

    fn list(&self, program: &Path) -> Vec<Entry> {
        thread::scope(|scope| {
            Client::ALL
                .map(|client| {
                    let status = scope.spawn(move || self.status(client, program));
                    (client, status)
                })
                .map(|(client, status)| Entry {
                    client,
                    status: status.join().unwrap_or(Err(Error::Failed)),
                })
                .into()
        })
    }

    fn status(&self, client: Client, program: &Path) -> Result<Status, Error> {
        let Some(tool) = self.find(client) else {
            return Ok(Status::Missing);
        };
        Ok(match self.query(client, &tool, program)? {
            Found::Nothing | Found::Off => Status::Disconnected,
            Found::Ours => Status::Connected,
            Found::Other {
                command, arguments, ..
            } => Status::Other { command, arguments },
        })
    }

    fn connect(&self, client: Client, program: &Path, replace: bool) -> Result<(), Error> {
        let tool = self.find(client).ok_or(Error::Missing)?;
        match self.query(client, &tool, program)? {
            Found::Ours => return Ok(()),
            // `codex mcp add` overwrites, which also switches a disabled entry on.
            Found::Nothing | Found::Off => {}
            Found::Other { replaceable, .. } => {
                if !replace || !replaceable {
                    return Err(Error::Foreign);
                }
                // `claude mcp add` refuses a taken name.
                if client == Client::ClaudeCode {
                    self.remove(client, &tool)?;
                }
            }
        }
        let scope: &[&str] = match client {
            Client::ClaudeCode => &["--scope", "user"],
            Client::Codex => &[],
        };
        let mut arguments: Vec<&OsStr> = ["mcp", "add"].map(OsStr::new).into();
        arguments.extend(scope.iter().map(OsStr::new));
        arguments.extend([NAME, "--"].map(OsStr::new));
        arguments.extend([program.as_os_str(), OsStr::new("mcp")]);
        self.run(&tool, &arguments)?.success()
    }

    fn disconnect(&self, client: Client, program: &Path) -> Result<(), Error> {
        let tool = self.find(client).ok_or(Error::Missing)?;
        match self.query(client, &tool, program)? {
            Found::Nothing => Ok(()),
            Found::Ours | Found::Off => self.remove(client, &tool),
            Found::Other { .. } => Err(Error::Foreign),
        }
    }

    fn remove(&self, client: Client, tool: &Path) -> Result<(), Error> {
        let arguments: &[&str] = match client {
            Client::ClaudeCode => &["mcp", "remove", "--scope", "user", NAME],
            Client::Codex => &["mcp", "remove", NAME],
        };
        let arguments: Vec<&OsStr> = arguments.iter().map(OsStr::new).collect();
        self.run(tool, &arguments)?.success()
    }

    fn query(&self, client: Client, tool: &Path, program: &Path) -> Result<Found, Error> {
        let arguments: &[&str] = match client {
            Client::ClaudeCode => &["mcp", "get", NAME],
            Client::Codex => &["mcp", "get", "--json", NAME],
        };
        let arguments: Vec<&OsStr> = arguments.iter().map(OsStr::new).collect();
        let output = self.run(tool, &arguments)?;
        if !output.succeeded {
            // Both say this and exit with 1; anything else is a real failure.
            let said = [&output.stdout, &output.stderr]
                .iter()
                .any(|text| String::from_utf8_lossy(text).contains("No MCP server named"));
            return if said {
                Ok(Found::Nothing)
            } else {
                Err(Error::Failed)
            };
        }
        match client {
            Client::ClaudeCode => claude_entry(&output.stdout, program),
            Client::Codex => codex_entry(&output.stdout, program),
        }
    }

    fn run(&self, tool: &Path, arguments: &[&OsStr]) -> Result<Output, Error> {
        let deadline = Instant::now() + self.limit;
        // npm programs start with `env node`, which lives beside them.
        let path: Vec<&[u8]> = self
            .directories
            .iter()
            .map(|directory| directory.as_os_str().as_bytes())
            .chain([b"/usr/bin".as_slice(), b"/bin"])
            .collect();
        let mut command = Command::new(tool);
        command
            .args(arguments)
            .env("PATH", OsString::from(OsStr::from_bytes(&path.join(&b':'))))
            // `claude mcp get` starts the server to check it.
            .env("MCP_TIMEOUT", "5000")
            // Away from any project's own settings.
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = loop {
            match command.spawn() {
                // The client is being updated.
                Err(e)
                    if e.kind() == io::ErrorKind::ExecutableFileBusy
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                result => break result.map_err(|_| Error::Failed)?,
            }
        };
        let stdout = read(child.stdout.take());
        let stderr = read(child.stderr.take());
        let status = loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                other => break other,
            }
        };
        // Whatever it started and left behind, which would also hold the pipes open.
        // SAFETY: `kill` takes no pointers; the group is the one made for this child.
        unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
        let succeeded = match status {
            Ok(Some(status)) => status.success(),
            Ok(None) => {
                let _ = child.wait();
                return Err(Error::Timeout);
            }
            Err(_) => return Err(Error::Failed),
        };
        let wait = Duration::from_secs(1);
        Ok(Output {
            succeeded,
            stdout: stdout.recv_timeout(wait).map_err(|_| Error::Timeout)?,
            stderr: stderr.recv_timeout(wait).map_err(|_| Error::Timeout)?,
        })
    }
}

struct Output {
    succeeded: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    fn success(&self) -> Result<(), Error> {
        self.succeeded.then_some(()).ok_or(Error::Failed)
    }
}

fn read(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(1 << 20).read_to_end(&mut text);
        }
        let _ = sender.send(text);
    });
    receiver
}

fn entry(command: Option<&str>, arguments: &[&str], program: &Path, replaceable: bool) -> Found {
    let ours = command.is_some_and(|c| Path::new(c) == program);
    let right = arguments == ["mcp"];
    if replaceable && ours && right {
        Found::Ours
    } else {
        Found::Other {
            command: command.map(str::to_owned),
            arguments: (ours && !right).then(|| arguments.join(" ")),
            replaceable,
        }
    }
}

/// `claude mcp get` has no JSON output: the fields are lines indented by two spaces.
fn claude_entry(text: &[u8], program: &Path) -> Result<Found, Error> {
    let text = String::from_utf8_lossy(text);
    let field = |name: &str| {
        text.lines().find_map(|line| {
            let value = line.strip_prefix("  ")?.strip_prefix(name)?;
            value.strip_prefix(": ").or((value == ":").then_some(""))
        })
    };
    let user = field("Scope").ok_or(Error::Failed)?.starts_with("User ");
    let command = field("Command");
    let arguments: Vec<&str> = field("Args").into_iter().collect();
    Ok(entry(command, &arguments, program, user))
}

fn codex_entry(text: &[u8], program: &Path) -> Result<Found, Error> {
    let value: serde_json::Value = serde_json::from_slice(text).map_err(|_| Error::Failed)?;
    let transport = value.get("transport").ok_or(Error::Failed)?;
    let command = transport.get("command").and_then(|c| c.as_str());
    let arguments: Vec<&str> = transport
        .get("args")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().map(|v| v.as_str().unwrap_or_default()).collect())
        .unwrap_or_default();
    Ok(match entry(command, &arguments, program, true) {
        Found::Ours if value.get("enabled") == Some(&false.into()) => Found::Off,
        found => found,
    })
}

#[cfg(test)]
mod tests;
