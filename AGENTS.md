# Agent instructions for Kwispr

## Branches and pull requests

- `main` is the integration and release branch. Branch from an up-to-date `origin/main` and open pull requests into `main`. `openrouter-backend` is historical; do not target it.
- `origin` (`blockedby/kwispr`) is this project. `upstream` is the repository it was forked from; do not push or open pull requests there.
- Use a dedicated git worktree per task. Do not edit the main checkout from several agents, and leave other worktrees and their uncommitted changes alone.
- Name branches by kind: `feat/…`, `fix/…`, `ci/…`, `docs/…`, `release/<version>`. Title pull requests the same way: `fix(meetings): …`. They are squash-merged, so the title becomes the commit subject on `main`.
- Keep changes small and scoped to the task, and commit only after verification passes.
- The repository is public. Before committing, inspect the staged diff and file list: no keys, `.env` files, recordings, personal data, model weights or built binaries.

## Releases

A merge into `main` publishes nothing by itself. A release is a separate pull request that raises `VERSION`, adds `docs/releases/<version>.md` and carries the `release` label before it is merged; GitHub then builds and publishes it without testing the code, so run the full `scripts/check.sh` first. Bump the version, add the label or merge a release only when the user asks for one.

Read [docs/releases.md](docs/releases.md) before touching a release, `VERSION`, `packaging/`, `scripts/release/` or the workflows. Release asset names are a contract with self-update (`kwispr-update.py`).

## Repository map

| Path | What it is |
|---|---|
| `kwispr.sh` | Command-line dictation: record, transcribe, paste |
| `kwispr-*.py`, `kwispr_meetings/` | Python helpers: models, audio files, meetings, self-update |
| `kde-whisper/` | KDE tray and settings app (Qt 6, KF6, CMake) |
| `rust-local-stt/` | Local speech-to-text server; its `vendor/` holds patched `transcribe-cpp` crates |
| `models/local-stt-catalog.json` | Model catalogue shared by the CLI, the KDE app and the Rust server |
| `install.sh`, `setup.sh`, `packaging/` | Per-user install, and the Arch and Debian packages |
| `tests/`, `test_kwispr_models.py` | Python tests |

A directory may have its own `AGENTS.md`; read it before changing files there.

## Behaviour to preserve

- `kwispr.sh` is the reliable dictation path. Do not break it while working on the KDE app or native features.
- Keep existing defaults. Put new behaviour behind a setting that is off by default, unless the user asks otherwise.
- User settings live in `~/.config/kwispr/config.env`, which can contain API keys. Do not print, copy or commit it.
- Changes to `rust-local-stt/vendor/` must be recorded as described in [its README](rust-local-stt/vendor/README.md).

## Builds and tests

Prefer the Podman wrappers: the host may lack Rust, CMake, Qt/KF6 or Vulkan headers, even if a local build directory exists. A host failure over a missing system dependency, such as `Vulkan_INCLUDE_DIR`, is not a code failure until the Podman path has been tried.

The wrappers handle a proxy on the host's loopback address through `scripts/podman-network.sh`; use it in any new wrapper.

### Shell and Python

Run the tests for what you changed, then the groups it can affect:

```bash
python3 -m unittest tests/test_kwispr_sh_contract.py
python3 scripts/ci/python-tests.py --list
python3 scripts/ci/python-tests.py shell      # or installer, meetings, other
```

The groups together are the full suite and can run in parallel. `installer` is slow. Use Python 3.13 and jq 1.8.2; jq 1.8.1 and older fail a prompt-length test.

### KDE Whisper

```bash
./kde-whisper/scripts/podman-test.sh
./kde-whisper/scripts/podman-test.sh -R <CTestName>
```

### Local STT server

```bash
./rust-local-stt/build-in-podman.sh           # release build
```

Tests, in the builder image that the script creates:

```bash
source scripts/podman-network.sh && kwispr_podman_network_args
podman run "${podman_network_args[@]}" --rm -v "$PWD":/work:Z \
  kwispr-local-stt-builder cargo test --locked
```

### Before a merge

GitHub runs no checks by itself: not for pull requests, not for `main`, not before a release. Run all of them here on the commit that is to be merged, and put the result into the pull request:

```bash
scripts/check.sh                  # everything, side by side
scripts/check.sh realtime lint    # some groups
```

A pull request that raises `VERSION` needs the full run on its final commit. Native packages are built on GitHub only for releases and manual candidates. See [docs/releases.md](docs/releases.md#checks).

## Reporting

Give the exact commands you ran and their results. Say plainly what failed, what was skipped and what was not tested.
