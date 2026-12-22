#!/usr/bin/env python3
"""How often a remembered voice is recognized, and how often somebody else is taken for it.

Identities are the single-speaker clips `d_<speaker>_*.wav` of the public
`acidcoma/ru_librispeech_for_speaker_separation` set and the contributors of Russian
VoxForge archives `<name>-<date>-<id>.tgz`. A voice is stored from one half of a person's
recordings (other sessions, for VoxForge) and looked for in the other half, also with music
and as through a poor microphone in a room. Thresholds are chosen on half of the people
and reported on the rest. Videos prepared by `speaker-bench.py videos` check them on real
talk. Needs numpy and scipy. Keep OUT out of the repository.

    voice-bench.py make OUT --clips DIR --voxforge DIR [--videos DIR]
    KWISPR_VOICE_BENCH=OUT KWISPR_VOICE_MODEL=redimnet2-b3-vox2-lm.onnx \\
        cargo test -p live-dictation voice_bench -- --ignored
    voice-bench.py score OUT
"""
import argparse, collections, glob, itertools, json, os, tarfile, wave
import numpy as np
from scipy.signal import butter, fftconvolve, sosfilt

RATE = 16000


def load(path):
    with wave.open(path) as w:
        assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (RATE, 1, 2), path
        return np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float32) / 32768


def music(x, rng):
    """Chords and hiss 10 dB under the speech."""
    t = np.arange(len(x)) / RATE
    root = 110 * 2 ** (rng.choice([0, 3, 5, 7, 10]) / 12)
    noise = sum(np.sin(2 * np.pi * root * m * k * t) / k for m in (1, 1.26, 1.5, 2) for k in (1, 2, 3))
    noise = noise + 0.5 * rng.standard_normal(len(x))
    return x + noise * np.sqrt(np.mean(x ** 2) / np.mean(noise ** 2) / 10)


def microphone(x, rng):
    """A narrow band, a small room and hiss: an imitation, not another device."""
    room = rng.standard_normal(RATE // 4) * np.exp(-np.arange(RATE // 4) / 700)
    room[0] = 8
    y = fftconvolve(x, room)[:len(x)]
    y = sosfilt(butter(4, [250, 3800], "bandpass", fs=RATE, output="sos"), y)
    y *= np.sqrt(np.mean(x ** 2) / np.mean(y ** 2))
    return y + rng.standard_normal(len(x)) * np.sqrt(np.mean(x ** 2) / 100)


CONDITIONS = {"clean": lambda x, rng: x, "music": music, "microphone": microphone}


def make(out, clips, voxforge, videos):
    os.makedirs(out, exist_ok=True)
    rng = np.random.default_rng(1)
    pools = {}  # person -> (to store from, to recognize)
    by = collections.defaultdict(list)
    for path in sorted(glob.glob(f"{clips}/d_*.wav")):
        by[os.path.basename(path).split("_")[1]].append(path)
    for person, paths in by.items():
        pools[person] = (paths[:25], paths[25:])
    sessions = collections.defaultdict(list)
    for archive in sorted(glob.glob(f"{voxforge}/*.tgz")):
        name = os.path.basename(archive)[:-4]
        folder = f"{out}/voxforge/{name}"
        with tarfile.open(archive) as tar:
            tar.extractall(folder, filter="data")
        found = sorted(glob.glob(f"{folder}/**/*.wav", recursive=True))
        if found:
            sessions[name.split("-")[0].lower()].append(found)
    for person, of in sessions.items():
        if len(of) > 1:
            half = len(of) // 2
            pools[person] = tuple(sum(part, []) for part in (of[:half], of[half:]))

    files, trials = [], []

    def stretch(x):
        files.append(f"s{len(files)}.f32")
        np.clip(x[:6 * RATE], -1, 1).astype("<f4").tofile(f"{out}/{files[-1]}")
        return len(files) - 1

    def long_enough(paths):
        return [x for x in map(load, paths) if len(x) >= RATE * 3 // 2]

    for person, (stored, heard) in sorted(pools.items()):
        stored, heard = long_enough(stored), long_enough(heard)
        rng.shuffle(stored)
        rng.shuffle(heard)
        kept = [stretch(x) for x in stored[:6]]
        probes = []
        at = 0
        while at + 2 <= len(heard) and len(probes) < 8:
            count = int(rng.integers(2, 7))
            probes.append(heard[at:at + count])
            at += count
        for condition, change in CONDITIONS.items():
            for probe in probes:
                if len(probe) >= 2:
                    trials.append({"person": person, "set": "corpus", "condition": condition,
                                   "probe": [stretch(change(x, rng)) for x in probe]})
        trials.append({"person": person, "set": "corpus", "stored": kept})

    for ref in sorted(glob.glob(f"{videos}/*.ref.tsv")) if videos else []:
        name = os.path.basename(ref)[:-8]
        x = load(f"{videos}/{name}.wav")
        turns = [(l.split("\t")[0], int(l.split("\t")[1]), int(l.split("\t")[2])) for l in open(ref)]
        for speaker in sorted({t[0] for t in turns}):
            alone = [(a, min(b, a + 6000)) for s, a, b in turns if s == speaker and b - a >= 1500
                     and not any(o != s and c < b and d > a for o, c, d in turns)]
            half = len(alone) // 2
            cut = lambda part: [stretch(x[a * 16:b * 16]) for a, b in
                                [part[i * len(part) // min(6, len(part))] for i in range(min(6, len(part)))]]
            if half < 2:
                continue
            person = f"{name}:{speaker}"
            trials.append({"person": person, "set": "video", "stored": cut(alone[:half])})
            trials.append({"person": person, "set": "video", "condition": "clean",
                           "probe": cut(alone[half:])})

    open(f"{out}/list", "w").write("".join(f + "\n" for f in files))
    json.dump(trials, open(f"{out}/trials.json", "w"))
    print(len(pools), "people,", len(files), "stretches")


def score(out):
    prints = np.fromfile(f"{out}/prints", "<f4").reshape(-1, 192)
    trials = json.load(open(f"{out}/trials.json"))
    kept = {t["person"]: prints[t["stored"]] for t in trials if "stored" in t}
    probes = [t for t in trials if "probe" in t]
    for t in probes:
        heard = prints[t["probe"]]
        t["scores"] = {p: float((heard @ k.T).max(1).mean()) for p, k in kept.items()}
    people = sorted({t["person"] for t in probes if t["set"] == "corpus"})
    # Half of each corpus to choose on, half to report.
    halves = [[p for kind in (str.isdigit, lambda p: not p.isdigit())
               for p in [q for q in people if kind(q)][h::2]] for h in (0, 1)]

    def rates(group, condition, similarity, lead):
        """Every choice of half the group as the remembered ones; the rest are strangers."""
        n = collections.Counter()
        mine = [t for t in probes if t["person"] in group and t["condition"] == condition]
        for known in itertools.combinations(group, len(group) // 2):
            for t in mine:
                best = sorted(((t["scores"][p], p) for p in known), reverse=True)
                named = best[0][1] if (best[0][0] >= similarity
                                       and best[0][0] - best[1][0] >= lead) else None
                if t["person"] in known:
                    n["known"] += 1
                    n["right"] += named == t["person"]
                    n["wrong"] += named not in (None, t["person"])
                else:
                    n["strangers"] += 1
                    n["taken"] += named is not None
        return tuple(100 * n[a] / n[b] for a, b in
                     (("right", "known"), ("wrong", "known"), ("taken", "strangers")))

    for h, group in enumerate(halves):
        genuine = [t["scores"][t["person"]] for t in probes if t["person"] in group]
        impostor = [s for t in probes if t["person"] in group
                    for p, s in t["scores"].items() if p in group and p != t["person"]]
        print(f"half {h}: {len(group)} people; own voice min {min(genuine):.2f} median "
              f"{np.median(genuine):.2f}; another's max {max(impostor):.2f} "
              f"99% {np.percentile(impostor, 99):.2f}")
    print("chosen on half 0: right / wrong / stranger taken, %")
    for similarity in (0.40, 0.45, 0.50, 0.55, 0.60, 0.62, 0.63, 0.65, 0.70):
        print(f"  {similarity:.2f}", "  ".join(
            "{}: {:.1f}/{:.2f}/{:.2f}".format(c, *rates(halves[0], c, similarity, 0.10))
            for c in CONDITIONS))
    for similarity, lead in ((0.62, 0.10), (0.50, 0.12)):
        print(f"reported on half 1 at {similarity} / lead {lead}:")
        for c in CONDITIONS:
            print("  {:11} right {:.1f}%  wrong {:.2f}%  stranger taken {:.2f}%".format(
                c, *rates(halves[1], c, similarity, lead)))
    video = [t for t in probes if t["set"] == "video"]
    for t in video:
        own = t["scores"][t["person"]]
        others = max(s for p, s in t["scores"].items() if p != t["person"] and ":" in p
                     and p.split(":")[0] == t["person"].split(":")[0])
        elsewhere = max(s for p, s in t["scores"].items() if p.split(":")[0] != t["person"].split(":")[0])
        print(f"video speaker: own {own:.2f}, others of the video {others:.2f}, "
              f"of other recordings {elsewhere:.2f}")


if __name__ == "__main__":
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = a.add_subparsers(dest="command", required=True)
    m = sub.add_parser("make")
    m.add_argument("out"); m.add_argument("--clips", required=True)
    m.add_argument("--voxforge", required=True); m.add_argument("--videos")
    s = sub.add_parser("score"); s.add_argument("out")
    o = a.parse_args()
    if o.command == "make":
        make(o.out, o.clips, o.voxforge, o.videos)
    else:
        score(o.out)
