use std::{path::PathBuf, sync::mpsc};

use speech_core::{SegmentId, Transcript};

use super::*;
use crate::models::catalog::DEFAULT;

/// Says how many samples it was given, one final per run.
pub struct Fake {
    heard: usize,
    live: bool,
}

impl StreamingSession for Fake {
    fn push(&mut self, samples: &[f32]) -> speech_core::Result<Vec<Event>> {
        self.heard += samples.len();
        Ok(Vec::new())
    }
    fn finish(&mut self) -> speech_core::Result<Vec<Event>> {
        Ok(vec![Event::Final(Transcript {
            segment: SegmentId {
                generation: 1,
                index: 0,
            },
            start_ms: 0,
            end_ms: 0,
            text: self.heard.to_string(),
            stable_len: 0,
            words: Vec::new(),
        })])
    }
    fn reset(&mut self) {
        self.heard = 0;
    }
    fn live(&self) -> bool {
        self.live
    }
}

pub struct Rig {
    pub service: Service,
    pub loads: mpsc::Receiver<Spec>,
    pub directory: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// A service with the live GigaAM-v4 "installed" as empty files and a fake engine.
pub fn rig(name: &str, idle: Duration) -> Rig {
    let directory =
        std::env::temp_dir().join(format!("kwispr-service-{}-{name}", std::process::id()));
    let catalog = Catalog::bundled();
    let config = Config {
        model_directory: directory.join("model"),
        models_directory: directory.join("models"),
        ..Config::default()
    };
    std::fs::create_dir_all(&config.model_directory).unwrap();
    for part in &catalog.get(crate::models::catalog::DEFAULT).unwrap().parts {
        std::fs::write(config.model_directory.join(&part.name), "").unwrap();
    }
    let (sender, loads) = mpsc::channel();
    let load: Loader = Arc::new(move |spec: &Spec| {
        let _ = sender.send(spec.clone());
        let live = matches!(spec.source, Source::Gigaam(..));
        Ok(Box::new(Fake { heard: 0, live }) as Box<dyn StreamingSession>)
    });
    Rig {
        service: Service::with_idle(config, catalog, load, idle),
        loads,
        directory,
    }
}

fn request(samples: usize, model: Option<&str>) -> Request {
    Request {
        samples: vec![0.0; samples],
        model: model.map(str::to_owned),
        language: None,
    }
}

fn ask(service: &Service, request: Request) -> Result<Transcription, Error> {
    service.admit()?.transcribe(request)
}

#[test]
fn the_default_model_hears_the_whole_recording_and_is_kept() {
    let rig = rig("default", IDLE);
    for name in [None, Some("whisper-1")] {
        let heard = ask(&rig.service, request(PIECE * 3 + 7, name)).unwrap();
        assert_eq!(heard.text, (PIECE * 3 + 7).to_string());
        assert_eq!(heard.model, "gigaam-v4");
    }
    assert_eq!(rig.loads.try_iter().count(), 1);
}

#[test]
fn an_unknown_or_absent_model_is_refused_and_nothing_loads() {
    let rig = rig("refused", IDLE);
    assert_eq!(
        ask(&rig.service, request(10, Some("nope"))),
        Err(Error::UnknownModel("nope".into()))
    );
    assert_eq!(
        ask(&rig.service, request(10, Some(REFINER))),
        Err(Error::NotInstalled(REFINER.into()))
    );
    let german = Request {
        language: Some("de".into()),
        ..request(10, None)
    };
    assert!(matches!(ask(&rig.service, german), Err(Error::Language(_))));
    assert_eq!(rig.loads.try_iter().count(), 0);
    let ids: Vec<_> = rig.service.models().into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["gigaam-v4"]);
}

#[test]
fn the_queue_has_a_limit() {
    let rig = rig("queue", IDLE);
    let places: Vec<_> = (0..PLACES).map(|_| rig.service.admit().unwrap()).collect();
    assert!(matches!(rig.service.admit(), Err(Error::Busy)));
    drop(places);
    assert!(rig.service.admit().is_ok());
}

#[test]
fn a_dictation_goes_first_and_an_idle_model_is_unloaded() {
    let rig = rig("dictation", Duration::from_millis(100));
    let config = rig.service.settings().0;
    rig.service.follow(&config, true);
    let service = rig.service.clone();
    let asked = std::thread::spawn(move || ask(&service, request(10, None)));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!asked.is_finished());
    assert_eq!(rig.loads.try_iter().count(), 0);
    rig.service.follow(&config, false);
    assert!(asked.join().unwrap().is_ok());
    std::thread::sleep(Duration::from_millis(600));
    ask(&rig.service, request(10, None)).unwrap();
    assert_eq!(rig.loads.try_iter().count(), 2);
}

#[test]
fn gigaam_v4_knows_english_and_v3_does_not() {
    assert!(gigaam_speaks("gigaam-v4", "en"));
    assert!(gigaam_speaks("gigaam-v4-e2e-rnnt", "en-US"));
    assert!(gigaam_speaks("gigaam-v3-e2e-ctc", "ru-RU"));
    assert!(!gigaam_speaks("gigaam-v3-e2e-ctc", "en"));
    assert!(!gigaam_speaks("gigaam-v4", "de"));
}

fn chosen(rig: &Rig, url: &str, enabled: bool) {
    let mut config = rig.service.settings().0;
    config.remote.enabled = enabled;
    config.remote.url = url.into();
    rig.service.follow(&config, false);
}

#[test]
fn the_api_hears_other_programs_only_when_it_is_the_users_choice() {
    use crate::remote::tests::{OK, server};

    let api = server(&[OK]);
    let rig = rig("api", IDLE);
    let ids = |rig: &Rig| rig.service.ids();

    // A local model is chosen: nothing goes out unless a request names the API.
    chosen(&rig, &api.url, false);
    for model in [None, Some("whisper-1"), Some(DEFAULT)] {
        let done = ask(&rig.service, request(16_000, model)).unwrap();
        assert_eq!(done.model, DEFAULT);
    }
    assert_eq!(api.count(), 0);
    assert_eq!(ids(&rig), [DEFAULT]);
    let done = ask(&rig.service, request(16_000, Some("api"))).unwrap();
    assert_eq!(
        (done.model.as_str(), done.text.as_str()),
        ("api", "Привет, мир.")
    );
    assert_eq!(api.count(), 1);

    // «Через API» is chosen: it is the default, and a named local model stays local.
    chosen(&rig, &api.url, true);
    assert_eq!(ids(&rig), ["api", DEFAULT]);
    for model in [None, Some("default")] {
        assert_eq!(
            ask(&rig.service, request(16_000, model)).unwrap().model,
            "api"
        );
    }
    assert_eq!(api.count(), 3);
    let done = ask(&rig.service, request(16_000, Some(DEFAULT))).unwrap();
    assert_eq!((done.model.as_str(), api.count()), (DEFAULT, 3));

    // Files are recognized on this computer all the same, and say so.
    assert_eq!(rig.service.choose(None, None).unwrap().id, DEFAULT);
    assert_ne!(rig.service.local(), rig.service.answers());
}

#[test]
fn an_api_nobody_set_up_is_not_a_model() {
    let rig = rig("no-api", IDLE);
    let error = ask(&rig.service, request(16_000, Some("api"))).unwrap_err();
    assert_eq!(error, Error::UnknownModel("api".into()));
}
