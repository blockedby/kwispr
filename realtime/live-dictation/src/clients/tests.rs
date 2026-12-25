use std::fs;

use futures::executor::block_on;

use super::*;

const PROGRAM: &str = "/opt/a b/kwispr-live";

/// Fake clients in a directory of their own. Each keeps the entry it was given in
/// `<name>.entry`, in the form its `get` prints, and logs its arguments to `<name>.log`.
struct Fake(PathBuf);

impl Fake {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("kwispr-clients-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.0.join(name);
        let dir = self.0.display();
        fs::write(&path, format!("#!/bin/sh\ndir='{dir}'\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn working(&self) {
        self.script(
            "claude",
            r#"echo "$*" >> "$dir/claude.log"
e="$dir/claude.entry"
case "$2" in
get) [ -f "$e" ] && exec cat "$e"; echo 'No MCP server named "kwispr".' >&2; exit 1 ;;
add) [ -f "$e" ] && exit 1
  printf 'kwispr:\n  Scope: User config\n  Type: stdio\n  Command: %s\n  Args: %s\n' "$7" "$8" > "$e" ;;
remove) rm "$e" ;;
esac"#,
        );
        self.script(
            "codex",
            r#"echo "$*" >> "$dir/codex.log"
e="$dir/codex.entry"
case "$2" in
get) [ -f "$e" ] && exec cat "$e"; echo "Error: No MCP server named 'kwispr' found." >&2; exit 1 ;;
add) printf '{"enabled":true,"transport":{"type":"stdio","command":"%s","args":["%s"]}}' "$5" "$6" > "$e" ;;
remove) rm "$e" ;;
esac"#,
        );
    }

    fn put(&self, client: Client, command: &str, scope: &str) {
        let text = match client {
            Client::ClaudeCode => format!(
                "kwispr:\n  Scope: {scope} config\n  Type: stdio\n  Command: {command}\n  Args: mcp\n  Environment:\n    TOKEN=secret\n"
            ),
            Client::Codex => format!(
                r#"{{"enabled":true,"transport":{{"type":"stdio","command":"{command}","args":["mcp"]}}}}"#
            ),
        };
        fs::write(self.entry(client), text).unwrap();
    }

    fn entry(&self, client: Client) -> PathBuf {
        self.0.join(format!("{}.entry", client.program()))
    }

    fn log(&self, client: Client) -> String {
        fs::read_to_string(self.0.join(format!("{}.log", client.program()))).unwrap_or_default()
    }

    fn finder(&self) -> Finder {
        Finder {
            directories: vec![self.0.clone()],
            limit: Duration::from_secs(10),
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn statuses(finder: &Finder) -> Vec<Result<Status, Error>> {
    finder
        .list(Path::new(PROGRAM))
        .into_iter()
        .map(|entry| entry.status)
        .collect()
}

#[test]
fn missing() {
    let fake = Fake::new("missing");
    // Not executable, so not installed.
    fs::write(fake.0.join("claude"), "").unwrap();
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    assert_eq!(statuses(&finder), vec![Ok(Status::Missing); 2]);
    for client in Client::ALL {
        assert_eq!(finder.connect(client, program, true), Err(Error::Missing));
        assert_eq!(finder.disconnect(client, program), Err(Error::Missing));
    }
}

#[test]
fn connects_and_disconnects() {
    let fake = Fake::new("connect");
    fake.working();
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    assert_eq!(statuses(&finder), vec![Ok(Status::Disconnected); 2]);
    for client in Client::ALL {
        // Nothing to remove.
        assert_eq!(finder.disconnect(client, program), Ok(()));
        assert_eq!(finder.connect(client, program, false), Ok(()));
        assert_eq!(finder.connect(client, program, false), Ok(()));
    }
    assert_eq!(statuses(&finder), vec![Ok(Status::Connected); 2]);
    let added = |log: String| log.lines().filter(|l| l.starts_with("mcp add")).count();
    for client in Client::ALL {
        assert_eq!(added(fake.log(client)), 1);
        assert_eq!(finder.disconnect(client, program), Ok(()));
    }
    assert_eq!(statuses(&finder), vec![Ok(Status::Disconnected); 2]);
    assert!(
        fake.log(Client::ClaudeCode)
            .contains(&format!("mcp add --scope user kwispr -- {PROGRAM} mcp\n"))
    );
    assert!(
        fake.log(Client::ClaudeCode)
            .contains("mcp remove --scope user kwispr\n")
    );
    assert!(
        fake.log(Client::Codex)
            .contains(&format!("mcp add kwispr -- {PROGRAM} mcp\n"))
    );
    assert!(fake.log(Client::Codex).contains("mcp remove kwispr\n"));
}

#[test]
fn foreign_entry_is_replaced_only_on_request() {
    let fake = Fake::new("foreign");
    fake.working();
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    for client in Client::ALL {
        fake.put(client, "/old/kwispr-live", "User");
        let before = fs::read(fake.entry(client)).unwrap();
        let other = Status::Other {
            command: Some("/old/kwispr-live".into()),
            arguments: None,
        };
        assert_eq!(finder.status(client, program), Ok(other));
        assert_eq!(finder.connect(client, program, false), Err(Error::Foreign));
        assert_eq!(finder.disconnect(client, program), Err(Error::Foreign));
        assert_eq!(fs::read(fake.entry(client)).unwrap(), before);
        assert_eq!(finder.connect(client, program, true), Ok(()));
        assert_eq!(finder.status(client, program), Ok(Status::Connected));
    }
    // Outside the user's settings it is not ours to replace, even with our command.
    fake.put(Client::ClaudeCode, PROGRAM, "Local");
    assert_eq!(
        finder.connect(Client::ClaudeCode, program, true),
        Err(Error::Foreign)
    );
    assert!(fake.entry(Client::ClaudeCode).exists());
}

#[test]
fn wrong_arguments_of_our_program_are_told_and_replaced() {
    let fake = Fake::new("arguments");
    fake.working();
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    for client in Client::ALL {
        fake.put(client, PROGRAM, "User");
        let text = fs::read_to_string(fake.entry(client)).unwrap();
        let text = text
            .replace("Args: mcp", "Args: mcp~")
            .replace("\"mcp\"", "\"mcp~\"");
        fs::write(fake.entry(client), text).unwrap();
        let wrong = Status::Other {
            command: Some(PROGRAM.into()),
            arguments: Some("mcp~".into()),
        };
        assert_eq!(finder.status(client, program), Ok(wrong));
        assert_eq!(finder.connect(client, program, false), Err(Error::Foreign));
        assert_eq!(finder.connect(client, program, true), Ok(()));
        assert_eq!(finder.status(client, program), Ok(Status::Connected));
    }
}

#[test]
fn disabled_codex_entry_is_connected_again() {
    let fake = Fake::new("disabled");
    fake.working();
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    fake.put(Client::Codex, PROGRAM, "");
    let text = fs::read_to_string(fake.entry(Client::Codex)).unwrap();
    fs::write(fake.entry(Client::Codex), text.replace("true", "false")).unwrap();
    assert_eq!(
        finder.status(Client::Codex, program),
        Ok(Status::Disconnected)
    );
    assert_eq!(finder.connect(Client::Codex, program, false), Ok(()));
    assert_eq!(finder.status(Client::Codex, program), Ok(Status::Connected));
}

#[test]
fn failure() {
    let fake = Fake::new("failure");
    for client in Client::ALL {
        fake.script(client.program(), "echo 'token=secret' >&2; exit 1");
    }
    let finder = fake.finder();
    let program = Path::new(PROGRAM);
    assert_eq!(statuses(&finder), vec![Err(Error::Failed); 2]);
    for client in Client::ALL {
        assert_eq!(finder.connect(client, program, true), Err(Error::Failed));
        assert_eq!(finder.disconnect(client, program), Err(Error::Failed));
        // `get` says there is nothing, `add` fails.
        fake.script(
            client.program(),
            "[ \"$2\" = get ] && echo 'No MCP server named' >&2; exit 1",
        );
        assert_eq!(finder.connect(client, program, false), Err(Error::Failed));
    }
}

#[test]
fn time_out() {
    let fake = Fake::new("timeout");
    for client in Client::ALL {
        // A child of the script holds the pipes: it has to go as well.
        fake.script(client.program(), "sleep 60; :");
    }
    let finder = Finder {
        limit: Duration::from_millis(300),
        ..fake.finder()
    };
    let started = Instant::now();
    assert_eq!(statuses(&finder), vec![Err(Error::Timeout); 2]);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn usual_directories_are_searched() {
    let fake = Fake::new("directories");
    for version in ["v9.1.0", "v22.3.0"] {
        fs::create_dir_all(fake.0.join(".nvm/versions/node").join(version)).unwrap();
    }
    let found = directories(Some(&fake.0), OsStr::new("/first:relative"));
    assert_eq!(found[0], Path::new("/first"));
    assert!(!found.contains(&PathBuf::from("relative")));
    assert!(found.contains(&fake.0.join(".local/bin")));
    let node = |v: &str| {
        let bin = fake.0.join(".nvm/versions/node").join(v).join("bin");
        found.iter().position(|d| *d == bin).unwrap()
    };
    assert!(node("v22.3.0") < node("v9.1.0"));
}

#[test]
fn work_arrives_from_another_thread() {
    let here = thread::current().id();
    assert_ne!(
        block_on(background(|| thread::current().id())).unwrap(),
        here
    );
}

/// By hand, with `HOME`, `CLAUDE_CONFIG_DIR` and `CODEX_HOME` pointing at throwaway
/// directories and `KWISPR_REAL_CLIENTS` at the directories of the real programs.
#[test]
#[ignore]
fn real_clients() {
    let finder = Finder {
        directories: std::env::split_paths(&std::env::var_os("KWISPR_REAL_CLIENTS").unwrap())
            .collect(),
        limit: LIMIT,
    };
    assert!(std::env::var("HOME").unwrap().starts_with("/tmp/"));
    let program = Path::new(PROGRAM);
    let other = Path::new("/bin/true");
    for client in Client::ALL {
        let status = || finder.status(client, program);
        assert_eq!(status(), Ok(Status::Disconnected), "{client:?}");
        assert_eq!(finder.connect(client, program, false), Ok(()));
        assert_eq!(status(), Ok(Status::Connected));
        assert_eq!(finder.connect(client, other, false), Err(Error::Foreign));
        assert_eq!(finder.connect(client, other, true), Ok(()));
        let taken = Status::Other {
            command: Some("/bin/true".into()),
            arguments: None,
        };
        assert_eq!(status(), Ok(taken));
        assert_eq!(finder.disconnect(client, program), Err(Error::Foreign));
        assert_eq!(finder.disconnect(client, other), Ok(()));
        assert_eq!(status(), Ok(Status::Disconnected));
    }
}
