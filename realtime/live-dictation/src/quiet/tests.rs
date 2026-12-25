use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use super::*;

const SPEAKERS: &str = "speakers";
const SOON: [Duration; 2] = [Duration::from_millis(30); 2];

#[derive(Default)]
struct State {
    /// The first one is the default.
    outputs: Vec<(String, Volumes)>,
    silent: bool,
    set: Vec<Volumes>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn new(volumes: &[u32]) -> Self {
        let fake = Self::default();
        fake.plug(volumes);
        fake
    }

    fn plug(&self, volumes: &[u32]) {
        let mut state = self.0.lock().unwrap();
        state.outputs = vec![(SPEAKERS.into(), volumes.to_vec())];
    }

    fn now(&self) -> Volumes {
        self.0.lock().unwrap().outputs[0].1.clone()
    }

    fn wait(&self, volumes: &[u32]) {
        let started = Instant::now();
        while self.now() != volumes {
            assert!(started.elapsed().as_secs() < 5, "{:?}", self.now());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Mixer for Fake {
    fn playing(&self) -> Option<(String, Volumes)> {
        let state = self.0.lock().unwrap();
        state.outputs.first().cloned().filter(|_| !state.silent)
    }

    fn volumes(&self, output: &str) -> Option<Volumes> {
        let state = self.0.lock().unwrap();
        let found = state.outputs.iter().find(|o| o.0 == output)?;
        Some(found.1.clone())
    }

    fn set(&self, output: &str, volumes: &Volumes) {
        let mut state = self.0.lock().unwrap();
        state.set.push(volumes.clone());
        if let Some(found) = state.outputs.iter_mut().find(|o| o.0 == output) {
            found.1.clone_from(volumes);
        }
    }
}

/// A state file of its own, gone with the test.
struct Place(PathBuf);

impl Place {
    fn new(test: &str) -> Self {
        let name = format!("kwispr-quiet-{}-{test}", std::process::id());
        Self(std::env::temp_dir().join(name).join("quiet.json"))
    }

    fn quiet(&self, fake: &Fake) -> Quiet {
        Quiet::with(fake.clone(), self.0.clone(), &SOON)
    }

    fn wait_empty(&self) {
        let started = Instant::now();
        while self.0.exists() {
            assert!(started.elapsed().as_secs() < 5);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

#[test]
fn the_volume_goes_down_at_once_and_comes_back_in_steps() {
    let (fake, place) = (Fake::new(&[20_000, 10_000]), Place::new("steps"));
    let quiet = place.quiet(&fake);
    quiet.lower(70);
    fake.wait(&[6_000, 3_000]);
    assert!(place.0.exists());
    quiet.raise();
    fake.wait(&[20_000, 10_000]);
    place.wait_empty();
    let set = fake.0.lock().unwrap().set.clone();
    assert_eq!(set.len() as u32, 1 + STEPS);
    assert!(set[1..].is_sorted());
    // A second one with nothing lowered touches nothing.
    quiet.raise();
    drop(quiet);
    assert_eq!(fake.now(), [20_000, 10_000]);
}

#[test]
fn nothing_is_touched_at_zero_or_in_silence() {
    let (fake, place) = (Fake::new(&[20_000]), Place::new("nothing"));
    let mut quiet = place.quiet(&fake);
    quiet.lower(0);
    quiet.raise();
    fake.0.lock().unwrap().silent = true;
    quiet.lower(50);
    quiet.raise();
    quiet.finish();
    assert!(fake.0.lock().unwrap().set.is_empty());
}

#[test]
fn a_volume_the_user_has_changed_stays() {
    let (fake, place) = (Fake::new(&[20_000]), Place::new("user"));
    let quiet = place.quiet(&fake);
    quiet.lower(50);
    fake.wait(&[10_000]);
    fake.plug(&[15_000]);
    quiet.raise();
    place.wait_empty();
    assert_eq!(fake.now(), [15_000]);
}

#[test]
fn the_next_dictation_during_the_ramp_remembers_the_first_volume() {
    let (fake, place) = (Fake::new(&[60_000]), Place::new("again"));
    let quiet = place.quiet(&fake);
    quiet.lower(100);
    fake.wait(&[0]);
    quiet.raise();
    quiet.lower(50);
    fake.wait(&[30_000]);
    quiet.raise();
    fake.wait(&[60_000]);
}

#[test]
fn an_output_that_was_away_gets_its_volume_when_it_is_back() {
    let (fake, place) = (Fake::new(&[20_000]), Place::new("away"));
    let quiet = place.quiet(&fake);
    quiet.lower(50);
    fake.wait(&[10_000]);
    // A headset in its call profile: gone, then there with another volume, then itself.
    let headset = std::mem::take(&mut fake.0.lock().unwrap().outputs);
    quiet.raise();
    std::thread::sleep(Duration::from_millis(15));
    fake.plug(&[40_000]);
    std::thread::sleep(Duration::from_millis(25));
    fake.0.lock().unwrap().outputs = headset;
    fake.wait(&[20_000]);
    place.wait_empty();
}

#[test]
fn quitting_and_a_killed_copy_leave_the_volume_as_it_was() {
    let (fake, place) = (Fake::new(&[20_000]), Place::new("quit"));
    let mut quiet = place.quiet(&fake);
    quiet.lower(50);
    quiet.finish();
    assert_eq!(fake.now(), [20_000]);
    assert!(!place.0.exists());

    fake.plug(&[10_000]);
    let left = Lowered {
        output: SPEAKERS.into(),
        before: vec![20_000],
        after: vec![10_000],
    };
    std::fs::create_dir_all(place.0.parent().unwrap()).unwrap();
    std::fs::write(&place.0, serde_json::to_vec(&[left]).unwrap()).unwrap();
    let _quiet = place.quiet(&fake);
    fake.wait(&[20_000]);
    place.wait_empty();
}

#[test]
fn volumes_keep_the_order_of_the_channels() {
    let sink = r#"{"name":"a","state":"RUNNING","mute":false,
        "channel_map":"front-right,front-left","volume":{
        "front-left":{"value":1,"value_percent":"0%","db":"-inf dB"},
        "front-right":{"value":2,"value_percent":"0%","db":"-inf dB"}}}"#;
    let sink: Sink = serde_json::from_str(sink).unwrap();
    assert_eq!(sink.volumes(), Some(vec![2, 1]));
}
