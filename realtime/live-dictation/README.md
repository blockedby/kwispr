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
`ORT_TGZ=file` skips the download) and installs:

- binary, ONNX Runtime, model and the font licence into `~/.local/share/kwispr-live`;
- the menu entry `~/.local/share/applications/org.kwispr.Live.desktop` ("Kwispr Live") and
  its icon `~/.local/share/icons/hicolor/scalable/apps/kwispr-live.svg`.

It adds no systemd unit and no autostart. To remove everything:

```bash
kwispr-live ctl quit
rm -r ~/.local/share/kwispr-live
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
kwispr-live [--full-speed] --wav file.wav...         # 16 kHz mono PCM16, same pipeline
```

## Tray

The icon is a sound wave before a text cursor: plain when ready, coral while recording,
three dots while loading or finishing, an orange "!" on an error (details in the tooltip and
the first menu line). Plasma colours it for light and dark panels. A left click opens the
settings. The menu starts and finishes a dictation, cancels it, switches filler removal and
profanity handling, opens the settings and quits.

## Settings window

One window, drawn without a system title bar: drag it by the top strip, resize it by its
edges, Esc or the cross closes it (the app stays in the tray). Tab, Shift+Tab, Space, Enter
and the arrows (menus, the tail slider) work everywhere.

- The stage: the hotkey as a keycap that sinks when the real key is pressed (click it to
  capture a new one), the mode, and the overlay typing a sample that goes through the same
  cleaner as your dictations. A dictation made while this window has the focus is shown
  there and pasted nowhere.
- Microphone (monitors of outputs are not listed) with a 5 s check that stores nothing;
  filler and profanity cleaning; paste method and recording tail; start at login.

Every choice applies at once, or right after the running dictation, and is written to the
config file, keeping comments and other keys. A file with an error is never overwritten; the
window says so. Edits made by hand are read when the window is opened or focused again.

Captured keys need Ctrl, Alt or Meta unless they type nothing (`F1`..`F35`, `Pause`,
`ScrollLock`, `Insert`, `Menu`, `Print`); the paste combinations and `Ctrl+.` are refused.
A combination that another program owns never reaches the window: nothing happens. With the
default XKB layout `F13`..`F18` arrive as other keys (`XF86Tools`, `XF86Launch5`..`9`), so
they cannot be captured, and `hotkey = "F18"` in the file registers but never fires.

The window follows the system's light or dark scheme and the KDE animation speed (0 turns
motion off). The stage stops 3 s after the window loses focus.

## Configuration

`~/.config/kwispr/live.toml`, or `--config FILE`. The file is optional and so is every key.
The settings window covers the common ones; `threads`, paths, `device`, `gpu_id` and
`max_seconds` are set in the file only, and the model keys need a restart. `config.env` is
never touched.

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
- `KWISPR_LIVE_INSTANCE=name` gives a second copy its own lock, socket, hotkey component,
  app id and autostart entry, for testing next to the installed one.
  `KWISPR_LIVE_THEME=light|dark` and `KWISPR_LIVE_MOTION=reduce` override the system.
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
