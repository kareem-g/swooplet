"""Writes what the original Earlybird says after every 80 ms, to check the Rust version.
bird_check.py EARLYBIRD_FOLDER WAV_FOLDER OUT.json [COUNT]     (the sounds: 16 kHz, one channel, 16 bit)"""
import glob, json, sys, wave
import numpy as np
folder, sounds, out, n = sys.argv[1], sys.argv[2], sys.argv[3], int((sys.argv[4:] or [12])[0])
sys.path.insert(0, folder)
from earlybird import Earlybird
eb = Earlybird.from_pretrained(folder, threads=2); e = eb.model.model.encoder.embedder
print("strides", e.conv1.stride, e.conv2.stride, "turned", eb.model.model.decoder.rotary_emb.inv_freq.shape, "proj", type(eb.model.model.decoder.proj).__name__)
files = sorted(glob.glob(sounds + "/*.wav")); files = files[:: max(1, len(files) // n)][:n]; all = []
for f in files:
    with wave.open(f) as w:
        assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (16000, 1, 2), f
        x = np.frombuffer(w.readframes(w.getnframes()), np.int16)
    y = x.astype(np.float32) / 32768
    steps = [[u.text, " ".join(w for w, _ in u.guess)] for u in eb.stream().feed(y)]
    all.append({"sound": x.tolist(), "steps": steps, "text": eb.transcribe(y)}); print(f.split("/")[-1], len(steps), all[-1]["text"])
json.dump(all, open(out, "w"))
