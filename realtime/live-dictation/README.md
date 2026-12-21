# kwispr-live

Live dictation for KDE Plasma 6 Wayland. Hold a key and speak: the text grows in an overlay in
the bottom right corner. Release the key: the cleaned text is pasted into the focused field.
Recognition is local (GigaAM-v4, Russian). This is separate from `kwispr.sh` and KDE Whisper
and changes nothing of theirs.

Needs `parec` and `pactl` (PulseAudio or PipeWire), `ydotool` with `ydotoold` listening on
`/run/user/$UID/.ydotool_socket`, and KWin (KGlobalAccel, layer shell, `ext_data_control_v1`,
`org_kde_kwin_keystate` 5). Building needs Podman.

## Install and run

```bash
realtime/scripts/setup-dev.sh /path/to/gigaam-v4     # the int8 model directory
~/.local/share/kwispr-live/bin/kwispr-live           # tray icon and hotkey, logs to stderr
```

The script checks the model by SHA-256, builds, downloads ONNX Runtime 1.32.0 (checked too;
`ORT_TGZ=file` skips the download) and installs into `~/.local/share/kwispr-live`. It adds no
autostart, systemd unit or desktop file. To remove, delete that directory and `live.toml`.

```bash
kwispr-live ctl start|stop|toggle|cancel|quit
kwispr-live --print-config
kwispr-live [--full-speed] --wav file.wav...         # 16 kHz mono PCM16, same pipeline
```

`cancel` (also in the tray menu) throws the current dictation away. The tray menu switches
filler removal and profanity handling and saves both to the config file.

## Configuration

`~/.config/kwispr/live.toml`, or `--config FILE`. The file is optional and so is every key.
It is read at start; restart after editing. `config.env` is never touched.

| Key | Default | Meaning |
| --- | --- | --- |
| `hotkey` | `"F9"` | Letter, digit, ASCII punctuation, `F1`..`F35`, `Space`, `Pause`, `ScrollLock`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`, `Menu`, `Print` or a punctuation name (`Plus`, `Period`, ...), with `Ctrl+`, `Shift+`, `Alt+`, `Meta+`. `Ctrl+.` is refused: KDE Whisper uses it. |
| `mode` | `"hold"` | `"hold"`, or `"toggle"`: press to start, press again to stop. |
| `audio_device` | `""` | PulseAudio source name (`pactl list short sources`); empty is the default. |
| `stop_delay_ms` | `300` | Recording continues this long after release, so endings are not cut. |
| `max_seconds` | `300` | On reaching it the dictation is finished and pasted. |
| `paste` | `"shift-insert"` | `"shift-insert"`, `"ctrl-v"`, `"ctrl-shift-v"` (terminals) or `"none"` (clipboard only). |
| `fillers` | `true` | Remove filler words. |
| `profanity` | `"off"` | `"off"`, `"remove"` or `"mask"`. |
| `model_directory` | `~/.local/share/kwispr-live/model` | |
| `model_family` | `"gigaam-v4-rnnt"` | |
| `ort_library` | `~/.local/share/kwispr-live/lib/libonnxruntime.so` | |
| `threads` | `4` | 1..8, for the main network. |
| `device` | `"cpu"` | `"cuda"` needs a `--features cuda` build and a CUDA ONNX Runtime; untested here. |
| `gpu_id` | `""` | PCI device id for drawing the overlay, such as `"0x2208"`. |

## Behaviour worth knowing

- The microphone is open only while dictating. `parec` delivers its first audio about
  35-70 ms after the press, so it is not kept running.
- A press while the previous dictation is still being finished is ignored.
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
- KGlobalAccel grants an already used key to a second program, so the app asks first and
  shows "Клавиша ... занята другой программой" instead of taking it.

## Build and test

```bash
cd realtime
./build-in-podman.sh                                   # release build
./build-in-podman.sh test --release
./build-in-podman.sh fmt --check
./build-in-podman.sh clippy --all-targets -- -D warnings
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
