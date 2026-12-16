"""Makes spoken commands for the all-in-one Swooplet. Runs on Kaggle WITHOUT a graphics card (costs no GPU hours).
1. Lists of buttons and commands from GroundCUA names (omni_data.py).   2. Piper says them with ~1,000 different voices (LibriTTS-R and VCTK, CC BY 4.0).
3. Earlybird (MIT) writes down what it hears, so the model also learns to fix hearing mistakes.   4. The fixed tests, spoken by voices that are never used for training.
Settings from the environment variable VOICE, for example '{"CLIPS": 24000, "MINUTES": 150}'"""
import collections, hashlib, io, json, multiprocessing as mp, os, random, re, sys, tarfile, time, urllib.request
from pathlib import Path
G = json.loads(os.environ.get("VOICE", "{}")); CLIPS, MINUTES, HEARD = G.get("CLIPS", 24000), G.get("MINUTES", 150), G.get("HEARD", 0.1); WORKERS = G.get("WORKERS", os.cpu_count() or 4)
OUT, TMP = Path(G.get("OUT", "/kaggle/working/voice")), Path(G.get("TMP", "/tmp/voice")); OUT.mkdir(parents=True, exist_ok=True); TMP.mkdir(parents=True, exist_ok=True)
sys.path.insert(0, str(Path(__file__).parent)); HF = "https://huggingface.co"; T0 = time.time()
from lfm_data import list_tests, test_commands
from omni_data import omni_task, omni_tests
VOICES = {"us": ("en/en_US/libritts_r/medium/en_US-libritts_r-medium", 904, 40), "gb": ("en/en_GB/vctk/medium/en_GB-vctk-medium", 109, 9)}         # file, speakers, speakers kept for the test
EB = {"LICENSE": "", "NOTICE": "", "config.json": "", "earlybird.py": "", "earlybird.safetensors": "", "generation_config.json": "", "tokenizer.json": "", "tokenizer_config.json": ""}
def get(url, dest):
    dest = Path(dest)
    if not dest.exists():
        dest.parent.mkdir(parents=True, exist_ok=True)
        for k in range(5):
            try: urllib.request.urlretrieve(url, str(dest) + ".part"); os.rename(str(dest) + ".part", dest); break
            except Exception:
                if k == 4: raise
                time.sleep(5 * 2 ** k)
    return dest
def held(i): return int(hashlib.sha256(i.encode()).hexdigest(), 16) % 25 == 0          # the same held-out screens as in every round
def names():
    """Named elements per program: (training pools, held-out rows)"""
    rng = random.Random(5); train, test, n = collections.defaultdict(list), collections.defaultdict(list), collections.Counter()
    with tarfile.open(get(f"{HF}/datasets/ServiceNow/GroundCUA/resolve/main/instruction_tuning.tar.gz", TMP / "it.tar.gz")) as t:
        for m in t:
            if not (m.isfile() and m.name.endswith(".json")): continue
            for r in json.load(t.extractfile(m)):
                if "bbox" not in r or not r.get("instruction") or not str(r.get("text") or "").strip(): continue
                k = (held(r["id"]), r["platform"]); n[k] += 1; box, cap = (test, 60) if k[0] else (train, 2500); s = {x: r.get(x) for x in ("id", "text", "category", "platform", "instruction", "all_instructions", "bbox")}
                if len(box[k[1]]) < cap: box[k[1]].append(s)
                elif rng.random() < cap / n[k]: box[k[1]][rng.randrange(cap)] = s
    pools = {k: v for k, v in train.items() if len({str(r["text"]).lower() for r in v}) >= 30}; rows = [r for k in sorted(test) if k in pools for r in test[k]]; rng.shuffle(rows); return pools, rows
def speakable(q, a): return 3 <= len(q) <= 110 and not re.search(r"[@\\/=_#*(){}\[\]|<>~^]|\.\w|\w\.\w", q) and sum(c.isdigit() for c in q) <= 6
def to16k(x):
    """22,050 -> 16,000 samples a second"""
    import numpy as np
    x = np.pad(np.asarray(x, dtype=np.float64), 441); x = x[:len(x) // 441 * 441]; n = len(x) // 441 * 320; f = np.fft.rfft(x)[:n // 2 + 1]
    return (np.fft.irfft(f, n) * n / len(x)).astype(np.float32)
def worker(w, jobs, done):
    import numpy as np, soundfile as sf, torch, onnxruntime as ort
    from piper_tts import PiperVoice, SynthesisConfig
    torch.set_num_threads(1); sys.path.insert(0, str(TMP / "eb")); from earlybird import Earlybird
    so = ort.SessionOptions(); so.intra_op_num_threads = 1; voices = {}
    for k, (f, _, _) in VOICES.items():
        voices[k] = PiperVoice.load(str(TMP / f"{k}.onnx"), config_path=str(TMP / f"{k}.onnx.json"))
        if hasattr(voices[k], "session"): voices[k].session = ort.InferenceSession(str(TMP / f"{k}.onnx"), sess_options=so, providers=["CPUExecutionProvider"])
    eb = Earlybird.from_pretrained(str(TMP / "eb")); f = open(OUT / f"voice_{w}.bin", "wb"); pos = 0; err = 0; took = [0.0, 0, 0.0, 0]
    while (job := jobs.get()) is not None:
        key, said, test, listen = job; rng = random.Random(f"{key}{said}")
        try:
            t = time.time(); k = "us" if rng.random() < 0.6 else "gb"; _, n, kept = VOICES[k]; s = rng.randrange(n - kept, n) if test else rng.randrange(n - kept)
            x = np.concatenate([c.audio_float_array for c in voices[k].synthesize(said, SynthesisConfig(speaker_id=s, length_scale=rng.uniform(0.72, 1.15), noise_scale=rng.uniform(0.3, 0.75), noise_w_scale=rng.uniform(0.4, 0.9)))])
            x = to16k(x); x /= max(1e-3, np.abs(x).max()) / 0.7; heard = None; took[0] += time.time() - t; took[1] += 1
            if listen:
                t = time.time()
                st = eb.stream(); y = np.concatenate([x, np.zeros(16000, dtype=np.float32)])
                for i in range(0, len(y), 1280): st.feed(y[i:i + 1280])
                heard = st.finish().text.strip(); took[2] += time.time() - t; took[3] += 1
            b = io.BytesIO(); sf.write(b, x, 16000, format="FLAC", subtype="PCM_16"); b = b.getvalue(); f.write(b); done.put((key, [w, pos, len(b), round(len(x) / 16000, 2)], heard)); pos += len(b)
            if w == 0 and took[1] in (10, 100, 1000): print(f"one worker: speaking {took[0] / took[1]:.1f} s, listening {took[2] / max(1, took[3]):.1f} s a clip", flush=True)
        except Exception as e:
            err += 1; done.put((key, None, repr(e)[:200]))
            if err > 50: break
    f.close(); done.put(None)
if __name__ == "__main__":
    for k, (f, _, _) in VOICES.items(): get(f"{HF}/rhasspy/piper-voices/resolve/main/{f}.onnx", TMP / f"{k}.onnx"); get(f"{HF}/rhasspy/piper-voices/resolve/main/{f}.onnx.json", TMP / f"{k}.onnx.json")
    for f in EB: get(f"{HF}/sahilmahendrakar/Earlybird-29M/resolve/main/{f}", TMP / "eb" / f)
    pools, rows = names(); print(len(pools), "programs,", sum(map(len, pools.values())), "names,", len(rows), "held-out elements", flush=True); json.dump(pools, open(OUT / "pools.json", "w"))
    lt = list_tests(rows, pools); ot = omni_tests(rows, pools); rng = random.Random(3); lists = [t[1] for t in lt]
    tests = [(k, rng.choice(lists), q, a) for k, q, a in test_commands()] + [tuple(t) for t in lt + ot]; tests = random.Random(1).sample(tests, G["TESTS"]) if "TESTS" in G else tests; print(len(tests), "tests", dict(collections.Counter(t[0] for t in tests)), flush=True)
    jobs, done = mp.Queue(WORKERS * 4), mp.Queue(); ps = [mp.Process(target=worker, args=(w, jobs, done), daemon=True) for w in range(WORKERS)]; [p.start() for p in ps]
    texts = [t[2].strip() for v in pools.values() for r in v[:60] for t in [(0, 0, str(r["text"]))] if 2 < len(t[2].strip()) < 40 and t[2].isascii() and "\n" not in t[2]]; want = {t[3].split("\n")[0][5:] for t in tests if t[3].startswith("type ")}
    train, sent, stop = [], 0, False
    def feed():
        global sent
        for i, t in enumerate(tests):
            if speakable(t[2], t[3]): jobs.put((("test", i, 0), t[2], True, True))
        rng = random.Random(11); keys = sorted(pools)
        while sent < CLIPS and time.time() - T0 < MINUTES * 60 and not stop:
            text, turns = omni_task(rng, pools[rng.choice(keys)], texts, commands=12); good = [(q, a) for q, a in turns if speakable(q, a) and not any(l[5:] in want for l in a.split("\n") if l.startswith("type "))][:8]
            if not good: continue
            train.append({"list": text, "turns": [[q, a, None, None] for q, a in good]}); i = len(train) - 1
            for j, (q, a) in enumerate(good): jobs.put((("train", i, j), q, False, rng.random() < HEARD)); sent += 1
        for _ in ps: jobs.put(None)
    import threading; th = threading.Thread(target=feed, daemon=True); th.start(); ended = n = bad = 0; secs = 0.0; spoken = [[None, None] for _ in tests]; last = time.time()
    while ended < WORKERS:
        r = done.get(timeout=900)
        if r is None: ended += 1; continue
        (kind, i, j), where, heard = r
        if where is None:
            bad += 1
            if bad <= 5: print("failed:", heard, flush=True)
            assert bad < 100 + n // 20, "too many failures"; continue
        n += 1; secs += where[3]
        if kind == "test": spoken[i] = [where, heard]
        else: train[i]["turns"][j][2:] = [where, heard]
        if time.time() - last > 60: last = time.time(); print(f"{n} clips, {secs / 3600:.1f} hours of speech, {(time.time() - T0) / 60:.0f} min, {bad} failed", flush=True)
    with open(OUT / "voice.jsonl", "w") as f: [f.write(json.dumps(t) + "\n") for t in train]
    json.dump([[*t, *s] for t, s in zip(tests, spoken)], open(OUT / "tests.json", "w"))
    for q, a, w, h in [t for x in train[:400:40] for t in x["turns"] if t[3]][:14]: print(repr(q), "| heard:", repr(h), "|", repr(a))
    print(f"ALL DONE: {n} clips, {secs / 3600:.1f} hours of speech, {len(train)} lists, {sum(s[0] is not None for s in spoken)} spoken tests, {(time.time() - T0) / 60:.0f} min, {sum(f.stat().st_size for f in OUT.iterdir()) / 1e6:.0f} MB", flush=True)
