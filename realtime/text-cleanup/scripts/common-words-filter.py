#!/usr/bin/env python3
"""Builds src/terms/common-words.bloom, which keeps guessed spoken forms off
ordinary Russian words.

Usage: common-words-filter.py sentences.tsv
(https://downloads.tatoeba.org/exports/per_language/rus/rus_sentences.tsv.bz2,
unpacked; Tatoeba, CC BY 2.0 FR)
"""
import collections
import pathlib
import re
import sys

BITS_PER_WORD, HASHES = 10, 7
counts = collections.Counter()
with open(sys.argv[1], encoding="utf-8") as dump:
    for line in dump:
        text = line.rstrip("\n").split("\t")[-1].lower().replace("ё", "е")
        counts.update(re.findall(r"[а-я]+", text))
# Guesses are at least four letters and never contain щ, ъ or ж.
words = [w for w, n in counts.items() if n >= 2 and len(w) >= 4 and not set(w) & set("щъж")]
size = len(words) * BITS_PER_WORD // 8 + 1
bits = bytearray(size)


def fnv(data, seed):
    h = 0xCBF29CE484222325 ^ seed
    for byte in data:
        h = ((h ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


for word in words:
    data = word.encode()
    first, step = fnv(data, 0), fnv(data, 0x5BD1E995) | 1
    for i in range(HASHES):
        bit = ((first + i * step) & 0xFFFFFFFFFFFFFFFF) % (size * 8)
        bits[bit // 8] |= 1 << (bit % 8)
target = pathlib.Path(__file__).resolve().parent.parent / "src/terms/common-words.bloom"
target.write_bytes(bits)
print(len(words), "words,", size, "bytes")
