#!/usr/bin/env python3
"""Local Kokoro TTS bridge for Swooplet (CPU, no cloud inference after first download).

usage: tts.py TEXT_FILE OUT_WAV
Uses the af_heart voice preset from hexgrad/Kokoro-82M. Model files are cached
under SWOOPLET_KOKORO_HF (inside Swooplet's app data folder).
"""
import os, sys

if len(sys.argv) < 3:
    raise SystemExit("usage: tts.py TEXT_FILE OUT_WAV")
text_file, out_wav = sys.argv[1], sys.argv[2]
try:
    text = open(text_file, encoding="utf-8").read().strip()
except OSError as e:
    raise SystemExit(f"Could not read text file: {e}")
if not text:
    raise SystemExit("empty text")

hf = os.environ.get("SWOOPLET_KOKORO_HF")
if hf:
    os.makedirs(hf, exist_ok=True)
    os.environ["HF_HOME"] = hf
    os.environ.setdefault("HF_HUB_CACHE", os.path.join(hf, "hub"))

import torch
# torch 2.16 renamed torch.jit.script; older spacy-curated-transformers
# plugins imported during spacy.load expect the decorator to exist.
if not hasattr(torch.jit, "script"):
    def _identity_script(obj=None, *args, **kwargs):
        if obj is None:
            return lambda f: f
        return obj
    torch.jit.script = _identity_script

import numpy as np
import soundfile as sf
from kokoro import KPipeline

sample_rate = 24000
pipeline = KPipeline(lang_code="a", repo_id="hexgrad/Kokoro-82M")
chunks = []
# split on paragraphs/newlines so long answers are synthesized naturally
for _gs, _ps, audio in pipeline(text, voice="af_heart", speed=1.0, split_pattern=r"\n+"):
    if hasattr(audio, "detach"):
        audio = audio.detach().cpu().numpy()
    chunks.append(np.asarray(audio, dtype=np.float32))
if not chunks:
    raise SystemExit("Kokoro produced no audio")
wave = np.concatenate(chunks)
os.makedirs(os.path.dirname(out_wav), exist_ok=True)
sf.write(out_wav, wave, sample_rate)
print(f"wrote {out_wav} {len(wave)} samples {sample_rate} Hz")
