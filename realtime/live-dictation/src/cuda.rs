//! The live GigaAM-v4 on an NVIDIA card. It needs an optional component in `cuda/` beside the
//! model directory, by default `~/.local/share/kwispr-live/cuda`:
//!
//! - `lib/`: the CUDA 13 build of ONNX Runtime 1.32.0 and the cuDNN 9 libraries;
//! - `model/`: the FP32 graphs, under the same names as the int8 model.
//!
//! CUDA 13 itself is the system's.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use speech_core::{
    Event, StreamingSession,
    device::{self, Choice, Class},
    remote::{self, Engine, LoadError, RemoteSession},
    wire,
};

use crate::config::Config;

const LIBRARIES: [&str; 4] = [
    "libonnxruntime.so",
    "libonnxruntime_providers_shared.so",
    "libonnxruntime_providers_cuda.so",
    "libcudnn.so.9",
];
const MODEL: [&str; 5] = [
    "gigaam-mobile.bin",
    "rnnt_dynamic_e2e_decoder.onnx",
    "rnnt_dynamic_e2e_joint.onnx",
    "rnnt_dynamic_stream_frontend.onnx",
    "rnnt_dynamic_stream_step.onnx",
];
const SYSTEM: [&str; 2] = ["libcudart.so.13", "libcublas.so.13"];
/// Where the NVIDIA driver describes its cards.
const DRIVER: &str = "/proc/driver/nvidia/gpus";

/// Why a card that was tried is not used, in the user's words.
pub const FAILED: &str = "CUDA не запустилась, подробности в журнале";

/// A live step takes milliseconds; a card that is silent this long is given up.
const HUNG: Duration = Duration::from_secs(10);

/// What the chosen device means for GigaAM-v4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cuda {
    /// The processor, as chosen.
    Off,
    /// A card was chosen and cannot be used: the processor, and why.
    Blocked(String),
    On(Target),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub card: device::Info,
    pub component: PathBuf,
}

/// Beside the model directory, so that a test configuration keeps its own.
pub fn component(config: &Config) -> PathBuf {
    config
        .model_directory
        .parent()
        .unwrap_or(Path::new("."))
        .join("cuda")
}

/// `GPU-C0BE…` and `c0be…` are the same card.
fn bare(uuid: &str) -> String {
    uuid.trim_start_matches("GPU-")
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// The cards of the NVIDIA driver, with their UUIDs as it writes them.
fn cards(driver: &Path) -> Vec<device::Info> {
    let Ok(entries) = std::fs::read_dir(driver) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("information")).ok()?;
            let field = |name: &str| {
                text.lines()
                    .find_map(|line| line.strip_prefix(name))
                    .map(|value| value.trim().to_owned())
            };
            Some(device::Info {
                class: Class::Card,
                pci: entry.file_name().to_string_lossy().to_ascii_lowercase(),
                uuid: field("GPU UUID:")?,
                free_mib: 0,
                total_mib: 0,
                name: field("Model:")?,
            })
        })
        .collect()
}

/// The driver's card that was saved: by UUID, wherever it sits, else by PCI address.
fn find<'a>(cards: &'a [device::Info], pci: &str, uuid: &str) -> Option<&'a device::Info> {
    if !uuid.is_empty() {
        cards.iter().find(|c| bare(&c.uuid) == bare(uuid))
    } else {
        cards.iter().find(|c| c.pci.eq_ignore_ascii_case(pci))
    }
}

fn missing_file(component: &Path) -> Option<String> {
    let libraries = LIBRARIES.iter().map(|name| format!("lib/{name}"));
    let model = MODEL.iter().map(|name| format!("model/{name}"));
    libraries
        .chain(model)
        .find(|file| !component.join(file).is_file())
}

fn loadable(library: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(library) else {
        return false;
    };
    // SAFETY: a NUL-terminated name; a handle that was opened is closed at once.
    unsafe {
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
        if !handle.is_null() {
            libc::dlclose(handle);
        }
        !handle.is_null()
    }
}

fn decide(
    choice: &Choice,
    component: PathBuf,
    cards: &[device::Info],
    system: impl Fn(&str) -> bool,
) -> Cuda {
    let Choice::Card { pci, uuid, name } = choice else {
        return Cuda::Off;
    };
    let Some(card) = find(cards, pci, uuid) else {
        return Cuda::Blocked(if name.contains("NVIDIA") {
            "драйвер NVIDIA не показывает выбранную карту".into()
        } else {
            "на видеокартах AMD и Intel он не работает, нужна NVIDIA".into()
        });
    };
    if let Some(file) = missing_file(&component) {
        return Cuda::Blocked(format!(
            "нет дополнения для NVIDIA, не хватает {}",
            component.join(file).display()
        ));
    }
    if let Some(library) = SYSTEM.iter().find(|l| !system(l)) {
        return Cuda::Blocked(format!("не установлена CUDA 13, нет {library}"));
    }
    Cuda::On(Target {
        card: card.clone(),
        component,
    })
}

pub fn plan(config: &Config) -> Cuda {
    decide(
        &Choice::parse(&config.compute),
        component(config),
        &cards(Path::new(DRIVER)),
        loadable,
    )
}

/// Starts the engine with the model on the card. `model_directory` is only logged.
pub fn load(
    engine: &Engine,
    target: &Target,
    model_directory: &Path,
) -> Result<Box<dyn StreamingSession>, LoadError> {
    log::info!(
        "starting CUDA on {} instead of {}",
        target.card.pci,
        model_directory.display()
    );
    let mut session = RemoteSession::load_gigaam(
        engine,
        &remote::Cuda {
            libraries: target.component.join("lib"),
            uuid: target.card.uuid.clone(),
        },
        &wire::LoadGigaam {
            directory: target
                .component
                .join("model")
                .to_string_lossy()
                .into_owned(),
            // The card does the work.
            threads: 1,
        },
    )?;
    session.set_reply_timeout(HUNG);
    session.device = Some(target.card.clone());
    log::info!("gigaam-v4 runs on {}", target.card.encode());
    Ok(Box::new(session))
}

struct Noted {
    session: Box<dyn StreamingSession>,
    note: Arc<str>,
}

impl StreamingSession for Noted {
    fn push(&mut self, samples: &[f32]) -> speech_core::Result<Vec<Event>> {
        self.session.push(samples)
    }
    fn finish(&mut self) -> speech_core::Result<Vec<Event>> {
        self.session.finish()
    }
    fn reset(&mut self) {
        self.session.reset();
    }
    fn live(&self) -> bool {
        self.session.live()
    }
    fn note(&self) -> Option<&str> {
        Some(&self.note)
    }
}

/// `session`, saying why it is not on the chosen card.
pub fn noted(session: Box<dyn StreamingSession>, note: &str) -> Box<dyn StreamingSession> {
    Box::new(Noted {
        session,
        note: note.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kwispr-cuda-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn driver(dir: &Path) -> Vec<device::Info> {
        for (pci, uuid) in [("0000:01:00.0", "aaaa-01"), ("0000:02:00.0", "bbbb-02")] {
            std::fs::create_dir_all(dir.join(pci)).unwrap();
            std::fs::write(
                dir.join(pci).join("information"),
                format!("Model: \t\t NVIDIA RTX\nGPU UUID: \t GPU-{uuid}\n"),
            )
            .unwrap();
        }
        cards(dir)
    }

    fn saved(pci: &str, uuid: &str, name: &str) -> Choice {
        Choice::Card {
            pci: pci.into(),
            uuid: uuid.into(),
            name: name.into(),
        }
    }

    #[test]
    fn only_a_chosen_nvidia_card_with_everything_in_place_takes_the_model() {
        let dir = scratch("plan");
        let cards = driver(&dir.join("gpus"));
        let component = dir.join("cuda");
        let all = |_: &str| true;
        let second = saved("0000:01:00.0", "BBBB02", "NVIDIA RTX");
        for choice in [Choice::Auto, Choice::Processor] {
            assert_eq!(decide(&choice, component.clone(), &cards, all), Cuda::Off);
        }
        let amd = saved("0000:0c:00.0", "cc", "AMD Radeon");
        for (choice, said) in [(&amd, "нужна NVIDIA"), (&second, "не хватает")] {
            match decide(choice, component.clone(), &cards, all) {
                Cuda::Blocked(why) => assert!(why.contains(said), "{why}"),
                other => panic!("{other:?}"),
            }
        }
        for file in LIBRARIES
            .map(|f| format!("lib/{f}"))
            .into_iter()
            .chain(MODEL.map(|f| format!("model/{f}")))
        {
            let path = component.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert!(matches!(
            decide(&second, component.clone(), &cards, |_| false),
            Cuda::Blocked(why) if why.contains("CUDA 13")
        ));
        // By UUID, although the saved slot now holds another card.
        match decide(&second, component.clone(), &cards, all) {
            Cuda::On(target) => assert_eq!(target.card.pci, "0000:02:00.0"),
            other => panic!("{other:?}"),
        }
        // Without a UUID, by the slot.
        match decide(
            &saved("0000:02:00.0", "", "NVIDIA RTX"),
            component,
            &cards,
            all,
        ) {
            Cuda::On(target) => assert_eq!(target.card.uuid, "GPU-bbbb-02"),
            other => panic!("{other:?}"),
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
