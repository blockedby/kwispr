#!/usr/bin/env python3
"""How well speakers are told apart, on recordings where it is known who spoke when.

`videos` takes hand-corrected Label Studio exports, such as those of the public
`leshinsky/ru-youtube-diarization` set, with the audio beside them. `make` joins
single-speaker clips `d_<speaker>_*.wav` (16 kHz mono, as in the single sources of
`acidcoma/ru_librispeech_for_speaker_separation`) for what the videos cannot show: more
people, alike voices, an hour, music. Joined read speech is far easier than conversation.
Needs numpy, scipy and ffmpeg. Keep OUT out of the repository.

    speaker-bench.py videos EXPORT_DIR OUT EXPORT.json...
    speaker-bench.py make CLIPS OUT
    speaker-bench.py run OUT ENGINE_DIR DIARIZER.gguf ASR.gguf [--device cpu|card|...]
    KWISPR_SPEAKER_BENCH=OUT cargo test -p live-dictation speaker_bench -- --ignored
    speaker-bench.py score OUT
"""
import argparse, collections, glob, json, os, struct, subprocess, threading, time, wave
import numpy as np
from scipy.optimize import linear_sum_assignment

RATE = 16000
# Speakers in order of pitch; the first five are men, so four of them are alike.
MEN, WOMEN = ["13587", "4372", "2826", "295", "4471"], ["5548", "4091", "3056"]


def load(path):
    with wave.open(path) as w:
        assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (RATE, 1, 2)
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float32) / 32768


def speech(x):
    """Stretches of speech in a clean clip, in samples; pauses under 0.3 s belong to them."""
    n = RATE // 50
    level = np.array([np.sqrt(np.mean(x[i:i + n] ** 2)) for i in range(0, len(x), n)])
    out = []
    for i in np.flatnonzero(level > max(np.percentile(level, 95) * 0.05, 1e-3)):
        if out and i * n - out[-1][1] < 0.3 * RATE:
            out[-1][1] = min(len(x), (i + 1) * n)
        else:
            out.append([i * n, min(len(x), (i + 1) * n)])
    return out


def music(n, rng):
    """Chords over a beat with some hiss."""
    out, beat = np.zeros(n, np.float32), RATE // 2
    for i in range(0, n, 4 * beat):
        t = np.arange(min(4 * beat, n - i)) / RATE
        root = 110 * 2 ** (rng.choice([0, 3, 5, 7, 10]) / 12)
        out[i:i + len(t)] = sum(np.sin(2 * np.pi * root * m * k * t) / k
                                for m in (1, 1.26, 1.5, 2) for k in (1, 2, 3))
    out += 2 * rng.standard_normal(n) * np.exp(-(np.arange(n) % beat) / 800)
    return out + 0.3 * rng.standard_normal(n)


def make(clips, out):
    os.makedirs(out, exist_ok=True)
    by = collections.defaultdict(list)
    for path in sorted(glob.glob(os.path.join(clips, "d_*.wav"))):
        by[os.path.basename(path).split("_")[1]].append(path)

    def build(name, who, seconds, snr=None, seed=1):
        rng = np.random.default_rng(seed)
        queues = {s: [load(p) for p in by[s]] for s in who}
        gain = {s: 10 ** (rng.uniform(-5, 3) / 20) for s in who}
        used, pieces, at, last, end = collections.Counter(), [], 0, None, 0
        while at < seconds * RATE:
            # Everybody gets a turn early on, then anybody but who just spoke.
            unheard = [s for s in who if not used[s]]
            s = unheard[0] if unheard else rng.choice([s for s in who if s != last])
            x = queues[s][used[s] % len(queues[s])] * gain[s]
            used[s] += 1
            gap = rng.uniform(0.2, 1.2)
            start = max(0, end + int(gap * RATE))
            pieces.append((start, s, x))
            end, last, at = start + len(x), s, start + len(x)
        mix = np.zeros(max(a + len(x) for a, _, x in pieces), np.float32)
        truth = []
        for start, s, x in pieces:
            mix[start:start + len(x)] += x
            truth += [(s, start + a, start + b) for a, b in speech(x)]
        if snr is not None:
            noise = music(len(mix), rng)
            talking = np.concatenate([mix[a:b] for _, a, b in truth])
            noise *= np.sqrt(np.mean(talking ** 2) / np.mean(noise ** 2)) / 10 ** (snr / 20)
            mix = mix + noise
        mix *= min(1, 0.98 / np.abs(mix).max())
        with wave.open(f"{out}/{name}.wav", "wb") as w:
            w.setparams((1, 2, RATE, 0, "NONE", ""))
            w.writeframes((mix * 32767).astype(np.int16).tobytes())
        with open(f"{out}/{name}.ref.tsv", "w") as f:
            f.writelines(f"{s}\t{a * 1000 // RATE}\t{b * 1000 // RATE}\n" for s, a, b in truth)
        print(name, len(who), "speakers", round(len(mix) / RATE), "s")

    build("two-men", ["2826", "295"], 240, seed=4)
    build("four", ["13587", "4372", "295", "4471"], 360, seed=5)
    build("four-music", ["13587", "4372", "295", "4471"], 360, snr=10, seed=5)
    build("eight", MEN + WOMEN, 480, seed=7)
    # Longer than the clips: they come round again.
    build("hour", ["13587", "2826", "4471", "4091"], 3600, seed=8)


def videos(directory, out, exports):
    """The corrected annotations, never the machine's predictions they began as."""
    os.makedirs(out, exist_ok=True)
    for export in exports:
        with open(os.path.join(directory, export)) as f:
            tasks = json.load(f)
        for task in tasks:
            name = os.path.basename(task["data"]["audio"]).rsplit(".", 1)[0]
            # Exports name the file with a prefix of their own at times.
            audio = next(a for a in glob.glob(os.path.join(directory, "*.opus"))
                         if name.endswith(os.path.basename(a)[:-5]))
            name = os.path.basename(audio)[:-5]
            subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", "-i", audio,
                            "-ar", str(RATE), "-ac", "1", f"{out}/{name}.wav"], check=True)
            with open(f"{out}/{name}.ref.tsv", "w") as f:
                for r in task["annotations"][0]["result"]:
                    v = r["value"]
                    for label in v.get("labels", []):
                        f.write(f"{label}\t{int(v['start'] * 1000)}\t{int(v['end'] * 1000)}\n")


def memory_mib(pid):
    """Of a process now: resident host memory, NVIDIA memory, other GPU memory."""
    host = nvidia = 0
    with open(f"/proc/{pid}/status") as f:
        host = next((int(l.split()[1]) / 1024 for l in f if l.startswith("VmRSS")), 0)
    try:
        text = subprocess.run(["nvidia-smi", "-q", "-d", "PIDS"], capture_output=True, text=True).stdout
        mine = False
        for line in text.splitlines():
            key, _, value = (p.strip() for p in line.partition(":"))
            if key == "Process ID":
                mine = value == str(pid)
            elif key == "Used GPU Memory" and mine:
                nvidia = max(nvidia, int(value.split()[0]))
    except OSError:
        pass
    drm = {}
    for info in glob.glob(f"/proc/{pid}/fdinfo/*"):
        try:
            with open(info) as f:
                fields = dict(l.rstrip().split(":\t", 1) for l in f if ":\t" in l)
        except OSError:
            continue
        if fields.get("drm-driver") == "amdgpu":
            drm[fields["drm-client-id"]] = sum(
                int(fields.get(k, "0").split()[0]) for k in ("drm-memory-vram", "drm-memory-gtt")) / 1024
    return host, nvidia, sum(drm.values())


class Engine:
    def __init__(self, directory, kind, model, device, memory=False):
        env = dict(os.environ, LD_LIBRARY_PATH=f"{directory}/engine-lib")
        if device == "cpu":
            env["KWISPR_ENGINE_DEVICE"] = "cpu"
        else:
            lines = subprocess.run([f"{directory}/kwispr-engine", "--devices"], env=env,
                                   capture_output=True, text=True).stdout.splitlines()
            found = next(l.split("\t") for l in lines if l.startswith(device))
            device = f"card|{found[1]}|{found[2]}|{found[5]}"
        self.p = subprocess.Popen([f"{directory}/kwispr-engine"], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.peak, self.stop = [0, 0, 0], False
        self.watch = threading.Thread(target=self.sample) if memory else None
        if self.watch:
            self.watch.start()
        self.ask(kind, "\0".join([model, "ru" if kind == b"L" else "", "0", "0", device]).encode())

    def sample(self):
        while not self.stop:
            try:
                self.peak = [max(a, b) for a, b in zip(self.peak, memory_mib(self.p.pid))]
            except OSError:
                return
            time.sleep(0.05)

    def ask(self, kind, payload=b""):
        self.p.stdin.write(kind + struct.pack("<I", len(payload)) + payload)
        self.p.stdin.flush()
        head = self.p.stdout.read(5)
        reply = self.p.stdout.read(struct.unpack("<I", head[1:])[0])
        if head[:1] != b"O":
            raise RuntimeError(reply.decode(errors="replace"))
        return reply

    def close(self):
        self.stop = True
        if self.watch:
            self.watch.join()
        self.p.stdin.close()
        self.p.wait()


def turns(engine, x):
    for i in range(0, len(x), 20 * RATE):
        engine.ask(b"P", x[i:i + 20 * RATE].astype("<f4").tobytes())
    return [t for t in struct.iter_unpack("<IQQ", engine.ask(b"F"))]


def words(engine, x):
    """As the app does it: pieces of at most 20 s, cut at a quiet place."""
    out, at, window = [], 0, RATE // 10
    while at < len(x):
        end = len(x)
        if end - at > 20 * RATE:
            end = min(range(at + 15 * RATE, at + 20 * RATE - window, window),
                      key=lambda i: np.sum(x[i:i + window] ** 2)) + window // 2
        engine.ask(b"R")
        engine.ask(b"P", x[at:end].astype("<f4").tobytes())
        data, offset = engine.ask(b"F"), at * 1000 // RATE
        while data:
            _, _, _, _, length, _, _ = struct.unpack_from("<BIIIIQQ", data)
            data = data[33 + length:]
            count, data = struct.unpack_from("<I", data)[0], data[4:]
            for _ in range(count):
                start, stop, size = struct.unpack_from("<QQI", data)
                out.append((offset + start, offset + stop, data[20:20 + size].decode()))
                data = data[20 + size:]
        at = end
    return out


def run(out, directory, diarizer, asr, device, only):
    recognizer = Engine(directory, b"L", asr, "card") if asr != "-" else None
    for path in sorted(glob.glob(f"{out}/*.wav")):
        name = os.path.basename(path)[:-4]
        if only and name not in only:
            continue
        x = load(path)
        engine = Engine(directory, b"D", diarizer, device, memory=True)
        started = time.monotonic()
        found = turns(engine, x)
        took = time.monotonic() - started
        engine.close()
        print(f"{name} {device}: {len(x) / RATE:.0f} s in {took:.1f} s = {len(x) / RATE / took:.0f}x; "
              "peak MiB host {:.0f}, nvidia {:.0f}, amd {:.0f}".format(*engine.peak), flush=True)
        with open(f"{out}/{name}.turns.tsv", "w") as f:
            f.writelines(f"{s}\t{a}\t{b}\n" for s, a, b in found)
        if recognizer:
            with open(f"{out}/{name}.words.tsv", "w") as f:
                f.writelines(f"{a}\t{b}\t{w}\n" for a, b, w in words(recognizer, x))
    if recognizer:
        recognizer.close()


def rows(path):
    with open(path) as f:
        return [l.rstrip("\n").split("\t") for l in f]


def score(out, collar):
    for path in sorted(glob.glob(f"{out}/*.ref.tsv")):
        name = os.path.basename(path)[:-8]
        if not os.path.exists(f"{out}/{name}.turns.tsv"):
            continue
        ref = [(s, int(a), int(b)) for s, a, b in rows(path)]
        hyp = [(int(s), int(a), int(b)) for s, a, b in rows(f"{out}/{name}.turns.tsv")]
        frames = max(t[2] for t in ref + hyp) // 10 + 1
        people, found = sorted({t[0] for t in ref}), sorted({t[0] for t in hyp})
        r, h = np.zeros((len(people), frames), bool), np.zeros((len(found), frames), bool)
        keep = np.ones(frames, bool)
        for s, a, b in ref:
            r[people.index(s), a // 10:b // 10] = True
            for edge in (a, b):
                keep[max(0, (edge - collar) // 10):(edge + collar) // 10] = False
        for s, a, b in hyp:
            h[found.index(s), a // 10:b // 10] = True
        shared = (r[:, keep].astype(np.float32) @ h[:, keep].astype(np.float32).T)
        pairs = dict((found[j], people[i]) for i, j in zip(*linear_sum_assignment(-shared)))
        nr, nh = r[:, keep].sum(0), h[:, keep].sum(0)
        right = sum((r[people.index(p), keep] & h[found.index(i), keep]).sum() for i, p in pairs.items())
        total = nr.sum()
        miss = np.maximum(nr - nh, 0).sum() / total * 100
        false = np.maximum(nh - nr, 0).sum() / total * 100
        confused = (np.minimum(nr, nh).sum() - right) / total * 100
        line = (f"{name}: DER {miss + false + confused:.1f} (miss {miss:.1f}, false {false:.1f}, "
                f"confused {confused:.1f}); speakers {len(found)}/{len(people)}")
        said_path = f"{out}/{name}.said.tsv"
        if os.path.exists(said_path):
            said = rows(said_path)
            ids = {int(n): int(i) for n, i in (p.split(":") for p in said[0][0].split())}
            good = all_words = 0
            wrong = []
            for k, (a, b, number, text) in enumerate(said[1:]):
                a, b = int(a), max(int(b), int(a) + 1)
                cover = collections.Counter()
                for s, start, stop in ref:
                    if min(b, stop) > max(a, start):
                        cover[s] += min(b, stop) - max(a, start)
                if not cover:
                    continue
                truth = {s for s, c in cover.items() if c * 2 >= b - a} or {cover.most_common(1)[0][0]}
                all_words += 1
                if pairs.get(ids.get(int(number or 0))) in truth:
                    good += 1
                else:
                    wrong.append(k)
            line += f"; words {good / all_words * 100:.1f}% of {all_words}, numbers {len(ids)}"
        # Whether each person keeps the model's id in every ten minutes.
        if frames > 60_000:
            back = {p: i for i, p in pairs.items()}
            kept = []
            for i, p in enumerate(people):
                for a in range(0, frames - 30_000, 60_000):
                    o = (h[:, a:a + 60_000] & r[i, a:a + 60_000]).sum(1)
                    if o.sum():
                        kept.append(found[int(o.argmax())] == back.get(p))
            line += f"; same id in {sum(kept)}/{len(kept)} ten-minute stretches"
        print(line)


if __name__ == "__main__":
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = a.add_subparsers(dest="command", required=True)
    m = sub.add_parser("make"); m.add_argument("clips"); m.add_argument("out")
    v = sub.add_parser("videos"); v.add_argument("directory"); v.add_argument("out")
    v.add_argument("exports", nargs="+")
    r = sub.add_parser("run")
    for n in ("out", "engine", "diarizer", "asr"):
        r.add_argument(n)
    r.add_argument("--device", default="card"); r.add_argument("--only", nargs="*")
    s = sub.add_parser("score"); s.add_argument("out"); s.add_argument("--collar", type=int, default=250)
    o = a.parse_args()
    if o.command == "make":
        make(o.clips, o.out)
    elif o.command == "videos":
        videos(o.directory, o.out, o.exports)
    elif o.command == "run":
        run(o.out, o.engine, o.diarizer, o.asr, o.device, o.only)
    else:
        score(o.out, o.collar)
