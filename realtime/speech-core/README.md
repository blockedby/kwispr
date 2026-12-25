# speech-core

Streaming speech recognition: push 16 kHz mono `f32` audio, get partial and final captions.
The first model is GigaAM-v4 RNNT (Russian, 160 ms right context), a port of
`GigaAmEngine.java` and the publication rules from ParaSlov's LocalCaptions.

Model weights are not part of this repository. A model directory holds `gigaam-mobile.bin`
and the four ONNX graphs it names. ONNX Runtime is loaded at run time from
`ORT_DYLIB_PATH` (developed against 1.32.0; the crate asks for API 24 or newer).

## GGUF models (feature `transcribe-cpp`)

`cpp` runs models through transcribe.cpp 0.6.0 (the crates.io `transcribe-cpp`, built from
source; the older KWispr in `rust-local-stt` keeps its own patched 0.4.0): streaming ones give
partials, the others recognize in `finish` (`live()` tells which). `remote` is the same trait over the
`kwispr-engine` child process, so the caller links no native code of it. `device` describes
the compute devices (`kwispr-engine --devices`) and remembers a chosen one. The engine's
libraries are gathered into `target/<profile>/engine-lib`; put that on `LD_LIBRARY_PATH`.

`cpp::CppDiarizer` (and `remote::RemoteDiarizer` over the same process) tells who speaks
when, with a diarization GGUF such as Nemotron-3-Diarization: up to 8 speakers. Audio is pushed
in pieces and is not kept, so there is no length limit and speaker ids hold for the whole
recording. `finish` returns the `Turn`s; the model takes no speaker count.

Measured with `../scripts/speaker-bench.py` (Nemotron-3-Diarization Q8_0, words from the full
GigaAM-v4): on three hand-corrected videos of three speakers from `leshinsky/ru-youtube-diarization`,
97.4 % (used for checking choices), 97.7 % and 87.5 % of words went to the right speaker, part of
the last figure being errors in the annotation. An hour takes 13 s on an RTX 3080 Ti (707 MiB of
its memory at most) and 73 s on the integrated AMD card or on 4 CPU threads.

## Build and test

It is a member of the `realtime/` workspace; from there:

```bash
./build-in-podman.sh test --release -p speech-core
./build-in-podman.sh build --release -p speech-core --example transcribe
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
`kwispr-engine` is built with `cuda` too and runs GigaAM-v4 on a card for the app
(`remote::RemoteSession::load_gigaam`).

`examples/parity.rs` dumps token ids, emission frames and the caption sequence as JSON lines
for comparison against the Java engine.
