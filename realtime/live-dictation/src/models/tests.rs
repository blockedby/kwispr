//! Downloads against a local HTTP server, installation and what `kwispr-models.py` sees.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use sha2::{Digest as _, Sha256};

use super::{
    Library, Report, Status,
    catalog::{Catalog, Group, Kind, Model, Part},
    download::{Downloads, Progress, Settings},
    store::{Presence, Store, hex, kde_models},
};

/// The `Range` of every request.
type Ranges = Arc<Mutex<Vec<Option<(usize, usize)>>>>;

/// What the server does with a request.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    /// Sends this many bytes of the body and hangs up.
    Cut(usize),
    /// Sends this many bytes and then nothing.
    Stall(usize),
    IgnoreRange,
    Status(u16),
}

struct Server {
    url: String,
    /// Used up one per request; `Normal` afterwards.
    script: Arc<Mutex<Vec<Mode>>>,
    ranges: Ranges,
}

fn serve(body: Vec<u8>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let script: Arc<Mutex<Vec<Mode>>> = Arc::default();
    let ranges: Ranges = Arc::default();
    let (modes, seen) = (script.clone(), ranges.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let body = body.clone();
            let (modes, seen) = (modes.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range = None;
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = value.trim().split_once('-').unwrap();
                        range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                    }
                    line.clear();
                }
                seen.lock().unwrap().push(range);
                let mode = {
                    let mut modes = modes.lock().unwrap();
                    if modes.is_empty() {
                        Mode::Normal
                    } else {
                        modes.remove(0)
                    }
                };
                if let Mode::Status(code) = mode {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {code} no\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    return;
                }
                let (status, slice) = match range.filter(|_| mode != Mode::IgnoreRange) {
                    Some((a, _)) if a >= body.len() => ("416 Range Not Satisfiable", &body[0..0]),
                    Some((a, b)) => ("206 Partial Content", &body[a..(b + 1).min(body.len())]),
                    None => ("200 OK", &body[..]),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                match mode {
                    Mode::Cut(n) => {
                        let _ = stream.write_all(&slice[..n.min(slice.len())]);
                    }
                    Mode::Stall(n) => {
                        let _ = stream.write_all(&slice[..n.min(slice.len())]);
                        std::thread::sleep(Duration::from_secs(20));
                    }
                    _ => {
                        let _ = stream.write_all(slice);
                    }
                }
            });
        }
    });
    Server {
        url,
        script,
        ranges,
    }
}

fn temporary() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "kwispr-models-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn bytes(count: usize, seed: u8) -> Vec<u8> {
    (0..count)
        .map(|i| (i.wrapping_mul(31) / 7) as u8 ^ seed)
        .collect()
}

fn part(name: &str, content: &[u8]) -> Part {
    Part {
        name: name.into(),
        size: content.len() as u64,
        sha256: sha(content),
        offset: None,
        stored: None,
        deflate: false,
    }
}

fn model(kind: Kind, url: &str, parts: Vec<Part>) -> Model {
    Model {
        id: "test-model".into(),
        name: "Test".into(),
        group: Group::Main,
        live: false,
        kind,
        description: String::new(),
        languages: String::new(),
        language: String::new(),
        memory_mib: 0,
        revision: String::new(),
        urls: vec![url.into()],
        parts,
    }
}

fn store(root: &Path) -> Store {
    Store::new(
        root.join("gigaam"),
        root.join("models"),
        root.join("verified.json"),
    )
}

fn settings() -> Settings {
    Settings {
        stall: Duration::from_millis(600),
        attempts: 3,
        pause_between: Duration::from_millis(20),
        agent: Some(
            ureq::Agent::config_builder()
                .proxy(None)
                .http_status_as_error(false)
                .build()
                .into(),
        ),
        ..Settings::default()
    }
}

struct Run {
    downloads: Downloads,
    reports: mpsc::Receiver<Progress>,
}

impl Run {
    fn new(store: &Store, settings: Settings) -> Self {
        let (sender, reports) = mpsc::channel();
        let downloads = Downloads::spawn(store.clone(), settings, move |_, p| {
            let _ = sender.send(p);
        });
        Self { downloads, reports }
    }

    /// Everything up to the report that ends a download.
    fn end(&self) -> (Vec<Progress>, Progress) {
        let mut before = Vec::new();
        loop {
            let report = self.reports.recv_timeout(Duration::from_secs(10)).unwrap();
            if matches!(
                report,
                Progress::Done | Progress::Paused | Progress::Cancelled | Progress::Failed(_)
            ) {
                return (before, report);
            }
            before.push(report);
        }
    }
}

#[test]
fn a_file_is_installed_with_its_description() {
    let root = temporary();
    let content = bytes(300_000, 1);
    let server = serve(content.clone());
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(&store, settings());
    assert!(run.downloads.start(&model));
    assert_eq!(run.end().1, Progress::Done);
    assert_eq!(std::fs::read(root.join("models/m.gguf")).unwrap(), content);
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("models/m.gguf.kwispr-model.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["artifact_sha256"], sha(&content));
    assert_eq!(manifest["model_id"], "test-model");
    assert!(!root.join("models/.partial").exists());
    assert_eq!(store.presence(&model), Presence::Installed);
}

#[test]
fn a_broken_connection_is_continued_by_range() {
    let root = temporary();
    let content = bytes(500_000, 2);
    let server = serve(content.clone());
    server
        .script
        .lock()
        .unwrap()
        .extend([Mode::Cut(100_000), Mode::Stall(50_000)]);
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(&store, settings());
    run.downloads.start(&model);
    assert_eq!(run.end().1, Progress::Done);
    let ranges = server.ranges.lock().unwrap().clone();
    assert_eq!(
        ranges,
        [
            Some((0, 499_999)),
            Some((100_000, 499_999)),
            Some((150_000, 499_999))
        ]
    );
    assert_eq!(std::fs::read(root.join("models/m.gguf")).unwrap(), content);
}

#[test]
fn a_part_file_survives_a_restart_and_a_server_without_ranges() {
    let root = temporary();
    let content = bytes(200_000, 3);
    let server = serve(content.clone());
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    std::fs::create_dir_all(store.staging(&model)).unwrap();
    let partial = store.partial_path(&model, &model.parts[0]);
    std::fs::write(&partial, &content[..70_000]).unwrap();
    assert_eq!(store.partial(&model), 70_000);
    let run = Run::new(&store, settings());
    run.downloads.start(&model);
    assert_eq!(run.end().1, Progress::Done);
    assert_eq!(server.ranges.lock().unwrap()[..], [Some((70_000, 199_999))]);
    // Everything again from a server that ignores the range: not appended.
    store.delete(&model).unwrap();
    std::fs::create_dir_all(store.staging(&model)).unwrap();
    std::fs::write(&partial, &content[..70_000]).unwrap();
    server.script.lock().unwrap().push(Mode::IgnoreRange);
    run.downloads.start(&model);
    assert_eq!(run.end().1, Progress::Done);
    assert_eq!(std::fs::read(root.join("models/m.gguf")).unwrap(), content);
}

#[test]
fn a_bad_checksum_installs_nothing() {
    let root = temporary();
    let content = bytes(100_000, 4);
    let server = serve(bytes(100_000, 5));
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(&store, settings());
    run.downloads.start(&model);
    let (_, end) = run.end();
    assert!(
        matches!(&end, Progress::Failed(m) if m.contains("контрольная сумма")),
        "{end:?}"
    );
    assert!(!root.join("models/m.gguf").exists());
    assert_eq!(store.partial(&model), 0);
}

#[test]
fn no_space_is_said_before_anything_is_fetched() {
    let root = temporary();
    let content = bytes(100_000, 6);
    let server = serve(content.clone());
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(
        &store,
        Settings {
            free: |_| Some(1_000),
            ..settings()
        },
    );
    run.downloads.start(&model);
    let (_, end) = run.end();
    assert!(
        matches!(&end, Progress::Failed(m) if m.contains("Мало места")),
        "{end:?}"
    );
    assert!(server.ranges.lock().unwrap().is_empty());
}

#[test]
fn server_errors_and_no_connection_are_words_for_the_user() {
    let root = temporary();
    let content = bytes(10, 7);
    let server = serve(content.clone());
    server.script.lock().unwrap().extend([Mode::Status(404); 8]);
    let store = store(&root);
    let mut broken = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(&store, settings());
    run.downloads.start(&broken);
    let (_, end) = run.end();
    assert!(
        matches!(&end, Progress::Failed(m) if m.contains("404")),
        "{end:?}"
    );
    broken.urls = vec!["http://127.0.0.1:1/none".into()];
    run.downloads.start(&broken);
    let (_, end) = run.end();
    assert!(
        matches!(&end, Progress::Failed(m) if m.contains("Нет связи")),
        "{end:?}"
    );
    // A second mirror takes over.
    server.script.lock().unwrap().clear();
    broken.urls.push(server.url.clone());
    run.downloads.start(&broken);
    assert_eq!(run.end().1, Progress::Done);
}

#[test]
fn pause_keeps_the_part_cancel_drops_it_and_the_queue_goes_on() {
    let root = temporary();
    let content = bytes(400_000, 8);
    let server = serve(content.clone());
    let store = store(&root);
    let first = model(Kind::Gguf, &server.url, vec![part("a.gguf", &content)]);
    let mut second = model(Kind::Gguf, &server.url, vec![part("b.gguf", &content)]);
    second.id = "second".into();
    server.script.lock().unwrap().push(Mode::Stall(120_000));
    let patient = Settings {
        stall: Duration::from_secs(30),
        ..settings()
    };
    let run = Run::new(&store, patient);
    run.downloads.start(&first);
    let wait = || {
        while store.partial(&first) < 120_000 {
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait();
    assert!(run.downloads.start(&second));
    assert!(!run.downloads.start(&second));
    assert!(!run.downloads.pause(&first));
    assert_eq!(run.end().1, Progress::Paused);
    assert_eq!(store.partial(&first), 120_000);
    assert_eq!(run.end().1, Progress::Done);
    assert!(root.join("models/b.gguf").is_file());

    server.script.lock().unwrap().push(Mode::Stall(10_000));
    run.downloads.start(&first);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!run.downloads.cancel(&first));
    assert_eq!(run.end().1, Progress::Cancelled);
    assert_eq!(store.partial(&first), 0);
    assert!(!root.join("models/a.gguf").exists());
    // Cancelled while paused: the part goes at once.
    std::fs::create_dir_all(store.staging(&first)).unwrap();
    std::fs::write(store.partial_path(&first, &first.parts[0]), b"123").unwrap();
    assert!(run.downloads.cancel(&first));
    assert_eq!(store.partial(&first), 0);
}

/// A zip local header followed by the entry, as inside an APK.
fn entry(archive: &mut Vec<u8>, name: &str, stored: &[u8], extra: usize) -> u64 {
    let at = archive.len() as u64;
    archive.extend(b"PK\x03\x04");
    archive.extend([0; 22]);
    archive.extend((name.len() as u16).to_le_bytes());
    archive.extend((extra as u16).to_le_bytes());
    archive.extend(name.as_bytes());
    archive.extend(vec![0; extra]);
    archive.extend(stored);
    at
}

#[test]
fn entries_are_taken_out_of_a_zip_by_ranges() {
    let root = temporary();
    let (small, large) = (bytes(5_000, 9), bytes(150_000, 10));
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&small).unwrap();
    let deflated = encoder.finish().unwrap();
    let mut archive = bytes(1234, 0);
    let first = entry(&mut archive, "assets/small.bin", &deflated, 0);
    let second = entry(&mut archive, "assets/large.onnx", &large, 9);
    archive.extend(bytes(999, 1));
    let server = serve(archive);
    let mut parts = vec![part("small.bin", &small), part("large.onnx", &large)];
    parts[0].offset = Some(first);
    parts[0].stored = Some(deflated.len() as u64);
    parts[0].deflate = true;
    parts[1].offset = Some(second);
    let model = model(Kind::Gigaam, &server.url, parts);
    let store = store(&root);
    server
        .script
        .lock()
        .unwrap()
        // Header, data; header, data cut short.
        .extend([Mode::Normal, Mode::Normal, Mode::Normal, Mode::Cut(60_000)]);
    let run = Run::new(&store, settings());
    run.downloads.start(&model);
    assert_eq!(run.end().1, Progress::Done);
    assert_eq!(std::fs::read(root.join("gigaam/small.bin")).unwrap(), small);
    assert_eq!(
        std::fs::read(root.join("gigaam/large.onnx")).unwrap(),
        large
    );
    assert!(!root.join(".model-partial").exists());
    // Never more than the entries themselves and their headers.
    let asked: Vec<_> = server
        .ranges
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .copied()
        .collect();
    let data = second as usize + 30 + "assets/large.onnx".len() + 9;
    assert_eq!(asked.last(), Some(&(data + 60_000, data + large.len() - 1)));
}

#[test]
fn files_already_there_are_hashed_once_and_left_alone() {
    let root = temporary();
    let content = bytes(1000, 11);
    let store = store(&root);
    let model = model(Kind::Gguf, "http://x/", vec![part("m.gguf", &content)]);
    assert_eq!(store.presence(&model), Presence::Absent);
    std::fs::create_dir_all(&store.models).unwrap();
    std::fs::write(store.models.join("m.gguf"), &content).unwrap();
    assert_eq!(store.presence(&model), Presence::Unchecked);
    assert_eq!(store.verify(&model), Presence::Installed);
    // Remembered over a restart.
    let again = self::store(&root);
    assert_eq!(again.presence(&model), Presence::Installed);
    assert!(!store.models.join("m.gguf.kwispr-model.json").exists());
    std::fs::write(store.models.join("m.gguf"), bytes(1000, 12)).unwrap();
    assert_eq!(again.presence(&model), Presence::Unchecked);
    assert_eq!(again.verify(&model), Presence::Foreign);
    std::fs::write(store.models.join("m.gguf"), b"short").unwrap();
    assert_eq!(again.presence(&model), Presence::Foreign);
}

#[test]
fn the_library_follows_disk_and_downloads() {
    let root = temporary();
    let content = bytes(60_000, 13);
    let server = serve(content.clone());
    let store = store(&root);
    let catalog = Catalog {
        models: vec![model(
            Kind::Gguf,
            &server.url,
            vec![part("m.gguf", &content)],
        )],
        helpers: Vec::new(),
    };
    let (sender, reports) = mpsc::channel();
    let mut library = Library::new(catalog, store.clone(), settings(), move |r| {
        let _ = sender.send(r);
    });
    assert_eq!(library.status("test-model"), Some(&Status::Absent));
    assert!(library.startup("test-model").is_none());
    library.download("test-model");
    assert_eq!(library.status("test-model"), Some(&Status::Queued));
    let apply_until = |library: &mut Library, wanted: Status| {
        while library.status("test-model") != Some(&wanted) {
            let report: Report = reports.recv_timeout(Duration::from_secs(10)).unwrap();
            library.apply(report);
        }
    };
    apply_until(&mut library, Status::Installed);
    assert_eq!(library.startup("gone").map(|m| m.id.as_str()), None);
    assert!(library.startup("test-model").is_some());
    library.delete("test-model").unwrap();
    assert_eq!(library.status("test-model"), Some(&Status::Absent));
    assert!(std::fs::read_dir(&store.models).unwrap().next().is_none());
}

#[test]
fn only_the_two_model_keys_of_kde_whisper_are_read() {
    let root = temporary();
    let path = root.join("config.env");
    std::fs::write(
        &path,
        "KWISPR_API_KEY=secret\nexport KWISPR_MODEL=\"Qwen3-ASR-1.7B\"\n\
         KWISPR_MEETING_MODEL=whisper-large-v3-turbo # local\nKWISPR_MODEL_DIR=/x\n",
    )
    .unwrap();
    assert_eq!(
        kde_models(&path),
        ["qwen3-asr-1.7b", "whisper-large-v3-turbo"]
    );
    assert!(kde_models(&root.join("none")).is_empty());
}

/// The script of the KDE side must see what we install, and the other way round.
#[test]
fn kwispr_models_py_lists_and_verifies_our_install() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../kwispr-models.py");
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: no python3 here");
        return;
    }
    let root = temporary();
    let content = bytes(80_000, 14);
    let server = serve(content.clone());
    let store = store(&root);
    let model = model(Kind::Gguf, &server.url, vec![part("m.gguf", &content)]);
    let run = Run::new(&store, settings());
    run.downloads.start(&model);
    assert_eq!(run.end().1, Progress::Done);
    let catalog = serde_json::json!({
        "catalog_version": 2,
        "models": [{
            "id": "owner/test", "slug": "test-model", "name": "Test",
            "revision": "0123456789012345678901234567890123456789",
            "default_quant": "Q8_0",
            "files": [{"filename": "m.gguf", "quant": "Q8_0",
                       "size_bytes": content.len(), "sha256": sha(&content)}],
        }],
    });
    let path = root.join("catalog.json");
    std::fs::write(&path, catalog.to_string()).unwrap();
    for (command, expected) in [
        ("list", "test-model\tinstalled"),
        ("verify", "test-model: ok"),
    ] {
        let output = Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg("--catalog")
            .arg(&path)
            .arg("--model-dir")
            .arg(&store.models)
            .arg(command)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && said.contains(expected), "{said}");
    }
}
