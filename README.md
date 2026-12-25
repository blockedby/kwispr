# Kwispr

> Fast voice dictation for Linux, Wayland, and KDE.

Press a hotkey, speak, and press it again. Kwispr transcribes your speech, copies the result to the clipboard, and can paste it directly into the focused app.

- private local transcription;
- OpenAI and OpenRouter support;
- Russian, English, and mixed-language speech;
- KDE tray, notifications, and sound cues;
- recording archive with retry support;
- [meeting recordings with speaker-labelled transcripts saved to files](docs/meetings.md);
- [local transcription of audio files, including Telegram voice messages](docs/audio-files.md).

![Kwispr demo](demo.gif)

## Quick start

```bash
git clone https://github.com/blockedby/kwispr.git
cd kwispr
./setup.sh    # system dependencies
./install.sh  # install the app under ~/.local
```

Open **Kwispr Settings**, choose a backend, and assign a global hotkey. The first press starts recording; the second stops and transcribes it.

Settings are stored in `~/.config/kwispr/config.env`. To run directly from the repository, copy `.env.example` to `.env`.

Releases also ship system-wide Arch Linux (`.pkg.tar.zst`) and Debian 13 (`.deb`) packages; see [releases and packages](docs/releases.md#what-the-packages-install) for the per-user steps after a package install.

## Live dictation (Kwispr Live)

**Kwispr Live** is a separate app for KDE Plasma 6.4 or newer on Wayland. Hold a key and the text appears in a corner of the screen while you speak; release it and the text is pasted. Everything is recognized on your computer. The default model, GigaAM-v4, is for Russian; other models are downloaded in the settings window. The window is in Russian.

It can also give local speech recognition to other programs, through an OpenAI-compatible URL, and to AI agents, through MCP. Both are off until you switch them on.

It is part of the Arch package. `./install.sh` and updates of a source install build and install it too, on x86_64 with KDE Plasma 6.4 or newer on Wayland; `--with-live` and `--without-live` decide instead. The build takes 15 minutes or more the first time. Start **Kwispr Live** from the menu. It needs `ydotool` to paste automatically (`./setup.sh` installs it). Debian 13 has an older Plasma and cannot run it. See [its documentation](realtime/live-dictation/README.md).

## Local transcription

For private offline dictation, install the local runtime and a model from the built-in verified catalog:

```bash
./install.sh --with-local-stt
./kwispr-models.py list
./kwispr-models.py download whisper-large-v3-turbo
systemctl --user enable --now kwispr-local-stt.service
```

Equivalent settings in `~/.config/kwispr/config.env`:

```bash
KWISPR_BACKEND=openai-transcriptions
KWISPR_API_URL=http://127.0.0.1:19650/v1/audio/transcriptions
KWISPR_MODEL=whisper-large-v3-turbo
KWISPR_API_KEY=
KWISPR_AUTOPASTE=1
KWISPR_PASTE_HOTKEY=shift-insert

# Keep quiet phrase endings from being trimmed too early
KWISPR_VAD_ENABLED=1
KWISPR_VAD_PROVIDER=energy
KWISPR_VAD_THRESHOLD=0.01
KWISPR_VAD_PADDING_MS=1500
```

Suggested models:

| Use case | Model |
|---|---|
| Russian speech | `gigaam-v3-e2e-ctc` |
| Mixed Russian and English | `whisper-large-v3-turbo` |
| Multilingual speech | `parakeet-tdt-0.6b-v3` |

## Cloud backends

<details>
<summary><strong>OpenAI Whisper</strong></summary>

```bash
KWISPR_BACKEND=openai-transcriptions
KWISPR_API_URL=https://api.openai.com/v1/audio/transcriptions
KWISPR_MODEL=whisper-1
KWISPR_API_KEY=sk-...
```

</details>

<details>
<summary><strong>OpenRouter</strong></summary>

```bash
KWISPR_BACKEND=openrouter-chat
KWISPR_API_URL=https://openrouter.ai/api/v1/chat/completions
KWISPR_MODEL=google/gemini-2.5-flash
KWISPR_API_KEY=sk-or-...
KWISPR_AUDIO_FORMAT=wav
```

</details>

## Commands

```bash
./kwispr.sh toggle          # start or stop dictation
./kwispr.sh retry file.wav  # retry a failed transcription
./kwispr-models.py list     # list local models
kwispr update --check       # is a newer release available?
kwispr update               # install it (asks first; --yes to skip)
```

Recordings and transcripts are stored in `~/.cache/kwispr/` and removed after 30 days.

## Updating

Installs from a release package (Arch `.pkg.tar.zst`, Debian `.deb`) or from a
release source tarball can update themselves from
[GitHub Releases](https://github.com/blockedby/kwispr/releases):

```bash
kwispr update --check   # 0: available, 1: error, 2: up to date, 3: unsupported, 4: source version unknown
kwispr update           # download, verify and install the latest release
kwispr update --yes     # same, without the confirmation prompt
```

The KDE tray checks a couple of minutes after start and then about once a day.
When a newer release exists it shows **Update to vX.Y.Z** at the top of its menu;
choosing it runs `kwispr update` in a progress window. Turn the automatic
check off under *Settings → Updates* (`KWISPR_UPDATE_CHECK=0`).

How an update is installed depends on `<prefix>/share/kwispr/install.json`:

- **pacman / deb** packages: the matching package is installed with
  `pkexec pacman -U` or `pkexec apt-get install`, so you are asked for your password.
- **source** installs (`./install.sh` from a release tarball): the new tarball is
  extracted to a temporary directory and its `install.sh` is run with your
  recorded prefix and options (local STT, autostart, build backend). Settings
  and models are kept. An install recorded with `--build-backend existing`
  uses `auto` for updates, since the new source archive has no prebuilt artifacts.
  On Arch Linux nothing is built: the programs come from the Arch package of the
  same release, without a password. `KWISPR_UPDATE_BUILD=1` in `config.env` builds
  them instead.
  Add `--allow-package-install` if a native build needs missing Arch packages.
  [Kwispr Live](#live-dictation-kwispr-live) is updated too. If building it fails,
  the rest is still updated, the old copy stays and the next update tries again.

The Podman build wrappers (including source updates) automatically use host
networking for build and run when an exported `http_proxy`, `https_proxy`,
`all_proxy` or `ftp_proxy` (any case) points at `localhost`, `127.0.0.0/8`, or
`::1`. This lets containers reach a proxy listening on the host's loopback.
Host networking reduces network isolation. Set `KWISPR_PODMAN_NETWORK=default`
to retain Podman's normal networking even with a loopback proxy, or
`KWISPR_PODMAN_NETWORK=host` to force host networking. The default is `auto`.
Source updates inherit these environment variables from the updater process.

Every download is checked against the release's `SHA256SUMS` and declared size
before anything is installed. A known version is replaced only by a newer stable release.
For source installs with no recorded version, confirm the move to the latest stable release
in the CLI or tray (`--yes` explicitly skips confirmation). Without `install.json`, the
updater infers the prefix, local STT installation, unit enablement and tray autostart
from the installed layout. It shows those choices and uses automatic build selection.
Ambiguous layouts require running `./install.sh --prefix PREFIX` once with your choices.
For an older installation that predates the `update` command itself, copy this checkout's
`kwispr-update.py` into `PREFIX/share/kwispr/runtime/` and run that copy with `python3`.
A development checkout itself is not a self-update target.

`KWISPR_UPDATE_API_BASE` and `KWISPR_UPDATE_DOWNLOAD_BASE` are local test overrides:
only HTTP(S) URLs at `localhost`, `127.0.0.1` or `[::1]` are accepted. Other origins
are ignored with a warning; the updater uses GitHub instead.

## How it works

```text
Global hotkey / KDE tray
          │
          ▼
      kwispr.sh ──► WAV ──► OpenAI / OpenRouter
                         └─► local Rust STT ──► GGUF model
          │
          └──────────────► clipboard + auto-paste
```

The KDE app uses the same proven `kwispr.sh` path, so the CLI keeps working independently of the tray.

## Troubleshooting

| Symptom | What to check |
|---|---|
| Microphone is not recording | `pactl list sources short` and `KWISPR_PULSE_SOURCE` |
| The end of a phrase is clipped | Increase `KWISPR_VAD_PADDING_MS`, for example to `1500` |
| Text is not pasted | Ensure `ydotoold` is running; try `shift-insert` |
| Local server is unavailable | `curl http://127.0.0.1:19650/health` |
| `unknown model` error | Download it with `kwispr-models.py download` |

## Development

```bash
python3 -m unittest discover
./kde-whisper/scripts/podman-test.sh
./rust-local-stt/build-in-podman.sh
```

Learn more: [dictation quality and vocabulary](docs/dictation-quality.md) · [local STT](docs/local-stt.md) · [KDE app](docs/kde-whisper.md) · [releases, packages and CI](docs/releases.md)

## License

[MIT](LICENSE)
