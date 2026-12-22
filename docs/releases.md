# Releases, packages and CI

The version lives in the root [`VERSION`](../VERSION) file as plain
`MAJOR.MINOR.PATCH` (for example `1.1.0`). The Git tag adds a `v` prefix:
`v1.1.0`. CI never bumps the number itself.

## Releasing through a PR

1. Open a PR into `main` from a branch of this repository that:
   - changes `VERSION` to a number **higher than every existing `vX.Y.Z` tag**
     (`v1.0.0` already exists, so the first pipeline release is `1.0.1` or later);
   - adds non-empty release notes in `docs/releases/<VERSION>.md`.
2. Once the version is approved, add the **`release`** label *before* merging.
3. Merge the PR. Only this authorizes building and publishing the exact merge commit.
4. The release appears under GitHub Releases after every check, build and
   verification step has passed.

Nothing else publishes: merging without the label, adding the label to an
open or closed-unmerged PR, adding it after the merge, pushing to `main` or
pushing a tag all do nothing. Bump the patch number (`1.0.1`) for fixes and the
minor number (`1.1.0`) for new features.

## What the release workflow does

[`release.yml`](../.github/workflows/release.yml) runs on `pull_request: closed`
into `main` and only continues when the PR was merged and carries `release`.

1. **plan** – [`plan.py`](../scripts/release/plan.py) checks the event, label,
   base branch and repository, that the checkout is exactly
   `merge_commit_sha`, that the PR changed `VERSION`, that `VERSION` is plain
   semver above all stable tags, and that release notes exist.
2. **checks** – the full [CI workflow](../.github/workflows/ci.yml) on that commit.
3. **native** (matrix `arch`, `debian`) –
   [`native-packages.sh`](../scripts/release/native-packages.sh) creates the
   source archive with `git archive`, builds the package in a disposable
   builder container, then installs it into a *fresh* `archlinux:latest` or
   `debian:trixie` container (so build dependencies cannot hide missing
   runtime dependencies), runs [`installed-test.py`](../packaging/installed-test.py),
   reinstalls it and removes it again.
4. **publish** – [`assemble.py`](../scripts/release/assemble.py) verifies each
   matrix job's `SHA256SUMS`, that both jobs packaged the same commit, version
   and byte-identical source archive, and writes the public assets.
   [`publish.py`](../scripts/release/publish.py) refuses existing or superseded
   tags/releases, creates the annotated tag `v<VERSION>` on the merge commit,
   uploads everything to a **draft** release, downloads it again, verifies the
   SHA-256 of every byte against the local manifest and only then publishes.

A failure before publish creates no tag. If upload or verification fails
after the tag was created, the tag and draft are left for inspection; nothing
is overwritten or retried automatically. A source fix gets a new version.

The workflow uses `pull_request`, not `pull_request_target`. Release PRs must
come from a branch of this repository (fork PRs get a read-only token). If a
bot merges with `GITHUB_TOKEN`, GitHub may suppress the follow-up run, so merge
release PRs in the UI or as a maintainer.

## Release assets

The names are a contract shared with the self-update logic:

| Asset | Contents |
|---|---|
| `kwispr-<ver>-1-x86_64.pkg.tar.zst` | Arch Linux package |
| `kwispr_<ver>-1_amd64.deb` | Debian 13 (trixie) package |
| `kwispr-<ver>.tar.gz` | `git archive` of the tag, top directory `kwispr-<ver>/`, includes `VERSION` |
| `SHA256SUMS` | `sha256sum` format with bare file names, covering the three files above |

Verify a download with `sha256sum --check --ignore-missing SHA256SUMS`.
Build provenance (`SOURCE.json` with the commit, `BUILDER.txt` with the builder
image ID) stays in the workflow run artifacts for 7 days.

## What the packages install

Both packages install system-wide under `/usr` (the Arch package also has
[live dictation](#live-dictation-arch-package)):

| Path | Purpose |
|---|---|
| `/usr/bin/kwispr`, `/usr/bin/kde-whisper` | CLI and tray launchers (same as the CMake install) |
| `/usr/lib/kwispr/kde-whisper` | KDE tray/settings binary |
| `/usr/lib/kwispr/local-stt/` | Rust local STT runtime plus its `libtranscribe`/`libggml*` CPU and Vulkan modules |
| `/usr/lib/kwispr/start-local-stt` | Service launcher; reads the user's `config.env` at start |
| `/usr/lib/systemd/user/kwispr-local-stt.service` | Local STT **user** unit, shipped disabled |
| `/usr/share/kwispr/runtime/` | `kwispr.sh`, Python helpers, `kwispr_meetings/`, model catalog, sounds |
| `/usr/share/applications`, `metainfo`, `icons` | Desktop entry, AppStream metadata, icon |
| `/usr/share/kwispr/install.json` | `{"version":"<ver>","method":"pacman"\|"deb","prefix":"/usr"}` |

Runtime dependencies: Qt 6 base, KF6 CoreAddons/DBusAddons/GlobalAccel/
StatusNotifierItem, the Vulkan loader, Python 3, ffmpeg, curl, jq,
wl-clipboard, libnotify and the PulseAudio client tools (`libpulse` on Arch,
`pulseaudio-utils` on Debian). On Debian the shared-library dependencies are
computed by `dpkg-shlibdeps` from the shipped binaries. A Vulkan driver,
PipeWire's Pulse server and `ydotool` (auto-paste) are optional/recommended.
No models are bundled; each user downloads them into
`~/.local/share/kwispr/models`.

### Live dictation (Arch package)

[`kwispr-live`](../realtime/live-dictation/README.md), built from `realtime/` by
[`packaging/arch/live.sh`](../packaging/arch/live.sh):

| Path | Purpose |
|---|---|
| `/usr/bin/kwispr-live` | Link to the app |
| `/usr/lib/kwispr/live/bin/` | `kwispr-live` and `kwispr-engine` |
| `/usr/lib/kwispr/live/lib/engine/` | `libtranscribe` 0.6 and its `libggml*` CPU and Vulkan modules; separate from the 0.4 libraries in `local-stt/` |
| `/usr/lib/kwispr/live/lib/libonnxruntime.so*` | ONNX Runtime 1.32.0, CPU; a `PKGBUILD` source pinned by URL and SHA-256 |
| `/usr/share/applications/org.kwispr.Live.desktop`, `icons/…/kwispr-live.svg` | "Kwispr Live" menu entry and icon |
| `/usr/share/licenses/kwispr/live/` | Licences and attributions: font, word list, ONNX Runtime, transcribe.cpp, ggml |

It adds `wayland` and `libxkbcommon` to the dependencies. Optional ones:

- **KDE Plasma 6.4 or newer on Wayland** (`kwin`). Without KWin's
  `ext_data_control_v1` there is no clipboard, and no text can be delivered.
- **`ydotool`**, to paste. It is optional as for `kwispr.sh`; without it the
  overlay says «ydotool не установлен» and leaves the text in the clipboard.
- A **Vulkan driver**, for the overlay and for models that run on the GPU.

There is no Debian package of it: Debian 13 has KWin 6.3.6, which lacks
`ext_data_control_v1`, and the workspace needs a newer Rust than the Debian
builder's 1.90.0 (`ort` 1.92, `oo7` 1.95).

No unit and no autostart are added. Each user, once:

1. Starts **Kwispr Live** from the menu; autostart is a switch in its settings.
2. Downloads a model in the settings window.
3. Runs `systemctl --user enable --now ydotool.service`. `ydotoold` must listen
   on `/run/user/$UID/.ydotool_socket` and may need access to `/dev/uinput`
   (`./setup.sh` from a checkout sets both up).

Models, settings (`~/.config/kwispr/live.toml`) and the optional NVIDIA
component (`~/.local/share/kwispr-live/cuda`) stay in the user's directories and
survive removing the package.

#### Source installs

`install.sh`, and therefore `kwispr update` of a source install, installs Live
into `PREFIX/share/kwispr-live`, the layout and the code of
`realtime/scripts/setup-dev.sh` ([`live-lib.sh`](../realtime/scripts/live-lib.sh)).
With the default prefix that is the `setup-dev.sh` directory, so such a copy is
replaced: programs are renamed into place and a running app is left alone until
it is restarted. Models, `cuda/`, `verified.json`, `live.toml` and autostart
stay. `--uninstall` removes the programs only.

Without `--with-live` or `--without-live` each run decides from what is
installed, without needing a session: x86_64, KWin 6.4 or newer, and either a
copy already there, or a Plasma Wayland session file and no sign of an X11 or
non-KDE session. `--with-live` skips the session checks, not the KWin one.
The build uses the install's backend (Podman, native Arch with temporary
dependencies, or an existing build); missing Arch packages need
`--allow-package-install`, as for the rest. ONNX Runtime is downloaded and
checked against the pinned SHA-256. A failure leaves the rest installed and
the old copy of Live in place, and the next update tries again.

This matters for the update from 1.1.x: the installed updater passes only the
options it knows, so the new `install.sh` has to decide by itself.

`install.json` records `options.with_live` (`true` once asked for or installed,
`false` for `--without-live`, absent while the computer cannot run it) and:

```json
"live": {"status": "installed", "covered": true, "path": "PREFIX/share/kwispr-live", "version": "1.2.0"}
```

`status` is `installed`, `failed` or `skipped`; `covered` is false when
skipped; `version` is that of the programs this installer last put there.

#### Moving from a `setup-dev.sh` install to the package

A per-user install in `~/.local/share/kwispr-live` uses the same model and
settings paths as the package, so nothing has to be downloaded again. While both
are present, the per-user menu entry hides the packaged one and an existing
autostart entry keeps starting the per-user program, but `kwispr-live` in a
terminal is the packaged one. Only one copy runs at a time: starting the second
opens the settings of the running one.

To switch, quit the app (`kwispr-live ctl quit`), then remove only the programs:

```bash
rm -r ~/.local/share/kwispr-live/{bin,lib}
rm -rf ~/.local/share/kwispr-live/previous
rm ~/.local/share/applications/org.kwispr.Live.desktop \
   ~/.local/share/icons/hicolor/scalable/apps/kwispr-live.svg
rm -f ~/.config/autostart/org.kwispr.Live.desktop
```

Keep `model/`, `cuda/`, `verified.json` and `live.toml`. Start the app from the
menu and switch autostart on again if it was on. If `live.toml` was edited by
hand to set `ort_library` or `engine` to a per-user path, delete those lines.

Build notes: the Debian builder installs a pinned Rust toolchain with rustup
(1.90.0), because Debian 13's rustc 1.85 is older than the locked dependency
graph requires (`ort` needs 1.88). The Rust build downloads crates and the ONNX
Runtime prebuilt used by `ort` at build time, so builders need network access.

### Per-user setup after a package install

A package manager runs as root and must not touch home directories, so the
per-user steps `install.sh` performs are left to the user and the app:

| `install.sh` step | Package install |
|---|---|
| Config `~/.config/kwispr/config.env` | Created by **Kwispr Settings** on first save (same as a fresh `install.sh`). |
| Tray autostart | Start **KDE Whisper** from the app menu; enable login start in *System Settings → Autostart* or `cp /usr/share/applications/org.kwispr.KdeWhisper.desktop ~/.config/autostart/`. Nothing is autostarted system-wide. |
| Local STT unit | Shipped in `/usr/lib/systemd/user`; opt in with `systemctl --user enable --now kwispr-local-stt.service`. Defaults to `127.0.0.1:19650`; choose the local backend and a model in Settings, or `kwispr models download <slug>`. |
| Global shortcut | Registered by the tray through KGlobalAccel once it runs (or bind `kwispr toggle`). |
| Live dictation | See [above](#live-dictation-arch-package). |
| `ydotool`/uinput setup | Still via `./setup.sh` from a checkout, or your distribution's ydotool package. |

Settings, models and the recording cache are per-user and are not removed
when the package is uninstalled.

### Package vs. `~/.local` installs

`./install.sh` keeps working unchanged and installs into `~/.local`. Do not
mix both: `~/.local/bin` and `~/.config/systemd/user` take precedence over the
package's `/usr` files. To switch to the package, run `./install.sh --uninstall`
first (it keeps your config and models), then install the package.

## Manual package candidates

[**Manual native package candidates**](../.github/workflows/native-packages.yml)
is a `workflow_dispatch` workflow that builds and install-tests both packages
for any full commit SHA and a version such as `1.1.0-rc1`. It only uploads
workflow artifacts; it never tags or publishes. Candidate versions map to
`1.1.0rc1` (Arch) and `1.1.0~rc1` (Debian) so they sort before `1.1.0`.

## Continuous integration

[`ci.yml`](../.github/workflows/ci.yml) runs on every PR, on pushes to `main`,
manually, and as the `checks` stage of a release:

| Job | Runs | Where |
|---|---|---|
| `python (shell, installer, meetings, other)` | `python3 -m unittest` in four parallel, disjoint shards ([`python-tests.py`](../scripts/ci/python-tests.py)); the slow installer contract tests get their own shard | ubuntu-24.04 + Python 3.13, ffmpeg, jq |
| `kde-whisper` | `./kde-whisper/scripts/podman-test.sh` (CMake build + full ctest, offscreen Qt) | Arch container via Podman |
| `realtime` | `fmt --check`, then tests and clippy (warnings are errors) with and without `speech-core/transcribe-cpp` | Arch container from `realtime/Containerfile` |
| `rust-local-stt` | `cargo test --locked` in the `rust-local-stt/Containerfile` builder | Arch container via Podman |
| `lint` | actionlint for workflows, `bash -n` for shell scripts | ubuntu-24.04 |

On PRs, lint compares the entire tested merge tree against its base. Rust,
realtime and KDE skip unrelated changes; edits to the CI workflow, CI scripts or
shared model catalog run all three. Realtime also tracks `kwispr-models.py`,
which its tests run, and KDE its documentation and bundled files. Pushes to
`main`, manual runs and release checks always run all native suites, including
Vulkan. No PR build cache or package binaries feed release builds.

KDE PR checks install the same Arch dependencies in a disposable Podman
container and run the full suite there, without saving a builder image. The
previous image cache took 2m18s just to materialize the warm builder.
Against a 2m08s uncached baseline, KDE finished in 1m44s and 1m33s in
the two attempts of run `48123482870` (whole CI: 2m52s and 4m02s).

Rust PR checks use Docker BuildKit's GitHub Actions cache for the Arch
builder layers, Cargo downloads, compiled dependencies and the full native
Vulkan/CPU install in a layer keyed by its parent toolchain image, manifests,
lockfile, vendored sources and CI recipe. The test step mounts the actual
checkout read-only and always recompiles the application and runs its tests.
The Rust job went from 8m03s uncached to 2m16s warm. Neither native job
requires registry credentials or package write permissions.

The realtime job caches its builder the same way (scope `realtime-deps`), with
the dependencies of both feature sets compiled in one layer
([`realtime-deps.containerfile`](../scripts/ci/realtime-deps.containerfile)).
One job with one image stores the shared crates once. It builds without debug
info, drops the CMake intermediates of `transcribe.cpp` and removes unused SDKs
from the runner, to fit its disk and the repository's 10 GB cache quota, which
both Rust caches share. GitHub evicts the least recently used entries beyond it.

Native packages are **not** built on every PR (each takes tens of minutes);
they run in the release workflow and in the manual candidates workflow.

## Reproducing locally

```bash
python3 -m unittest tests/test_release_workflow.py        # release scripts
python3 scripts/ci/python-tests.py --list                 # CI shards
python3 scripts/ci/python-tests.py shell                  # one shard
# Needs a clean, committed tree. Uses docker if usable, else podman.
KWISPR_CONTAINER_ENGINE=podman bash scripts/release/native-packages.sh arch 1.1.0-rc1 /tmp/kwispr-arch
KWISPR_CONTAINER_ENGINE=podman bash scripts/release/native-packages.sh debian 1.1.0-rc1 /tmp/kwispr-debian
```

Behind a proxy that listens only on the host's `127.0.0.1`, add
`KWISPR_CONTAINER_NETWORK=host` so containers can reach it.
