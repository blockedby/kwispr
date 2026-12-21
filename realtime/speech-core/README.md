# speech-core

Streaming speech recognition: push 16 kHz mono `f32` audio, get partial and final captions.
The first model is GigaAM-v4 RNNT (Russian, 160 ms right context), a port of
`GigaAmEngine.java` and the publication rules from ParaSlov's LocalCaptions.

Model weights are not part of this repository. A model directory holds `gigaam-mobile.bin`
and the four ONNX graphs it names. ONNX Runtime is loaded at run time from
`ORT_DYLIB_PATH` (developed against 1.32.0; the crate asks for API 24 or newer).

## Build and test

From the repository root, with the Podman builder described in `AGENTS.md`
(`--network host` is only needed behind a loopback proxy):

```bash
podman run --rm --network host \
  -v "$PWD/realtime/speech-core":/work:Z \
  -v "$HOME/.cache/kwispr-rt-asr/cargo":/cargo:Z -e CARGO_HOME=/cargo \
  -v "$HOME/.cache/kwispr-rt-asr/target":/target:Z -e CARGO_TARGET_DIR=/target \
  -w /work kwispr-local-stt-builder cargo test --release
```

Tests need no model or ONNX Runtime.

## Try it

```bash
# add --features cuda to the build for --device cuda
ORT_DYLIB_PATH=/path/libonnxruntime.so transcribe --model MODEL_DIR --threads 4 file.wav
```

It prints captions and a JSON line with load, per-push and `finish` timings.
The CUDA device also needs a CUDA build of ONNX Runtime, the CUDA 13 libraries and cuDNN 9
on `LD_LIBRARY_PATH`. The `int8` main graph is meant for CPU; use the FP32 graph on a GPU.

`examples/parity.rs` dumps token ids, emission frames and the caption sequence as JSON lines
for comparison against the Java engine.
