
ENV CARGO_TARGET_DIR=/opt/cargo-target CARGO_INCREMENTAL=0
COPY Cargo.toml Cargo.lock ./
COPY vendor ./vendor
RUN mkdir src && printf 'fn main() {}\n' > src/main.rs && \
    cargo build --locked && cargo clean -p kwispr-local-stt && \
    prefix=$(dirname "$(dirname "$(find "$CARGO_TARGET_DIR" -path '*/out/lib/transcribe-link.json' -print -quit)")") && \
    test -f "$prefix/lib/transcribe-link.json" && ln -s "$prefix" /opt/transcribe && \
    rm -rf "$prefix/build"
ENV TRANSCRIBE_DIR=/opt/transcribe
