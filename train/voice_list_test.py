"""Say every test command out loud with the Mac's voices and let Earlybird write it down: python voice_list_test.py EARLYBIRD_FOLDER TESTS.json OUT.json
OUT.json has the same tests with the heard words as the command, ready for d1_mac_test.py. Nothing is played through the speakers."""
import sys, time, subprocess, wave, re, json, os, tempfile, statistics as st
import numpy as np
sys.path.insert(0, sys.argv[1]); from earlybird import Earlybird
tests = json.load(open(sys.argv[2])); VOICES = ["Samantha", "Daniel", "Karen", "Moira"]
def wav(p):
    with wave.open(p) as w: return np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768
norm = lambda s: re.sub(r"[^a-z0-9 ]", " ", s.lower()).split()
eb = Earlybird.from_pretrained(sys.argv[1]); out, early, step, same, bad = [], [], [], 0, []
with tempfile.TemporaryDirectory() as d:
    f = os.path.join(d, "t.wav")
    for k, (kind, text, said, want) in enumerate(tests):
        subprocess.run(["say", "-v", VOICES[k % 4], "-o", f, "--data-format=LEI16@16000", said], check=True); x = wav(f)
        end = np.where(np.abs(x) > 0.01)[0][-1] / 16000; x = np.concatenate([x, np.zeros(16000, dtype=np.float32)]); s = eb.stream(); hist = []
        for i in range(0, len(x), 1280):
            a = time.perf_counter(); hist += [(u.time, u.text) for u in s.feed(x[i:i + 1280])]; step.append(time.perf_counter() - a)
        heard = s.finish().text.strip(); out.append([kind, text, heard, want]); same += norm(heard) == norm(said)
        if norm(heard) != norm(said): bad.append((VOICES[k % 4], said, heard))
        t = next((t for t, h in hist if norm(h) == norm(heard)), None)
        if t is not None: early.append(t - end)
json.dump(out, open(sys.argv[3], "w"))
print(f"{len(tests)} commands, heard exactly right: {same} | last word ready {1000 * st.median(early):+.0f} ms from the end of speech | work per 80 ms of sound: {1000 * st.median(step):.0f} ms")
for b in bad[:30]: print("  ", b)
