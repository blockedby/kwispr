
# Appended to realtime/Containerfile by CI. Compiles the dependencies of both
# feature sets against empty crates, so this layer changes only with the
# toolchain, the manifests, the lockfile or this recipe.
# No debug info: it would not fit the runner's disk and the Actions cache.
ENV CARGO_TARGET_DIR=/opt/cargo-target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
WORKDIR /repo/realtime
COPY Cargo.toml Cargo.lock ./
COPY live-dictation/Cargo.toml live-dictation/
COPY speech-core/Cargo.toml speech-core/
COPY text-cleanup/Cargo.toml text-cleanup/
RUN mkdir -p live-dictation/src speech-core/src/bin text-cleanup/src && \
    printf 'fn main() {}\n' | tee live-dictation/src/main.rs speech-core/src/bin/engine.rs >/dev/null && \
    touch speech-core/src/lib.rs text-cleanup/src/lib.rs && \
    for features in '' speech-core/transcribe-cpp; do \
        cargo test --locked --no-run --features "$features" && \
        cargo clippy --locked --all-targets --features "$features" || exit 1; \
    done && \
    # The stubs are newer than a fresh checkout: cargo would take their output for current.
    cargo clean -p live-dictation -p speech-core -p text-cleanup && \
    # CMake's intermediates; the built libraries stay in out/lib.
    find "$CARGO_TARGET_DIR" -type d -path '*transcribe-cpp-sys*/out/build' -prune -exec rm -rf {} +
