#!/usr/bin/env python3
"""Persistent local Kokoro TTS worker for Swooplet (af_heart, CPU).

Reads one request per line on stdin: TEXT_FILE<TAB>OUT_WAV
Writes READY when the model is warm, then OK <samples> or ERR <why> per request.
Keeping the model loaded makes every reply after the first one fast.
"""
import os, sys

hf = os.environ.get("SWOOPLET_KOKORO_HF")
if hf:
    os.makedirs(hf, exist_ok=True)
    os.environ["HF_HOME"] = hf
    os.environ.setdefault("HF_HUB_CACHE", os.path.join(hf, "hub"))
os.environ.setdefault("HF_HUB_OFFLINE", "1")

import torch
# torch 2.16 compatibility for spacy-curated-transformers / misaki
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
print("READY", flush=True)

for line in sys.stdin:
    line = line.rstrip("\n")
    if not line:
        continue
    parts = line.split("\t")
    if len(parts) != 2:
        print("ERR bad request", flush=True)
        continue
    text_file, out_wav = parts
    try:
        text = open(text_file, encoding="utf-8").read().strip()
        if not text:
            print("ERR empty text", flush=True)
            continue
        chunks = []
        for _gs, _ps, audio in pipeline(text, voice="af_heart", speed=1.0, split_pattern=r"\n+"):
            if hasattr(audio, "detach"):
                audio = audio.detach().cpu().numpy()
            chunks.append(np.asarray(audio, dtype=np.float32))
        if not chunks:
            print("ERR no audio", flush=True)
            continue
        wave = np.concatenate(chunks)
        os.makedirs(os.path.dirname(out_wav), exist_ok=True)
        sf.write(out_wav, wave, sample_rate)
        print(f"OK {len(wave)}", flush=True)
    except Exception as e:
        print("ERR " + str(e).replace("\n", " "), flush=True)
