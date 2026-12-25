//! What was recognized lately, dictations and files of the user, so that a text can be copied
//! again. It stays on this computer, in a file only its owner can read, for thirty days.
//! Turning it off stops the keeping; the last text alone is remembered until the app quits.

use std::{
    io::{self, Write as _},
    os::unix::fs::OpenOptionsExt as _,
    path::PathBuf,
    sync::Arc,
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use crate::config;

const DAY: u64 = 24 * 60 * 60;
const KEPT: u64 = 30 * DAY;
const LIMIT: usize = 5000;
/// So many more may gather before the file is written anew without them.
const SLACK: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Tells entries apart while the app runs.
    #[serde(skip)]
    pub id: u64,
    /// Unix time in seconds.
    pub at: u64,
    /// The name of the file it was said in; `None` for a dictation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub text: String,
}

pub struct History {
    path: PathBuf,
    /// The oldest first.
    entries: Arc<Vec<Entry>>,
    last: Option<String>,
    next: u64,
    failed: bool,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn default_path() -> PathBuf {
    config::state_dir().join("history.jsonl")
}

impl History {
    pub fn load(path: PathBuf, now: u64) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = 0;
        let entries: Vec<Entry> = text
            .lines()
            .inspect(|_| lines += 1)
            .filter_map(|line| serde_json::from_str(line).ok())
            .zip(1..)
            .map(|(entry, id)| Entry { id, ..entry })
            .collect();
        let mut history = Self {
            path,
            last: entries.last().map(|e| e.text.clone()),
            next: entries.len() as u64 + 1,
            entries: Arc::new(entries),
            failed: false,
        };
        // A line cut short by a power failure goes too, or the next one would join it.
        if history.expire(now) || history.entries.len() != lines {
            history.rewrite();
        }
        history
    }

    pub fn entries(&self) -> Arc<Vec<Entry>> {
        self.entries.clone()
    }

    /// The newest text, whether or not it is kept.
    pub fn last(&self) -> Option<&str> {
        self.last.as_deref()
    }

    /// The last change could not be written.
    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn add(&mut self, text: &str, file: Option<String>, now: u64, keep: bool) {
        if text.trim().is_empty() {
            return;
        }
        self.last = Some(text.to_owned());
        if !keep {
            return;
        }
        let entry = Entry {
            id: self.next,
            at: now,
            file,
            text: text.to_owned(),
        };
        self.next += 1;
        let line = serde_json::to_string(&entry).expect("an entry serializes") + "\n";
        Arc::make_mut(&mut self.entries).push(entry);
        if self.expire(now) {
            self.rewrite();
        } else {
            let written = self.append(&line);
            self.note(written);
        }
    }

    pub fn forget(&mut self, id: u64) {
        let newest = self.entries.last().filter(|e| e.id == id);
        let newest = newest.is_some_and(|e| self.last.as_ref() == Some(&e.text));
        Arc::make_mut(&mut self.entries).retain(|e| e.id != id);
        if newest {
            self.last = self.entries.last().map(|e| e.text.clone());
        }
        self.rewrite();
    }

    pub fn clear(&mut self) {
        self.entries = Arc::default();
        self.last = None;
        self.rewrite();
    }

    /// Drops what is too old, in the file as well.
    pub fn tidy(&mut self, now: u64) {
        if self.expire(now) {
            self.rewrite();
        }
    }

    fn expire(&mut self, now: u64) -> bool {
        let many = match self.entries.len() {
            count if count > LIMIT + SLACK => count - LIMIT,
            _ => 0,
        };
        let old = |e: &Entry| e.at + KEPT < now;
        if many == 0 && !self.entries.iter().any(old) {
            return false;
        }
        let entries = Arc::make_mut(&mut self.entries);
        entries.drain(..many);
        entries.retain(|e| !old(e));
        true
    }

    fn append(&self, line: &str) -> io::Result<()> {
        std::fs::create_dir_all(self.path.parent().expect("a file in a directory"))?;
        std::fs::File::options()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&self.path)?
            .write_all(line.as_bytes())
    }

    fn rewrite(&mut self) {
        let written = self.replace();
        self.note(written);
    }

    fn replace(&self) -> io::Result<()> {
        if self.entries.is_empty() {
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let mut text = String::new();
        for entry in self.entries.iter() {
            text += &serde_json::to_string(entry).expect("an entry serializes");
            text.push('\n');
        }
        let new = self.path.with_extension("new");
        config::write_private(&new, &text)?;
        std::fs::rename(new, &self.path)
    }

    fn note(&mut self, written: io::Result<()>) {
        if let Err(error) = &written {
            log::warn!("history: {error}");
        }
        self.failed = written.is_err();
    }
}

struct Local {
    date: (i32, i32, i32),
    /// Seconds since midnight.
    clock: u64,
}

fn local(at: u64) -> Local {
    let at = at as libc::time_t;
    // SAFETY: plain numbers for which zero is valid, filled by the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut tm);
        tm
    };
    Local {
        date: (tm.tm_year + 1900, tm.tm_mon, tm.tm_mday),
        clock: (tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec) as u64,
    }
}

/// `14:05`.
pub fn time(at: u64) -> String {
    let clock = local(at).clock;
    format!("{:02}:{:02}", clock / 3600, clock / 60 % 60)
}

/// `Сегодня`, `Вчера`, `3 декабря`.
pub fn day(at: u64, now: u64) -> String {
    const MONTHS: [&str; 12] = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let (then, today) = (local(at).date, local(now));
    if then == today.date {
        return "Сегодня".into();
    }
    // An hour before midnight, whatever the clocks did that night.
    if then == local(now.saturating_sub(today.clock + 3600)).date {
        return "Вчера".into();
    }
    format!("{} {}", then.2, MONTHS[then.1.clamp(0, 11) as usize])
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    const NOW: u64 = 1_800_000_000;

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("kwispr-history-{}-{name}", std::process::id())))
        }

        fn file(&self) -> PathBuf {
            self.0.join("history.jsonl")
        }

        fn load(&self, now: u64) -> History {
            History::load(self.file(), now)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn texts(history: &History) -> Vec<String> {
        history.entries().iter().map(|e| e.text.clone()).collect()
    }

    #[test]
    fn texts_outlive_the_app_and_are_private() {
        let place = Place::new("kept");
        let mut history = place.load(NOW);
        history.add("раз\nдва", None, NOW, true);
        history.add("из файла", Some("a.mp3".into()), NOW + 1, true);
        history.add("  ", None, NOW + 2, true);
        assert!(!history.failed());
        let mode = std::fs::metadata(place.file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let mut again = place.load(NOW + 3);
        assert_eq!(again.entries(), history.entries());
        assert_eq!(again.last(), Some("из файла"));
        again.add("три", None, NOW + 3, true);
        assert_eq!(texts(&place.load(NOW + 3)), ["раз\nдва", "из файла", "три"]);
    }

    #[test]
    fn switched_off_only_the_last_text_is_remembered() {
        let place = Place::new("off");
        let mut history = place.load(NOW);
        history.add("тайна", None, NOW, false);
        assert_eq!(history.last(), Some("тайна"));
        assert!(history.entries().is_empty() && !place.file().exists());
        assert_eq!(place.load(NOW).last(), None);
    }

    #[test]
    fn what_is_deleted_is_gone_from_the_file_and_the_tray() {
        let place = Place::new("forget");
        let mut history = place.load(NOW);
        for text in ["раз", "два", "три"] {
            history.add(text, None, NOW, true);
        }
        let ids: Vec<u64> = history.entries().iter().map(|e| e.id).collect();
        history.forget(ids[0]);
        assert_eq!(history.last(), Some("три"));
        history.forget(ids[2]);
        assert_eq!(history.last(), Some("два"));
        assert_eq!(texts(&place.load(NOW)), ["два"]);
        history.clear();
        assert_eq!(history.last(), None);
        assert!(!place.file().exists());
    }

    #[test]
    fn old_and_broken_entries_leave_the_file() {
        let place = Place::new("old");
        let mut history = place.load(NOW);
        history.add("старое", None, NOW - 31 * DAY, true);
        history.add("свежее", None, NOW - 29 * DAY, true);
        history.append("{\"at\":1,\"te").unwrap();
        let mut history = place.load(NOW);
        assert_eq!(texts(&history), ["свежее"]);
        let lines = |place: &Place| {
            std::fs::read_to_string(place.file())
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(lines(&place), 1);
        for n in 0..LIMIT + SLACK {
            history.add(&n.to_string(), None, NOW, true);
        }
        assert_eq!((history.entries().len(), lines(&place)), (LIMIT, LIMIT));
        history.tidy(NOW + 31 * DAY);
        assert!(history.entries().is_empty() && !place.file().exists());
    }

    #[test]
    fn a_disk_that_refuses_is_reported() {
        let mut history = History::load("/proc/kwispr/history.jsonl".into(), NOW);
        history.add("текст", None, NOW, true);
        assert!(history.failed());
        assert_eq!(history.last(), Some("текст"));
    }

    #[test]
    fn days_are_named() {
        let midnight = NOW - local(NOW).clock;
        assert_eq!(day(midnight, NOW), "Сегодня");
        assert_eq!(day(midnight - 1, NOW), "Вчера");
        let earlier = day(midnight - 3 * DAY, NOW);
        assert!(earlier.starts_with(|c: char| c.is_ascii_digit()) && earlier.contains(' '));
        assert_eq!(time(midnight), "00:00");
    }
}
