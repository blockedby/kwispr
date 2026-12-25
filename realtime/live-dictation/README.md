# kwispr-live

Live dictation for KDE Plasma 6 Wayland. Hold a key and speak: the text grows in an overlay in
the bottom right corner. Release the key: the cleaned text is pasted into the focused field.
Recognition is local unless you choose [«Через API»](#through-an-api). GigaAM-v4 (Russian) is the default; other models are downloaded and
chosen in the settings window. This is separate from `kwispr.sh` and KDE Whisper and changes
nothing of theirs; only the directory of GGUF models is shared.

Needs `parec` and `pactl` (PulseAudio or PipeWire), `ydotool` with `ydotoold` listening on
`/run/user/$UID/.ydotool_socket`, and KWin (KGlobalAccel, layer shell, `ext_data_control_v1`,
`org_kde_kwin_keystate` 5). Building needs Podman.

## Install and run

The Arch package of a Kwispr release installs the app system-wide as `kwispr-live`
([what it installs, and moving from a per-user install](../../docs/releases.md#live-dictation-arch-package)).
From a checkout, per user:

```bash
realtime/scripts/setup-dev.sh                        # or with /path/to/gigaam-v4 to copy it
~/.local/share/kwispr-live/bin/kwispr-live           # tray icon and hotkey, logs to stderr
```

The script builds, downloads ONNX Runtime 1.32.0 (checked by SHA-256; `ORT_TGZ=file` skips
the download) and installs:

- the app, `kwispr-engine` with its libraries (`lib/engine`, built from the
  crates.io `transcribe-cpp` 0.6.0), ONNX Runtime, the given model (checked by SHA-256) and the font licence
  into `~/.local/share/kwispr-live`;
- the menu entry `~/.local/share/applications/org.kwispr.Live.desktop` ("Kwispr Live") and
  its icon `~/.local/share/icons/hicolor/scalable/apps/kwispr-live.svg`.

It may be run while the app runs: the files are renamed into place. The app, engine and
libraries it replaces are kept together in `~/.local/share/kwispr-live/previous`; to go back:

```bash
cd ~/.local/share/kwispr-live
rm -r lib/engine
cp -a --remove-destination previous/lib/. lib/
cp -a --remove-destination previous/bin/. bin/
```

It adds no systemd unit and no autostart. To remove everything:

```bash
kwispr-live ctl quit
rm -r ~/.local/share/kwispr-live          # GGUF models in ~/.local/share/kwispr/models stay
rm -f ~/.local/share/applications/org.kwispr.Live.desktop \
      ~/.local/share/icons/hicolor/scalable/apps/kwispr-live.svg \
      ~/.config/autostart/org.kwispr.Live.desktop ~/.config/kwispr/live.toml
```

```bash
kwispr-live                 # run; if it already runs, open its settings
kwispr-live --settings      # run and show the settings window (the menu entry)
kwispr-live --background    # run; do nothing if it already runs (autostart)
kwispr-live ctl start|stop|toggle|cancel|settings|quit
kwispr-live --print-config
kwispr-live [--full-speed] [--model ID] --wav file.wav...   # 16 kHz mono PCM16
```

## Audio and video files

«Расшифровать файл…» in the tray, «Аудио и видео в текст» in the window, or
`kwispr-live --transcribe FILE…`. Files come from the system dialog or by dropping them on the
page. They are transcribed one at a time with the model that answers other programs, or another
installed one; dictation goes first. A file with several sound tracks asks which (from 1).

Results are saved as TXT, Markdown, SRT and JSON into a folder of their own under
`Kwispr/Transcriptions` in the XDG documents folder; nothing is overwritten. The queue lives as
long as the app: it goes on with the window closed, and a retry continues where it stopped.
Needs `ffmpeg` and `ffprobe`.

Times are the model's own: words for GigaAM-v4 (both variants), tokens or words for Parakeet,
segments for Whisper. Qwen3-ASR, Voxtral and Canary give none, so their times are those of the
pieces of at most 20 s a recording is cut into.

«Разделять по говорящим» tells up to eight speakers apart, with a helper model of 109 MB that
the page offers to download. A click on a name renames the speaker or gives the passage to
another one; two speakers of one name become one. TXT, Markdown, SRT and copying carry the
names. The saved files are rewritten with them, except one edited since, which keeps your text
while the new one goes beside it. A number of people can only merge speakers, never add one.

«Узнавать в следующих файлах», ticked for a named speaker, keeps the name and a numeric print of
the voice, never audio, in `voices.json` in the app's data directory (mode 0600). It needs a second
helper model of 18 MB. A match in a later file is only a suggestion, «Похоже, это …», which
reaches the saved files once accepted. «Запомненные голоса» forgets one or all of them. A saved
`transcript.json` can be opened again on the files page.

## Models

The catalogue is `catalog.json`: the live GigaAM-v4, the full GigaAM-v4 and every model of
`models/local-stt-catalog.json` that knows Russian, pinned by revision and SHA-256. The full
GigaAM-v4 is not in the shared catalogue: the older KWispr's engine cannot run it.

| Model | Text | Download | Runs on |
| --- | --- | --- | --- |
| GigaAM-v4 (default) | while speaking | 251 MB | processor, or a chosen [NVIDIA card](#gigaam-v4-on-an-nvidia-card) |
| Nemotron 3.5 Streaming | while speaking | 751 MB | GPU |
| Voxtral Realtime | while speaking | 3.3 GB | GPU, about 6 GB of its memory |
| GigaAM-v4 полная (Russian and English, the whole recording at once) | after release | 255 MB | GPU or processor |
| Whisper large-v3-turbo, Qwen3-ASR 1.7B, Parakeet TDT v3 | after release | 0.7–1.5 GB | GPU |
| thirteen more under «Ещё модели» | after release | 46 MB–1.2 GB | GPU |

- **Where.** GigaAM-v4 is in `~/.local/share/kwispr-live/model`; GGUF files are in
  `~/.local/share/kwispr/models` (`KWISPR_MODEL_DIR`, `XDG_DATA_HOME`), as `kwispr-models.py`
  keeps them, so each sees what the other installed. Files already there are only read; each
  is hashed once. The ONNX and `ggml` models of older KWispr versions are a different format
  and are not listed as installed.
- **Downloading** starts only on a click, one at a time with a queue. It can be paused,
  cancelled, and continued after a broken connection or a restart. A model is installed only
  when every checksum matches. Proxy variables of the environment are used. GigaAM-v4 is
  taken out of the APK of the public ParaSlov release by byte ranges.
- **Removing** asks first, says if KDE Whisper is set to use the model, and is not offered
  for the model in use.
- **Switching** loads the new model while the old one works and swaps between dictations. If
  both do not fit into the GPU's memory, the old one is unloaded first and the window says so.
  If loading fails, the old one stays. The choice is remembered; if that model is gone at
  start, GigaAM-v4 is used, else the models page opens.
- **GPU.** GGUF models run in the child process `kwispr-engine`, on the device
  [chosen](#where-models-run). Without Vulkan or the engine's libraries the app still starts
  and GigaAM-v4 works.
- **After-release models** show a small panel: «Слушаю» with the waveform, then «Распознаю».
- **Threads.** The engine uses 2 threads on a GPU and 4 on the processor; with all of them a
  loaded machine slowed a 5 s phrase many times over, and the texts are the same.
  `KWISPR_ENGINE_THREADS` overrides.

## Through an API

The models page has «Через API» next to the local models: a server recognizes the recording
after the release. Nothing goes there until it is chosen. Its page holds the kind
(OpenAI-compatible `/v1/audio/transcriptions`, or OpenRouter chat with audio input), address,
model, key, language, prompt and vocabulary, and «Проверить», which sends a generated tone,
never the microphone.

- **Privacy.** While it is chosen, every recording goes to the address shown, and the overlay
  carries an «API» sign. The key stays in `live.toml` (mode 0600), is hidden by
  `--print-config`, and never follows a redirect. `http` is accepted only for this computer
  and private addresses. Proxy variables apply to `https` only, and certificates are checked
  against the bundled web roots, not the system store.
- **From Kwispr.** If `config.env` has API settings, «Взять настройки из Kwispr» copies them
  on that click. The file is only read, and the choice of the API stays yours.
- **Requests** are built as `kwispr.sh` builds them. Network errors, 408, 429 and 5xx are tried
  three times with pauses of 1 and 2 s; a wrong key or a bad request fails at once; a time-out
  (120 s) is not repeated.
- **Failures.** Nothing is pasted; the recording stays in memory and the tray offers
  «Повторить последнюю запись». The switch «Если API не отвечает, распознать на компьютере»
  (off by default) pastes the local model's text instead; then the API gets 20 s plus half
  the length of the recording.
- With GigaAM-v4 installed its live text is still shown while the key is held; the API's text
  is what gets pasted. Cleanup and your words apply to it.
- [Other programs](#access-for-other-programs) follow the choice: while it is «Через API», it
  is their default model, listed as `api` in `/v1/models`, and a request naming a local model
  runs locally. Otherwise only a request naming `api` goes there.

## Where models run

«Где считать» applies to every GGUF model, the second pass included: «Автоматически» (the
default: a discrete GPU, else an integrated one, else the processor), each graphics card, or
the processor. The list comes from `kwispr-engine --devices`. The live GigaAM-v4 is different,
[see below](#gigaam-v4-on-an-nvidia-card). The line under the setting says where the model in
use really runs, and why if that is not the chosen card.

A card is remembered by its UUID, PCI address and name, never by its index. If it is gone,
the choice is automatic until it returns at a later load, and stays saved. A chosen card that
has no room or fails to load is reported; the model stays where it was, and no other card is
taken for it. `KWISPR_ENGINE_DEVICE=cpu`, meant for tests, keeps the engine on the processor
whatever the setting says.

Warm recognition after the release, median ms (Ryzen 7 7700, RTX 3080 Ti, its built-in
Raphael graphics, load about 8-12, 15-22 for Whisper on the processor):

| Model, speech | RTX 3080 Ti | Built-in graphics | Processor |
| --- | --- | --- | --- |
| GigaAM-v4 полная, 5 s / 15 s | 52 / 138 | 160 / 503 | 143 / 396 |
| Whisper large-v3-turbo, 5 s / 15 s | 889 / 1025 | 6975 / 7366 | 5812 / 6019 |

### GigaAM-v4 on an NVIDIA card

The live GigaAM-v4 moves to a card only when an NVIDIA card is picked by name. «Автоматически»
and «Процессор» keep it on the processor, and it cannot run on AMD or Intel graphics. The card
is found by UUID, or PCI address, among those the NVIDIA driver lists.

It needs CUDA 13 from the system and an optional component, which the app does not download
yet:

```
~/.local/share/kwispr-live/cuda/     # `cuda/` beside `model_directory`
  lib/    libonnxruntime.so, libonnxruntime_providers_shared.so and _cuda.so
          (ONNX Runtime 1.32.0, gpu_cuda13 build), libcudnn*.so.9 (cuDNN 9)
  model/  the FP32 graphs and gigaam-mobile.bin, named as in the int8 model
```

It runs in a `kwispr-engine` process of its own, since ONNX Runtime can be loaded only once per
process: switching needs no restart, ending the process returns the card's memory, and a driver
crash stays out of the app. When something is missing, CUDA fails to start, or it stops in the
middle of a dictation, the processor takes over (hearing that dictation from its start) and the
window says why. Choosing «Процессор» and then the card tries again.

The point is a free processor, not speed. The engine makes CUDA sleep while the card works
(by default it spins on a core). CPU time per minute of speech on a loaded Ryzen 7 7700 with an
RTX 3080 Ti, 130 s of speech at real pace: 12–14 s on the processor (4 threads), 7 s with the
card (16–17 s without the blocking wait). The engine holds about 1.4 GB of the card's memory.

## Second pass

«Уточнять текст после отпускания» (off by default) shows the live GigaAM-v4 text while the key
is held and, on release, has the full GigaAM-v4 recognise the same audio again. The overlay
keeps the live text with «уточняю…»; the text is pasted once. It works with the live GigaAM-v4
only and needs the full one (255 MB, offered beside the switch). The full model is loaded in an
engine process of its own while the switch is on.

The live text is pasted instead when the full model fails or crashes, is still loading, takes
longer than 1 s + 0.05 s per second of speech (2 s + 0.15 s without a discrete GPU), returns nothing, or
returns under 70 % of the live words and at least two fewer. That last rule catches dropped
phrases, not misheard words. An empty live text pastes nothing and skips the second pass.
Pressing the key during the second pass pastes the live text of the previous phrase at once
and records the new one; cancelling then discards the phrase.

## Tray

The icon is a sound wave before a text cursor: plain when ready, coral while recording,
three dots while loading or finishing, an orange "!" on an error (details in the tooltip and
the first menu line). Plasma colours it for light and dark panels. A left click opens the
settings. The menu starts and finishes a dictation, cancels it, copies the last recognized text,
switches the model, filler removal and profanity handling, sends a recording to the API again after
a failure, opens the settings and quits.

## Settings window

One window, drawn without a system title bar: drag it by the top strip, resize it by its
edges, Esc or the cross closes it (the app stays in the tray). Tab, Shift+Tab, Space, Enter
and the arrows (menus, the tail slider) work everywhere.

- The stage: the hotkey as a keycap that sinks when the real key is pressed (click it to
  capture a new one), the mode, and the overlay typing a sample that goes through the same
  cleaner as your dictations. A dictation made while this window has the focus is shown
  there and pasted nowhere.
- Microphone (monitors of outputs are not listed) with a 5 s check that stores nothing;
  filler and profanity cleaning; English terms in Latin and «Свои слова»; paste method and
  recording tail; start at login.
- «Свои слова»: the user's own words, each with how to write it and, optionally, how it is
  heard, and a «Проверить» line that converts a typed phrase exactly as dictation would.
- «История»: see [below](#history).
- «Модель»: the model in use and «Сменить», which slides to the models page. The arrow or Esc
  returns. Below it, the second pass switch.

Every choice applies at once, or right after the running dictation, and is saved. If the saved
settings cannot be read, the window says so and offers to reset them, keeping a `.bak` copy.

Captured keys need Ctrl, Alt or Meta unless they type nothing (`F1`..`F35`, `Pause`,
`ScrollLock`, `Insert`, `Menu`, `Print`); the paste combinations and `Ctrl+.` are refused.
A combination that another program owns never reaches the window: nothing happens. With the
default XKB layout `F13`..`F18` arrive as other keys (`XF86Tools`, `XF86Launch5`..`9`), so
they cannot be captured, and `hotkey = "F18"` in the file registers but never fires.

The window follows the system's light or dark scheme and the KDE animation speed (0 turns
motion off). The stage stops 3 s after the window loses focus.

The text fields are the app's own (GPUI has none): typing in any layout, composing, selection,
Ctrl+A/C/X/V, Shift+Insert, word jumps with Ctrl; no undo, no double-click word selection
and no context menu.

## History

Every dictation and every file transcribed in the window is kept for 30 days, 5000 texts at most,
in `~/.local/state/kwispr-live/history.jsonl`, which only its owner can read. A text is noted
before it is pasted, so one that did not reach its window can be copied from here. The page
«История» copies a text at a click, deletes one or all, and has the switch «Сохранять историю».
With the switch off nothing new is written, what is kept stays until it expires or is deleted, and
the tray can still copy the last text while the app runs. Requests of other programs and agents are
never kept.

## Updates

A copy that belongs to an installed Kwispr is updated by Kwispr's own updater, `kwispr update`,
as the KDE tray does it: the Arch package (`/usr/lib/kwispr/live`), or a source install whose
`install.json` has `options.with_live` (`<prefix>/share/kwispr-live`). The app checks shortly
after it starts and then daily, never during a dictation; `KWISPR_UPDATE_CHECK=0` in
`~/.config/kwispr/config.env`, the tray's switch, turns that off. A newer version shows at the
top of the settings window and in the tray menu. The version at the top of the window leads to
the page «Обновление» with «Проверить сейчас», «Обновить» and the switch for automatic updates
(`auto_update`, on by default):

- **A source install** is updated in the background and without a password. On Arch Linux the
  programs come ready from the package of the release, and nothing is compiled
  ([how](../../docs/releases.md#updates-of-a-source-install)). Elsewhere they are built with at
  most four compiler jobs; if packages for the build are missing, the update stops, and the
  button does it with a dialog. A version that could not be installed is not tried
  again by itself; a failed download is, at the next check.
- **A package** needs the user's password, so the app only shows a notification with a button,
  once for each version.
- Either way the app then restarts by itself, without a window, once it has not been used for
  three minutes: no dictation, no files, no download, no open window, no requests of other
  programs.

With the switch off everything waits for the button, and after an update the app offers to
restart. Any other copy, such as the one of `setup-dev.sh`, only shows its version.

To try the interface without a real update, point `KWISPR_LIVE_UPDATER` at a script that stands
in for `kwispr`; it counts as a package.

## Access for other programs

The page «Доступ для программ», opened from the «Приложение» card (which shows what is on), has two
independent switches, both off by default: the local URL and MCP for AI agents. Both apply at
once.

«Локальный URL» is an OpenAI-compatible API at `http://127.0.0.1:19660/v1`, on this computer
only. The port can be changed on the page (1024–65535). A busy port is refused with a free one
offered, and the old address keeps working; programs already set up need the new address. The
page also shows which model answers.

«Кто может подключаться» is «Только этот компьютер» by default. «Локальная сеть» listens on
all IPv4 addresses, so that a phone or another computer can use the URL:

- Requests from other addresses need `Authorization: Bearer KEY`, which OpenAI clients send
  as the API key. The key is made when the network is first chosen; the page shows it, copies
  it and replaces it. Requests to `127.0.0.1` still need none, and this is told by the address
  of the connection, not by a header. A request to the computer's network address needs the
  key even from the computer itself.
- The page lists the addresses of network cards (and Tailscale), not those of containers,
  virtual machines or other tunnels. `Host` must be the address the request came to.
- **The connection is not encrypted**, and anyone on the network who has the key can send
  recordings. Use it on a network you trust. A firewall may block the port; the app does not
  touch it.
- The key is kept in the config file, which only its owner can read then.

MCP stays on this computer whatever is chosen.

```bash
curl http://127.0.0.1:19660/v1/audio/transcriptions -F file=@speech.ogg -F response_format=text
```

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:19660/v1", api_key="local")  # not checked locally
with open("speech.wav", "rb") as audio:
    print(client.audio.transcriptions.create(model="whisper-1", file=audio).text)
```

| Request | Answer |
|---|---|
| `POST /v1/audio/transcriptions` | multipart `file`; optional `model`, `language`, `response_format` (`json`, `text`). Other fields, `prompt` among them, are ignored; streaming is refused |
| `GET /v1/models` | the installed models, the default first |
| `GET /health` | `{"status":"ok"}` |

- The default model is the full GigaAM-v4 when installed, otherwise the one chosen in the app.
  `whisper-1`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe` and `default` mean it too. Nothing
  is ever downloaded for a request.
- The text gets the same cleanup and words as a dictation.
- 16-bit WAV is read directly; other formats need `ffmpeg`. A recording is at most 30 minutes
  and a request 100 MB. A long one is recognized in pieces cut at quiet places.
- Dictation goes first: requests wait while one runs. The service keeps a model of its own,
  unloaded after 5 idle minutes. Four requests at once; the next gets `429`.
- Web pages are refused (`Origin`, `Host`, no CORS headers). On this computer there is no key: any program or
  user of it can connect. Neither audio nor text is kept or logged.

If «Через API» is chosen, requests are recognized [through the API](#through-an-api) unless
they name a local model, and the page says that recordings go to its address.

## For AI agents (MCP)

`kwispr-live mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server on
stdin and stdout, so that Claude Code, Codex, T3 Code and other agents can turn audio files
into text. It is a client of the running app over a private socket,
`$XDG_RUNTIME_DIR/kwispr-live-mcp.sock`, which only this user can open: «MCP для нейронок»
must be on. When the app cannot be reached, the agent is told whether it is closed, running
with that switch off, or silent. The URL switch and port do not matter to it. It needs no display, loads no model,
logs nothing and never starts the app or touches the microphone.

The MCP card has a tab for Claude Code, Codex and any other program. For the first two, if
installed, «Подключить» and «Отключить» change them through their own command lines at user
scope; an entry named `kwispr` that runs something else is replaced only after a confirmation.
If it runs this program with wrong arguments, the page names them.
Sessions already open need a restart. The states are asked for when the page opens.

Each tab also shows what to paste, and a click on the block copies it: a terminal command,
with the path from `~` when the program is under the home directory, or the JSON with the full
path. The addresses and the key of the local URL are copied the same way.

Claude Code:

```bash
claude mcp add --scope user kwispr -- ~/.local/share/kwispr-live/bin/kwispr-live mcp
```

Other clients, in their JSON config (write the full path, `~` is usually not expanded):

```json
{
  "mcpServers": {
    "kwispr": {
      "command": "/home/YOU/.local/share/kwispr-live/bin/kwispr-live",
      "args": ["mcp"]
    }
  }
}
```

| Tool | Does |
|---|---|
| `transcribe_audio` | `path` (absolute), optional `model` and `language`; returns the text |
| `list_models` | the installed models and the default |

- With `ffmpeg` a file of any length and size, video included, is decoded and sent in
  5-minute parts cut at quiet places; without it only 16-bit WAV up to 30 minutes and 100 MB
  is taken. A damaged file is refused or its transcript carries a warning.
- A long file takes minutes. Progress is reported to clients that ask for it; a client with a
  short tool timeout (`tool_timeout_sec` in Codex) may need a longer one.
- The protocol revisions 2024-11-05 to 2025-11-25 (with `initialize`) and 2026-07-28 are
  served.

## Configuration

For developers; the app never shows it to users. `~/.config/kwispr/live.toml`, or
`--config FILE`. The file is optional and so is every key. `threads`, paths, `device`,
`gpu_id` and `max_seconds` are set in the file only and need a restart. Edits are read when
the window is opened or focused. `config.env` is never written. `KWISPR_MODEL` and
`KWISPR_MEETING_MODEL` are read from it to warn before removing a model, and its API settings
to offer taking them over. The settings of the API are the `[remote]` table.

| Key | Default | Meaning |
| --- | --- | --- |
| `hotkey` | `"F9"` | Letter, digit, ASCII punctuation, `F1`..`F35`, `Space`, `Pause`, `ScrollLock`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`, `Menu`, `Print` or a punctuation name (`Plus`, `Period`, ...), with `Ctrl+`, `Shift+`, `Alt+`, `Meta+`. `Ctrl+.` is refused: KDE Whisper uses it. |
| `mode` | `"hold"` | `"hold"`, or `"toggle"`: press to start, press again to stop. |
| `audio_device` | `""` | PulseAudio source name (`pactl list short sources`); empty is the default. |
| `stop_delay_ms` | `300` | Recording continues this long after release, so endings are not cut. |
| `quiet_percent` | `0` | How much [quieter other sounds are](#behaviour-worth-knowing) while recording, 0..100; 0 leaves them alone. |
| `max_seconds` | `300` | On reaching it the dictation is finished and pasted. |
| `paste` | `"shift-insert"` | `"shift-insert"`, `"ctrl-v"`, `"ctrl-shift-v"` (terminals) or `"none"` (clipboard only). |
| `fillers` | `true` | Remove filler words. |
| `profanity` | `"off"` | `"off"`, `"remove"` or `"mask"`. |
| `english_terms` | `true` | Write builtin developer terms in Latin ([text-cleanup](../text-cleanup/README.md)). |
| `words` | `[]` | Own words, `{ written, heard = [..] }`; they apply with `english_terms` off too. |
| `model` | `"gigaam-v4"` | Catalogue id; the window sets it. |
| `refine` | `false` | The [second pass](#second-pass). |
| `compute` | `""` | [Where models run](#where-models-run); the window writes it. |
| `api` | `false` | The local URL; the window writes it. |
| `api_port` | `19660` | Its port; the window writes it. |
| `api_lan` | `false` | The URL is open to the local network; the window writes it. |
| `api_key` | `""` | The key for it; the window makes it. `--print-config` hides it. |
| `mcp` | `false` | MCP for AI agents; the window writes it. |
| `history` | `true` | Recognized texts are [kept for 30 days](#history). |
| `auto_update` | `true` | [Updates](#updates) go in by themselves where no password is needed. |
| `models_directory` | `~/.local/share/kwispr/models` | GGUF models. |
| `engine` | `""` | `kwispr-engine`; empty is the one beside the app. |
| `model_directory` | `~/.local/share/kwispr-live/model` | GigaAM-v4. |
| `model_family` | `"gigaam-v4-rnnt"` | |
| `ort_library` | `~/.local/share/kwispr-live/lib/libonnxruntime.so` | |
| `threads` | `4` | 1..8, for the main network. |
| `device` | `"cpu"` | Unused, kept so that older files load; `compute` decides. |
| `gpu_id` | `""` | PCI device id for drawing the overlay, such as `"0x2208"`. |

## Behaviour worth knowing

- The microphone is open only while dictating. `parec` delivers its first audio about
  35-70 ms after the press, so it is not kept running.
- «Приглушать звук» lowers the volume of the default output while the microphone is open, by the
  chosen percent of what it is, and brings it back in a short ramp. It touches nothing when the
  output is silent or muted. A volume changed during the dictation stays as the user set it. What
  was lowered is noted in `~/.local/state/kwispr-live/quiet.json`, so a killed app puts it back at
  its next start. Sounds sent to another output keep their volume.
- A press while the previous dictation is still being finished is ignored (during the second
  pass it is not: see [above](#second-pass)).
- A hold shorter than 0.3 s with no recognized words is dropped.
- Pasting waits until Ctrl, Shift, Alt, Meta and AltGr are up, at most 5 s; after that the
  text is left in the clipboard.
- The clipboard is restored after the target has read the text, with every type it offered.
  One exception: from a Qt picture the three EPS renderings are not kept (each takes a second
  to produce; the PNG and other formats are). If something cannot be read within 2 s or the
  whole exceeds 64 MB, the clipboard keeps the dictated text and the log says why.
- The restored clipboard is served by kwispr-live. After it quits, whether the content stays
  depends on Klipper.
- With `shift-insert` the primary selection gets the text too (some programs paste that one)
  and is restored the same way.
- Both the temporary and the restored contents carry `x-kde-passwordManagerHint`, so Klipper
  adds no history entries. Text left for a manual paste does not.
- "Не вставилось" means `ydotool` failed or nothing read the clipboard after the keys, for
  example when no text field had focus. A program that accepts only the other paste shortcut
  looks the same: change `paste`.
- `KWISPR_LIVE_INSTANCE=name` gives a second copy its own lock, socket, hotkey component,
  app id and autostart entry, for testing next to the installed one.
  `KWISPR_LIVE_THEME=light|dark` and `KWISPR_LIVE_MOTION=reduce` override the system.
- KGlobalAccel grants an already used key to a second program, so the app asks first and
  shows "Клавиша ... занята другой программой" instead of taking it.

## Build and test

```bash
cd realtime
./build-in-podman.sh                                   # release build of the app
./build-in-podman.sh build --release -p speech-core --features transcribe-cpp --bin kwispr-engine
./build-in-podman.sh test --release --features speech-core/transcribe-cpp
./build-in-podman.sh fmt --check
./build-in-podman.sh clippy --release --all-targets --features speech-core/transcribe-cpp -- -D warnings
```

The cache is `~/.cache/kwispr-rt-gpui`; `IMAGE=` reuses an existing Arch image with Rust and
the packages from `Containerfile`; `JOBS=` defaults to 10. Versions are pinned in
`realtime/Cargo.lock` (`gpui` 0.3.0, `ksni` 0.3.9, `ort` 2.0.0-rc.15).

## Overlay notes (CachyOS, Plasma 6.8, RTX 3080 Ti + Raphael iGPU)

- Layer-shell overlay, click-through and no keyboard focus work with stock GPUI.
- GPUI picks the compositor's GPU (the iGPU here).
- Lifting Ctrl+Shift before the main key can make autorepeat match a bare binding, which then
  gets a release without a press. Such releases are ignored.
- A modifier-only binding reports press and release together, so it cannot be held.
