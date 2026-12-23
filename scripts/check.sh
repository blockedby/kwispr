#!/usr/bin/env bash
# Runs every check of the repository on this computer. GitHub runs none by itself.
#
#   scripts/check.sh [GROUP...]
#
# Groups: lint shell installer meetings other realtime kde rust. Without arguments
# all of them run, side by side; the logs stay in the directory printed at the end.
# JOBS limits the compiler jobs of each Rust group (4): more of them slow the installer
# tests into their time limits.
set -uo pipefail
export JOBS=${JOBS:-4}
cd "$(dirname "$0")/.." || exit 1

all=(lint shell installer meetings other realtime kde rust)
groups=("$@")
[[ $# -gt 0 ]] || groups=("${all[@]}")
for group in "${groups[@]}"; do
  [[ " ${all[*]} " == *" $group "* ]] || { echo "unknown group: $group (${all[*]})" >&2; exit 2; }
done

run_python() {
  # A version manager's shim in front of python3 makes the installer tests time out.
  # Background jobs ignore SIGINT, which a test sends to the installer: undo that.
  PATH=/usr/bin:$PATH env --default-signal=INT python3 scripts/ci/python-tests.py "$1"
}

run_lint() {
  local script
  podman run --rm -v "$PWD":/repo:ro -w /repo docker.io/rhysd/actionlint:1.7.7 -color || return
  for script in kwispr.sh install.sh setup.sh packaging/*/*.sh packaging/common/start-local-stt \
    scripts/*.sh scripts/release/*.sh realtime/*.sh realtime/scripts/*.sh; do
    bash -n "$script" || return
  done
}

run_realtime() {
  local features=(--features speech-core/transcribe-cpp)
  cd realtime &&
    ./build-in-podman.sh fmt --check &&
    ./build-in-podman.sh test --locked &&
    ./build-in-podman.sh test --locked "${features[@]}" &&
    ./build-in-podman.sh clippy --locked --all-targets -- -D warnings &&
    ./build-in-podman.sh clippy --locked --all-targets "${features[@]}" -- -D warnings
}

run_rust() {
  # shellcheck source=scripts/podman-network.sh
  source scripts/podman-network.sh && kwispr_podman_network_args || return
  podman image exists kwispr-local-stt-builder || ./rust-local-stt/build-in-podman.sh || return
  podman run "${podman_network_args[@]}" --rm -e CARGO_BUILD_JOBS="$JOBS" -v "$PWD":/work:Z \
    kwispr-local-stt-builder cargo test --locked
}

run_group() {
  case $1 in
    lint) run_lint ;;
    realtime) run_realtime ;;
    kde) ./kde-whisper/scripts/podman-test.sh ;;
    rust) run_rust ;;
    *) run_python "$1" ;;
  esac
}

logs=$(mktemp -d "${TMPDIR:-/tmp}/kwispr-check.XXXXXX")
declare -A pids
for group in "${groups[@]}"; do
  (run_group "$group") >"$logs/$group.log" 2>&1 &
  pids[$group]=$!
done
failed=0
for group in "${groups[@]}"; do
  if wait "${pids[$group]}"; then
    echo "ok      $group"
  else
    failed=1
    echo "FAILED  $group"
    tail -n 30 "$logs/$group.log" | sed 's/^/        /'
  fi
done
echo "logs: $logs"
exit "$failed"
