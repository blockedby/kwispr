use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use speech_core::Turn;

use super::*;
use crate::service::tests::rig;

/// Stand-ins for ffmpeg and ffprobe: the file's content is the number of seconds of
/// silence, and a name with "two" in it has two sound tracks.
fn tools(directory: &Path) -> Tools {
    let write = |name: &str, script: &str| {
        let path = directory.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.into_os_string()
    };
    Tools {
        ffprobe: write(
            "ffprobe",
            r#"#!/bin/sh
for last; do :; done
file=${last#file:}
a='{"codec_type":"audio"}'
case "$file" in *two*) a="$a,$a";; esac
printf '{"streams":[%s],"format":{"duration":"%s"}}' "$a" "$(cat "$file")"
"#,
        ),
        ffmpeg: write(
            "ffmpeg",
            r#"#!/bin/sh
while [ "$1" != -i ]; do shift; done
file=${2#file:}
head -c $(($(cat "$file") * 64000)) /dev/zero
"#,
        ),
    }
}

/// Hears two people: the first ten seconds are one, the rest the other.
struct Heard(u64);

impl speakers::Diarizer for Heard {
    fn push(&mut self, samples: &[f32]) -> Result<(), String> {
        self.0 += samples.len() as u64 * 1000 / RATE;
        Ok(())
    }

    fn finish(&mut self) -> Result<Vec<Turn>, String> {
        let turn = |speaker, start_ms, end_ms| Turn {
            speaker,
            start_ms,
            end_ms,
        };
        Ok(vec![turn(4, 0, 10_000), turn(2, 10_000, self.0)])
    }
}

/// Tells the first ten seconds from the rest: they are the first two stretches asked about.
struct Voice(u32);

impl voices::Embedder for Voice {
    fn embed(&mut self, _: &[f32]) -> Result<Vec<f32>, String> {
        self.0 += 1;
        Ok(if self.0 <= 2 {
            vec![1., 0.]
        } else {
            vec![0., 1.]
        })
    }
}

struct Setup {
    rig: crate::service::tests::Rig,
    queue: Queue,
    /// Whether the diarization model is there.
    model: Arc<AtomicBool>,
}

impl Setup {
    fn new(name: &str) -> Self {
        let rig = rig(name, Duration::from_secs(60));
        let model = Arc::new(AtomicBool::new(false));
        let queue = Queue::new(
            rig.service.clone(),
            tools(&rig.directory),
            rig.directory.join("results"),
            {
                let model = model.clone();
                Box::new(move |_| {
                    if model.load(Ordering::SeqCst) {
                        Ok(Box::new(Heard(0)) as Box<dyn speakers::Diarizer>)
                    } else {
                        Err("модель не скачана".into())
                    }
                })
            },
            Voices {
                store: voices::Store::new(rig.directory.join("voices.json")),
                loader: Box::new(|_| Some(Box::new(Voice(0)) as Box<dyn voices::Embedder>)),
            },
            || {},
        );
        Self { rig, queue, model }
    }

    fn add(&self, name: &str, seconds: u64) -> u64 {
        let path = self.rig.directory.join(name);
        fs::write(&path, seconds.to_string()).unwrap();
        self.queue.add(path, None);
        self.queue.items().last().unwrap().id
    }

    fn wait(&self, id: u64, state: State) -> Item {
        let started = Instant::now();
        loop {
            let item = self.queue.items().into_iter().find(|i| i.id == id).unwrap();
            if item.state == state && (state != State::Done || item.folder.is_some()) {
                return item;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{:?} instead of {state:?}",
                item.state
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn split(&self) {
        let mut config = self.rig.service.config();
        config.file_speakers = true;
        self.rig.service.follow(&config, false);
    }

    fn dictate(&self, on: bool) {
        self.rig.service.follow(&self.rig.service.config(), on);
    }
}

#[test]
fn files_are_done_in_turn_and_the_source_is_left_alone() {
    let setup = Setup::new("turn");
    let first = setup.add("a.ogg", 45);
    let second = setup.add("a.mp3", 3);
    let done = setup.wait(first, State::Done);
    assert_eq!((done.done_ms, done.percent()), (45_000, Some(99)));
    // Every sample is heard once: the fake engine says how many it was given.
    let heard: u64 = done
        .phrases
        .iter()
        .flat_map(|p| p.text.split(' '))
        .map(|n| n.parse::<u64>().unwrap())
        .sum();
    assert_eq!(heard, 45 * RATE);
    let other = setup.wait(second, State::Done);
    assert_ne!(done.folder, other.folder);
    assert_eq!(
        fs::read_to_string(setup.rig.directory.join("a.ogg")).unwrap(),
        "45"
    );
}

#[test]
fn a_track_is_chosen_before_anything_is_recognized() {
    let setup = Setup::new("tracks");
    let id = setup.add("two.mkv", 2);
    let item = setup.wait(id, State::Choosing);
    assert_eq!(item.tracks.len(), 2);
    setup.queue.choose_track(id, 5);
    assert_eq!(setup.queue.items()[0].state, State::Choosing);
    setup.queue.choose_track(id, 1);
    assert_eq!(setup.wait(id, State::Done).track, 1);
}

#[test]
fn a_dictation_holds_a_long_file_and_a_cancelled_one_goes_on_later() {
    let setup = Setup::new("cancel");
    setup.dictate(true);
    let id = setup.add("long.wav", 3600);
    setup.wait(id, State::Running);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(setup.queue.items()[0].done_ms, 0);
    assert_eq!(setup.rig.loads.try_iter().count(), 0);
    setup.queue.cancel(id);
    setup.wait(id, State::Cancelled);
    setup.dictate(false);
    let next = setup.add("short.wav", 1);
    setup.wait(next, State::Done);
    setup.queue.retry(id);
    assert_eq!(setup.wait(id, State::Done).done_ms, 3_600_000);
}

#[test]
fn a_failed_file_is_retried_and_says_why() {
    let setup = Setup::new("retry");
    let id = setup.add("empty.wav", 0);
    let failed =
        |setup: &Setup| setup.wait(id, State::Failed(media::Error::Unreadable.message().into()));
    failed(&setup);
    fs::write(setup.rig.directory.join("empty.wav"), "2").unwrap();
    setup.queue.retry(id);
    assert_eq!(setup.wait(id, State::Done).done_ms, 2_000);
}

#[test]
fn without_the_model_the_text_is_kept_and_split_later() {
    let setup = Setup::new("unsplit");
    setup.split();
    let id = setup.add("a.ogg", 45);
    let done = setup.wait(id, State::Done);
    assert!(
        done.unsplit
            .as_deref()
            .unwrap()
            .contains("модель не скачана")
    );
    assert!(done.phrases.iter().all(|p| p.speaker.is_none()));
    let heard = done.phrases.clone();
    setup.model.store(true, Ordering::SeqCst);
    setup.queue.retry(id);
    let started = Instant::now();
    let split = loop {
        let item = setup.queue.items().remove(0);
        if item.state == State::Done && item.unsplit.is_none() {
            break item;
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    };
    // The same words and the same folder, now with speakers.
    assert_eq!(split.folder, done.folder);
    let words = |phrases: &[Phrase]| {
        phrases
            .iter()
            .map(|p| p.text.clone())
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(words(&split.phrases), words(&heard));
    assert!(split.phrases.iter().any(|p| p.speaker == Some(1)));
    assert!(split.phrases.iter().any(|p| p.speaker == Some(2)));
}

#[test]
fn speakers_are_named_merged_and_moved_in_the_saved_text() {
    let setup = Setup::new("names");
    setup.model.store(true, Ordering::SeqCst);
    setup.split();
    let id = setup.add("a.ogg", 45);
    let folder = setup.wait(id, State::Done).folder.unwrap();
    let saved = || fs::read_to_string(folder.join("transcript.txt")).unwrap();
    let item = || setup.queue.items().remove(0);
    setup.queue.rename(id, 1, "  Катя ");
    assert!(saved().starts_with("Катя: "), "{}", saved());
    assert!(saved().contains("Говорящий 2: "));
    setup.queue.assign(id, 0..1, 2);
    assert_eq!(item().phrases[0].speaker, Some(2));
    assert!(saved().starts_with("Говорящий 2: "), "{}", saved());
    setup.queue.rename(id, 2, "катя");
    assert!(item().phrases.iter().all(|p| p.speaker == Some(1)));
    assert!(!saved().contains("Говорящий"), "{}", saved());
}

#[test]
fn a_voice_is_kept_on_request_told_later_and_can_be_taken_back() {
    let setup = Setup::new("voices");
    setup.model.store(true, Ordering::SeqCst);
    setup.split();
    let first = setup.add("a.ogg", 45);
    setup.wait(first, State::Done);
    let kept = setup.rig.directory.join("voices.json");
    let item = |id| {
        setup
            .queue
            .items()
            .into_iter()
            .find(|i| i.id == id)
            .unwrap()
    };
    // Naming alone keeps nothing.
    setup.queue.rename(first, 1, "Катя");
    assert!(!kept.exists());
    assert!(item(first).can_remember(1));
    setup.queue.remember(first, 1);
    assert_eq!(setup.queue.voices(), ["Катя"]);
    assert_eq!(item(first).remembered, [1]);

    let second = setup.add("b.ogg", 45);
    let folder = setup.wait(second, State::Done).folder.unwrap();
    // Only suggested: no saved file says the name.
    assert_eq!(item(second).suggested, [(1, "Катя".to_owned())]);
    assert!(item(second).names.is_empty());
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
    for name in ["txt", "md", "srt", "json"] {
        let saved = read(&format!("transcript.{name}"));
        assert!(!saved.contains("Катя"), "{saved}");
    }
    assert!(!read("transcript.json").contains("1.0"));

    // Accepting names the whole file and leaves the voice as it was.
    let before = fs::read(&kept).unwrap();
    setup.queue.suggestion(second, 1, true);
    assert!(item(second).suggested.is_empty());
    assert!(read("transcript.txt").starts_with("Катя: "));
    assert_eq!(fs::read(&kept).unwrap(), before);

    let third = setup.add("c.ogg", 45);
    let other = setup.wait(third, State::Done).folder.unwrap();
    setup.queue.suggestion(third, 1, false);
    assert!(item(third).suggested.is_empty() && item(third).names.is_empty());
    let saved = fs::read_to_string(other.join("transcript.txt")).unwrap();
    assert!(!saved.contains("Катя"), "{saved}");
    assert_eq!(fs::read(&kept).unwrap(), before);

    // The saved result opens again, with its names to edit.
    setup.queue.add(folder.join("transcript.json"), None);
    let again = setup.queue.items().last().unwrap().id;
    let reopened = setup.wait(again, State::Done);
    assert_eq!(reopened.phrases, item(second).phrases);
    assert!(!reopened.can_remember(1));
    setup.queue.rename(again, 2, "Олег");
    assert!(
        fs::read_to_string(folder.join("transcript.txt"))
            .unwrap()
            .contains("Олег: ")
    );

    setup.queue.forget(None);
    assert!(setup.queue.voices().is_empty() && !kept.exists());
}
