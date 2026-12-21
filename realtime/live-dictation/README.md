# GPUI overlay spike

Throwaway experiment: can GPUI drive a dictation overlay on KDE Plasma 6 Wayland?
Pinned: `gpui` / `gpui_platform` =0.3.0, `ashpd` =0.14.3, `ksni` =0.3.9 (see `Cargo.lock`).

## Build

```bash
./build-in-podman.sh        # Arch container, 8 jobs, cache in ~/.cache/kwispr-rt-gpui
# Reuse an existing Arch image that already has Rust and the dev packages:
IMAGE=localhost/kwispr-package-arch ./build-in-podman.sh
B=~/.cache/kwispr-rt-gpui/target/release/kwispr-overlay-spike
```

## Run

```bash
$B --show                   # tray icon plus overlay; stop with: $B ctl quit
$B ctl show|hide|toggle|feed|pause|stats|quit

# Hold-to-show through KGlobalAccel (no dialog):
$B --hotkey kglobalaccel --bind single=F19 --bind combo=Ctrl+Shift+F19 --hold
$B unregister kglobalaccel single combo      # afterwards

# The same through the portal. It needs a desktop file, and asks on first bind.
printf '[Desktop Entry]\nType=Application\nName=Kwispr overlay spike\nExec=true\nNoDisplay=true\n' \
    > ~/.local/share/applications/org.kwispr.OverlaySpike.desktop
$B --hotkey portal --bind single=F19 --bind combo=Ctrl+Shift+F19 --hold
$B unregister portal single combo            # afterwards
rm ~/.local/share/applications/org.kwispr.OverlaySpike.desktop
```

Keys for `--bind`: `F1`..`F35` with `Ctrl+`, `Shift+`, `Alt+`, `Meta+`, or a bare `CtrlKey` / `ShiftKey`.

Other switches: `--no-tray`, `--no-feed`, `--throttle` (GPUI's default 30 fps cap for inactive
windows, off here), `RUST_LOG=info`, `GPUI_DEVICE_ID=0x2208` (PCI device id of the GPU to use).

## Checks

These act on the live desktop and show the overlay briefly. Key injection needs a running
`ydotoold`; only modifiers and F15/F18/F19 are sent.

```bash
scripts/focus-watch.sh scripts/tray-check.sh /tmp/tray.log   # tray menu, focus log
scripts/measure.sh "$XDG_RUNTIME_DIR/kwspike/auto"           # CPU/RAM/VRAM, panel crop
scripts/measure.sh "$XDG_RUNTIME_DIR/kwspike/nv" GPUI_DEVICE_ID=0x2208
# With an app already bound to F19 and Ctrl+Shift+F19:
scripts/hotkey-scenarios.sh
# Portal route without clicking the dialog:
scripts/preseed-portal.sh
```

`measure.sh` assumes the surface sits at 1550,948 logical (override with `SURFACE_X`, `SURFACE_Y`);
`focus-watch.sh` prints the real geometry.

## Findings (CachyOS, Plasma 6.8.4, KWin Wayland, RTX 3080 Ti + Raphael iGPU)

- Layer-shell overlay, click-through and no keyboard focus work with stock GPUI.
- GPUI picks the compositor's GPU (the iGPU here). Both GPUs draw correctly.
- Act on `Pressed` only and drop unpaired releases: with Ctrl+Shift lifted before F19,
  autorepeat matches a bare F19 binding, which then gets a release without a press.
- A combo's release follows its main key; lifting the modifiers does not end the hold.
- A modifier-only binding reports press and release together, at release. No hold mode.
- KDE bug 484525 did not reproduce (fixed in Plasma 6.8.4).
- Closing the portal's first-run dialog stores the shortcuts with no key, silently.
