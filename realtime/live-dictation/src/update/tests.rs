use super::*;

/// A stand-in for `kwispr`, run through `sh` so that no freshly written file is
/// executed. It records its arguments, answers a check with `check` and writes `lines`
/// into the status file of an update.
fn stand_in(command: &[&std::ffi::OsStr], source: bool) -> Install {
    Install {
        command: command.iter().map(Into::into).collect(),
        program: "/p/kwispr-live".into(),
        source,
    }
}

struct Fake {
    dir: PathBuf,
}

impl Fake {
    fn new(name: &str, check: &str, lines: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("kwispr-update-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = format!(
            "echo \"$*\" >> '{log}'\n\
             if [ \"$2\" = --check ]; then printf '%s\\n' '{check}'; exit 0; fi\n\
             while [ $# -gt 0 ]; do [ \"$1\" = --status-file ] && status=$2; shift; done\n\
             cat > \"$status\" <<'END'\n{lines}\nEND\n",
            log = dir.join("calls").display(),
            lines = lines.join("\n"),
        );
        std::fs::write(dir.join("kwispr"), script).unwrap();
        Self { dir }
    }

    fn install(&self) -> Install {
        stand_in(&["sh".as_ref(), self.dir.join("kwispr").as_os_str()], false)
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    /// Check, agree and update, as the app does.
    fn update(&self) -> Status {
        let mut status = Status {
            covered: true,
            ..Default::default()
        };
        status.checked(check(&self.install()), "1.2.0");
        let offer = status.start().expect("an offer");
        run(&self.install(), &offer, &self.dir, None, false, |step| {
            status.step(step)
        });
        status
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const AVAILABLE: &str = r#"{"status":"available","installed":"1.2.0","latest":"1.2.1","method":"pacman","fingerprint":"abc"}"#;

fn checked(fake: &Fake) -> Status {
    let mut status = Status {
        covered: true,
        ..Default::default()
    };
    status.checked(check(&fake.install()), "1.2.0");
    status
}

#[test]
fn up_to_date_offers_nothing() {
    let fake = Fake::new(
        "current",
        r#"{"status":"current","installed":"1.2.0","latest":"1.2.0"}"#,
        &[],
    );
    let status = checked(&fake);
    assert_eq!((status.offer.clone(), status.menu_label()), (None, None));
    assert_eq!(fake.calls(), "update --check --json\n");
}

#[test]
fn a_new_version_is_offered() {
    let status = checked(&Fake::new("new", AVAILABLE, &[]));
    assert_eq!(
        status.menu_label().unwrap(),
        "Доступна версия 1.2.1 · Обновить…"
    );
    assert_eq!(status.offer.unwrap().fingerprint, "abc");
}

#[test]
fn no_network_keeps_what_was_known() {
    let offline = r#"{"status":"error","message":"Update check failed: network error"}"#;
    let mut status = checked(&Fake::new("new-then-offline", AVAILABLE, &[]));
    let before = status.clone();
    let known = |status: &Status| (status.offer.clone(), status.stage.clone());
    status.checked(
        check(&Fake::new("offline", offline, &[]).install()),
        "1.2.0",
    );
    assert_eq!(known(&status), known(&before));
    assert_eq!((before.look, status.look), (Look::Done, Look::Failed));
    status.checked(
        check(&stand_in(&["/nonexistent/kwispr".as_ref()], false)),
        "1.2.0",
    );
    assert_eq!(known(&status), known(&before));
}

#[test]
fn the_switch_of_the_tray_is_honoured() {
    assert!(checks_allowed(""));
    assert!(checks_allowed("KWISPR_API_KEY=x\nKWISPR_UPDATE_CHECK=1\n"));
    assert!(checks_allowed("#KWISPR_UPDATE_CHECK=0\n"));
    for off in ["0", "'false'", "\"No\""] {
        assert!(!checks_allowed(&format!("KWISPR_UPDATE_CHECK={off}\n")));
    }
    assert!(checks_allowed(
        "KWISPR_UPDATE_CHECK=0\nKWISPR_UPDATE_CHECK=1\n"
    ));
}

#[test]
fn success_runs_the_tray_command_and_asks_for_a_restart() {
    let fake = Fake::new(
        "success",
        AVAILABLE,
        &[
            r#"{"phase":"downloading","message":"Downloading"}"#,
            r#"{"phase":"installing","message":"Installing"}"#,
            r#"{"log":"upgrading kwispr..."}"#,
            r#"{"ok":true,"message":"installed","version":"1.2.1"}"#,
        ],
    );
    let status = fake.update();
    assert_eq!(
        status.stage,
        Stage::Installed {
            version: "1.2.1".into()
        }
    );
    assert_eq!(status.offer, None);
    let file = fake.dir.join("live-update-status.jsonl");
    assert!(fake.calls().ends_with(&format!(
        "update --yes --version 1.2.1 --status-file {} --expected-install abc\n",
        file.display()
    )));
}

#[test]
fn failure_and_cancelled_password_are_explained_and_can_be_retried() {
    for (name, message, reason) in [
        (
            "failed",
            "Update failed: the installer failed with exit status 1",
            "Установить обновление",
        ),
        (
            "password",
            "Update failed: permission to install the update was not granted",
            "Пароль не введён",
        ),
    ] {
        let line = format!(r#"{{"ok":false,"message":"{message}"}}"#);
        let mut status = Fake::new(name, AVAILABLE, &[&line]).update();
        let Stage::Failed {
            reason: said,
            details,
        } = &status.stage
        else {
            panic!("{:?}", status.stage);
        };
        assert!(said.starts_with(reason), "{said}");
        assert_eq!(details, &[message.to_owned()]);
        assert!(status.start().is_some());
    }
}

#[test]
fn an_updater_that_dies_is_a_failure() {
    let status = Fake::new("dies", AVAILABLE, &[r#"{"phase":"downloading"}"#]).update();
    assert!(matches!(status.stage, Stage::Failed { .. }));
}

fn found(exe: &str, path: &str, json: &str) -> Option<Install> {
    detect(Path::new(exe), |read| {
        (read == Path::new(path)).then(|| json.to_owned())
    })
}

const HOME: &str = "/home/u/.local/share/kwispr-live/bin/kwispr-live";
const HOME_JSON: &str = "/home/u/.local/share/kwispr/install.json";
const PACKAGED: &str = "/usr/lib/kwispr/live/bin/kwispr-live";

#[test]
fn the_package_and_a_source_install_with_live_are_covered() {
    let package = found(
        PACKAGED,
        "/usr/share/kwispr/install.json",
        r#"{"version":"1.2.0","method":"pacman","prefix":"/usr"}"#,
    )
    .unwrap();
    assert_eq!(package.command, ["/usr/bin/kwispr"]);
    assert!(!package.source);
    let source = found(
        HOME,
        HOME_JSON,
        r#"{"method":"source","options":{"with_live":true}}"#,
    )
    .unwrap();
    assert_eq!(source.command, ["/home/u/.local/bin/kwispr"]);
    assert_eq!(source.program, Path::new(HOME));
    assert!(source.source);
}

#[test]
fn a_developer_copy_is_never_offered_an_update() {
    // No Kwispr beside it, one installed without live dictation, one of a package.
    assert_eq!(found(HOME, "/elsewhere", ""), None);
    for json in [
        r#"{"method":"source","options":{}}"#,
        r#"{"method":"source","options":{"with_live":false}}"#,
        r#"{"method":"pacman","options":{"with_live":true}}"#,
    ] {
        assert_eq!(found(HOME, HOME_JSON, json), None, "{json}");
    }
    assert_eq!(found(PACKAGED, HOME_JSON, "{}"), None);
    let built = "/home/u/kwispr/target/release/kwispr-live";
    assert_eq!(found(built, HOME_JSON, r#"{"method":"source"}"#), None);
}

#[test]
fn a_newer_package_than_the_program_asks_for_a_restart() {
    let mut status = Status::default();
    status.checked(
        parse_check(r#"{"status":"current","installed":"1.3.0"}"#),
        "1.2.0",
    );
    assert_eq!(
        status.menu_label().unwrap(),
        "Перезапустить для версии 1.3.0…"
    );
    assert_eq!(status.start(), None);
}

#[test]
fn an_update_of_the_tray_holds_the_lock() {
    let fake = Fake::new("lock", AVAILABLE, &[]);
    assert!(!running_elsewhere(&fake.dir));
    let lock = File::create(fake.dir.join("update.lock")).unwrap();
    assert!(!running_elsewhere(&fake.dir));
    // SAFETY: an open descriptor.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    assert!(running_elsewhere(&fake.dir));
}

#[test]
fn the_update_gets_a_scope_of_its_own() {
    let offer = Offer {
        version: "1.2.1".into(),
        fingerprint: String::new(),
    };
    let words = install_command(
        &stand_in(&["/usr/bin/kwispr".as_ref()], false),
        &offer,
        Path::new("/c/s"),
        Some(Path::new("/usr/bin/systemd-run")),
        false,
    );
    assert_eq!(
        words.join(" ".as_ref()),
        "/usr/bin/systemd-run --user --scope --quiet --collect -- \
         /usr/bin/kwispr update --yes --version 1.2.1 --status-file /c/s"
    );
}

#[test]
fn a_source_install_is_updated_as_the_tray_does_it() {
    let offer = Offer {
        version: "1.2.1".into(),
        fingerprint: "abc".into(),
    };
    let install = stand_in(&["/home/u/.local/bin/kwispr".as_ref()], true);
    let words = install_command(&install, &offer, Path::new("/c/s"), None, false);
    assert_eq!(
        words.join(" ".as_ref()),
        "/home/u/.local/bin/kwispr update --yes --version 1.2.1 --status-file /c/s \
         --allow-package-install --expected-install abc"
    );
    let unknown = r#"{"status":"unknown","method":"source","latest":"1.2.1"}"#;
    assert!(matches!(parse_check(unknown), Checked::Available { .. }));
}

#[test]
fn an_update_nobody_asked_for_is_gentle_and_asks_for_no_password() {
    let offer = Offer {
        version: "1.2.1".into(),
        fingerprint: String::new(),
    };
    let install = stand_in(&["/home/u/.local/bin/kwispr".as_ref()], true);
    let words = install_command(&install, &offer, Path::new("/c/s"), None, true);
    assert_eq!(
        words.join(" ".as_ref()),
        "nice -n 19 /home/u/.local/bin/kwispr update --yes --version 1.2.1 --status-file /c/s"
    );
}

#[test]
fn a_source_install_updates_itself_and_a_package_asks_first() {
    let mut status = checked(&Fake::new("plan", AVAILABLE, &[]));
    let mut memory = Memory::default();
    assert_eq!(status.plan(&memory), Plan::Remind("1.2.1".into()));
    memory.reminded = "1.2.1".into();
    assert_eq!(status.plan(&memory), Plan::Nothing);

    status.source = true;
    assert_eq!(status.plan(&memory), Plan::Install);
    // What did not build once would only heat the room every day.
    memory.failed = "1.2.1".into();
    assert_eq!(status.plan(&memory), Plan::Nothing);
    memory.failed = "1.2.0".into();
    let offer = status.start().unwrap();
    assert_eq!(status.plan(&memory), Plan::Nothing);
    status.step(Step::Done(Err("Update failed: network error: x".into())));
    // Not at once, or a dead network would be asked without end.
    assert_eq!(status.plan(&memory), Plan::Nothing);
    status.resting = false;
    assert_eq!(status.plan(&memory), Plan::Install);
    assert_eq!(status.start(), Some(offer));
    status.step(Step::Done(Ok(())));
    assert_eq!(status.plan(&memory), Plan::Restart("1.2.1".into()));
}

#[test]
fn only_the_program_that_came_with_the_update_is_restarted_into() {
    let dir = std::env::temp_dir().join(format!("kwispr-arrived-{}", std::process::id()));
    let install = Install {
        command: Vec::new(),
        // Prints its argument: any program that answers something else.
        program: "/bin/echo".into(),
        source: true,
    };
    assert!(!arrived(&install, "1.2.1"));
    let gone = Install {
        program: dir.join("none"),
        ..install
    };
    assert!(!arrived(&gone, "1.2.1"));
}

#[test]
fn only_an_update_that_is_built_here_is_said_to_take_long() {
    let words = |source, ready| phase_words("installing", source, ready);
    assert!(words(true, false).starts_with("Собираю"));
    assert!(words(true, true).starts_with("Скачиваю готовую"));
    // A package is the system's business, on Arch too.
    assert_eq!(words(false, true), words(false, false));
}

#[test]
fn a_bad_network_is_no_reason_to_give_a_version_up() {
    // The words of kwispr-update.py for exit status 75 of install.sh.
    assert!(passing(
        "Update failed: network error: the programs of the release could not be downloaded"
    ));
    assert!(passing("Update failed: network error: timed out"));
    assert!(passing(
        "Update failed: another Kwispr update is already running"
    ));
    assert!(!passing(
        "Update failed: the installer failed with exit status 1"
    ));
    assert!(!passing("stopped without a result"));
}
