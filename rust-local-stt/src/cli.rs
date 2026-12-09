use std::{collections::HashMap, env};

pub const HELP: &str = "\
Usage: kwispr-local-stt [OPTIONS]

Start the local speech-to-text HTTP server.

Options:
  -h, --help                 Print this help and exit
  -V, --version              Print the package version and exit
  --host IP                  Bind address (default: 127.0.0.1)
  --port PORT                Bind port (default: 19650)
  --catalog PATH             Model catalog (default: models/local-stt-catalog.json)
  --compute-device DEVICE    auto, cpu, igpu, or gpu (default: auto)
  --vad-enabled BOOL         Enable voice activity detection (default: false)
  --vad-provider PROVIDER    energy (rms) or silero (silero-onnx) (default: energy)
  --vad-model PATH           Silero ONNX model path (required for enabled Silero VAD)
  --vad-threshold FLOAT      VAD threshold (default: 0.01 energy, 0.3 Silero)
  --vad-frame-ms MS          VAD frame length (default: 30)
  --vad-min-speech-ms MS     Minimum speech duration (default: 150)
  --vad-padding-ms MS        VAD padding (default: 120)

Environment variables (command-line options take precedence where applicable):
  KWISPR_LOCAL_STT_DEVICE     Fallback for --compute-device
  KWISPR_VAD_ENABLED          Fallback for --vad-enabled
  KWISPR_VAD_PROVIDER         Fallback for --vad-provider
  KWISPR_VAD_MODEL            Fallback for --vad-model
  KWISPR_VAD_THRESHOLD        Fallback for --vad-threshold
  KWISPR_VAD_FRAME_MS         Fallback for --vad-frame-ms
  KWISPR_VAD_MIN_SPEECH_MS    Fallback for --vad-min-speech-ms
  KWISPR_VAD_PADDING_MS       Fallback for --vad-padding-ms
  KWISPR_MODEL_DIR            Model directory (default: $HOME/.local/share/kwispr/models)
  HOME                       Base for default model directory (current directory if unset)
  KWISPR_MAX_UPLOAD_BYTES     Maximum upload size (default: 268435456)
  KWISPR_FFMPEG_TIMEOUT_SECONDS  Audio decode timeout (default: 30)
";

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Serve(Args),
    Help,
    Version,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args(HashMap<String, String>);

impl Args {
    pub fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }

    pub fn env_or_arg(&self, name: &str, var: &str) -> Option<String> {
        self.get(name).or_else(|| env::var(var).ok())
    }
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Action, String> {
    let mut args = args.into_iter();
    let mut options = Args::default();
    let mut action = None;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "-h" | "--help" => {
                action.get_or_insert(Action::Help);
            }
            "-V" | "--version" => {
                action.get_or_insert(Action::Version);
            }
            "--host"
            | "--port"
            | "--catalog"
            | "--compute-device"
            | "--vad-enabled"
            | "--vad-provider"
            | "--vad-model"
            | "--vad-threshold"
            | "--vad-frame-ms"
            | "--vad-min-speech-ms"
            | "--vad-padding-ms" => {
                let value = args
                    .next()
                    // A negative numeric value is still a value, not another option.
                    .filter(|value| {
                        !value.starts_with('-') || value == "-" || value.parse::<f64>().is_ok()
                    })
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                // Preserve the original parser's first-occurrence precedence.
                options.0.entry(flag).or_insert(value);
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }
    Ok(action.unwrap_or(Action::Serve(options)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Action, String> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn help_aliases() {
        for flag in ["-h", "--help"] {
            assert_eq!(parse_args(&[flag]), Ok(Action::Help));
            assert_eq!(parse_args(&["--port", "1234", flag]), Ok(Action::Help));
        }
        assert!(HELP.contains("Usage: kwispr-local-stt"));
        assert!(HELP.contains("KWISPR_MODEL_DIR"));
    }

    #[test]
    fn version_aliases() {
        for flag in ["-V", "--version"] {
            assert_eq!(parse_args(&[flag]), Ok(Action::Version));
        }
    }

    #[test]
    fn unknown_argument() {
        for flag in ["--typo", "-x", "positional"] {
            assert_eq!(
                parse_args(&[flag]),
                Err(format!("unknown argument: {flag}"))
            );
        }
    }

    #[test]
    fn missing_values() {
        for flag in [
            "--host",
            "--port",
            "--catalog",
            "--compute-device",
            "--vad-enabled",
            "--vad-provider",
            "--vad-model",
            "--vad-threshold",
            "--vad-frame-ms",
            "--vad-min-speech-ms",
            "--vad-padding-ms",
        ] {
            assert!(HELP.contains(flag));
            let error = Err(format!("missing value for {flag}"));
            assert_eq!(parse_args(&[flag]), error);
            assert_eq!(parse_args(&[flag, "--help"]), error);
            assert_eq!(parse_args(&[flag, "--port", "19650"]), error);
        }
    }

    #[test]
    fn normal_arguments() {
        assert_eq!(parse_args(&[]), Ok(Action::Serve(Args::default())));
        let pairs = [
            ("--host", "127.0.0.1"),
            ("--port", "19650"),
            ("--catalog", "/path with spaces/catalog.json"),
            ("--compute-device", "cpu"),
            ("--vad-enabled", "false"),
            ("--vad-provider", "energy"),
            ("--vad-model", "model.onnx"),
            ("--vad-threshold", "-0.1"),
            ("--vad-frame-ms", "30"),
            ("--vad-min-speech-ms", "150"),
            ("--vad-padding-ms", "120"),
        ];
        let args = pairs.into_iter().flat_map(|(flag, value)| [flag, value]);
        let Action::Serve(parsed) = parse(args.map(str::to_owned)).unwrap() else {
            panic!("expected server arguments");
        };
        for (flag, value) in pairs {
            assert_eq!(parsed.get(flag).as_deref(), Some(value));
        }
        let Action::Serve(parsed) = parse_args(&["--port", "1234", "--port", "5678"]).unwrap()
        else {
            panic!("expected server arguments");
        };
        assert_eq!(parsed.get("--port").as_deref(), Some("1234"));
    }
}
