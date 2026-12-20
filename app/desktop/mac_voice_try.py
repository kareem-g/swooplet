"""Speaks to the real Mac app and checks what it does, with evidence from the screen, the saved file and the trace.

  KVENV/bin/python mac_voice_try.py make              make the spoken clips (Kokoro "af_heart")
  python3 mac_voice_try.py start                      quit a running Swooplet, launch it with a fresh trace
  python3 mac_voice_try.py run [name ...]             play the clips into the ears and check the results
  python3 mac_voice_try.py report [trace file]        timeline of a trace file (default: the run trace)
  python3 mac_voice_try.py selftest                   unit checks of the trace parsing on a made-up trace

KVENV is a Python with onnxruntime and kokoro_onnx, for example the venv
/private/tmp/claude-501/s/391806260925/scratchpad/kvenv/bin/python (python3.14). The system Pythons do not have them.
Own files only: clips, manifest and trace are in the temp folder of mac_try (see CLIPS and TRACE below); nothing is written into the repository.
Env: SWOOPLET_CLIPS, SWOOPLET_TRACE, SWOOPLET_KOKORO override the folders.
The app is never launched or quit by `run`; `start` quits and launches it, only when you run it yourself.
"""
import json, os, re, shutil, subprocess as sp, sys, time
from pathlib import Path
from types import SimpleNamespace as NS

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import mac_try as M  # helpers: tell, log, until, see, paper, APP, EXE, T, LOG
from mac_try import EXE, APP, T, LOG, tell, log, until, see, paper

VOICE = "af_heart"
RATE = 24000  # Kokoro's rate; the clips are written at 16 kHz
KOKORO = Path(os.environ.get("SWOOPLET_KOKORO", Path(__file__).resolve().parents[2] / "models/kokoro"))
CLIPS = Path(os.environ.get("SWOOPLET_CLIPS", T / "clips"))
TRACE = Path(os.environ.get("SWOOPLET_TRACE", T / "voice-trace.jsonl"))
MANIFEST = CLIPS / "manifest.json"

# A list item is a phrase (said on its own, joined with a short gap); a number is a pause in seconds.
SAY = {
    "mid": ["Open the calculator,", "then press one,", "then press two,", "then press times,", "then press eight,", "then press equals."],
    "late": ["Open the calculator,", "then press four,", "then press five,", 2.5, "then press times,", "then press two,", "then press equals."],
    "repeat": ["Open the calculator.", "Press five,", "press five,", "press equals."],
    "cancel": ["Write a long story about a cat who lives on the moon.", 4.5, "Never mind."],
    "change": ["Open Chess.", 0.1, "Actually, open the calculator."],
    "long": ["Open TextEdit,", "then write a shopping list with rice, apples and milk,", "then save it,", "then put the window on the left,",
             "then open the calculator,", "then put the window on the right,", "then work out twelve times fifteen."],
    "remark": ["Open the calculator,", "I really like numbers."],
    "question": ["What is five hundred and nine times one hundred?"],
}


# ---------- make: the clips, each phrase made on its own and joined, with the end time of every phrase ----------

def say_phrase(k, np, text):
    for extra in ("", " ", ".", ","):
        x = k.say(text + extra, VOICE)
        if not np.isnan(x).any():
            break
    else:
        sys.exit(f"Kokoro gave NaN for: {text}")
    loud = np.flatnonzero(np.abs(x) > 0.01)
    if loud.size == 0:
        sys.exit(f"Kokoro gave silence for: {text}")
    return x[max(0, loud[0] - 600): loud[-1] + 900]


def make(force=False):
    try:
        import numpy as np
        sys.path.insert(0, str(KOKORO))
        import speak
    except ImportError as e:
        sys.exit(f"{e}. Run this with the venv that has onnxruntime and kokoro_onnx (see the top of this file).")
    CLIPS.mkdir(parents=True, exist_ok=True)
    man = json.loads(MANIFEST.read_text()) if MANIFEST.exists() else {}
    k = None
    for name, segs in SAY.items():
        key = json.dumps(segs)
        raw, wav = CLIPS / f"{name}.raw", CLIPS / f"{name}.wav"
        if not force and man.get(name, {}).get("key") == key and raw.exists() and wav.exists():
            print(f"cached  {name}")
            continue
        k = k or speak.Voice()
        parts, phrases, at = [], [], 0.0
        gap = np.zeros(int(0.15 * RATE), np.float32)
        for seg in segs:
            if isinstance(seg, (int, float)):
                parts.append(np.zeros(int(seg * RATE), np.float32))
                at += seg
                continue
            x = say_phrase(k, np, seg)
            parts.append(x)
            at += len(x) / RATE
            phrases.append({"text": seg, "end": round(at, 3)})
            parts.append(gap)
            at += 0.15
        x = np.concatenate(parts)
        tmp = CLIPS / f"{name}.24k.wav"
        speak.save(tmp, x)
        sp.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(tmp), "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le", str(wav)], check=True)
        sp.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(tmp), "-ar", "16000", "-ac", "1", "-f", "s16le", str(raw)], check=True)
        tmp.unlink()
        man[name] = {"key": key, "voice": VOICE, "seconds": round(len(x) / RATE, 3), "phrases": phrases, "raw": str(raw), "wav": str(wav)}
        print(f"made    {name}: {len(x) / RATE:.2f} s, {len(phrases)} phrases ends {[p['end'] for p in phrases]}")
    MANIFEST.write_text(json.dumps(man, indent=1, ensure_ascii=False))
    verify(man)
    print("clips in", CLIPS)


def verify(man):
    fp = shutil.which("ffprobe")
    if not fp:
        return print("ffprobe not found: not checked")
    bad = 0
    for name, m in man.items():
        r = sp.run([fp, "-v", "error", "-show_entries", "stream=codec_name,sample_rate,channels:format=duration", "-of", "json", m["wav"]],
                   capture_output=True, text=True, check=True)
        info = json.loads(r.stdout)
        st, dur = info["streams"][0], float(info["format"]["duration"])
        raw_s = os.path.getsize(m["raw"]) / 32000  # 16 kHz, 2 bytes a sound
        ok = (st["codec_name"] == "pcm_s16le" and str(st["sample_rate"]) == "16000" and st["channels"] == 1
              and abs(dur - m["seconds"]) < 0.05 and abs(raw_s - m["seconds"]) < 0.05 and all(0 < p["end"] <= m["seconds"] for p in m["phrases"]))
        bad += not ok
        print(f"{'ok  ' if ok else 'BAD '} ffprobe {name}: {st['codec_name']} {st['sample_rate']} Hz {st['channels']} ch, {dur:.2f} s (raw {raw_s:.2f} s)")
    if bad:
        sys.exit(f"{bad} clip(s) do not match their manifest")


# ---------- start: launch the app with the test variables and a fresh trace ----------

def start():
    if sp.run(["pgrep", "-f", str(EXE)], capture_output=True).stdout:
        tell("--quit")
        time.sleep(1.5)
    TRACE.parent.mkdir(parents=True, exist_ok=True)
    TRACE.unlink(missing_ok=True)
    TRACE.touch()
    LOG.write_text("")
    sp.run(["open", "--env", "SWOOPLET_LOG=1", "--env", "SWOOPLET_EAR=1", *(["--env", "SWOOPLET_CALLS=1"] if os.environ.get("SWOOPLET_CALLS") else []), "--env", f"SWOOPLET_TRACE_JSON={TRACE}",
            "--stdout", str(LOG), "--stderr", str(LOG), str(APP)], check=True)
    if not until(lambda: "model: ready" in log(), 90):
        sys.exit(f"no 'model: ready' in the log: {LOG}")
    time.sleep(1)
    s = until(lambda: see(), 30) or ""
    print("Swooplet runs:", s[:160] or "no answer")
    if "permissions (true" not in s:
        sys.exit("Accessibility is not allowed yet: System Settings, Privacy & Security, Accessibility, Swooplet")
    print("trace:", TRACE)
    print("log:  ", LOG)


# ---------- trace ----------

def parse_trace(text):
    """JSON lines {t, event, data}. Bad lines and lines without a time or an event are skipped; sorted by t."""
    out = []
    for line in text.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if not isinstance(r, dict) or not isinstance(r.get("t"), (int, float)) or not isinstance(r.get("event"), str):
            continue
        data = r.get("data") if isinstance(r.get("data"), dict) else {}
        out.append({"t": int(r["t"]), "event": r["event"], "data": data})
    return sorted(out, key=lambda e: e["t"])


def read_trace():
    return parse_trace(TRACE.read_text(errors="replace")) if TRACE.exists() else []


def append_trace(event, data):
    with TRACE.open("a") as f:
        f.write(json.dumps({"t": int(time.time() * 1000), "event": event, "data": data}, ensure_ascii=False) + "\n")


def acts_ok(ev):
    return [e for e in ev if e["event"] == "act" and e["data"].get("ok") is True]


def first_ok(ev):
    a = acts_ok(ev)
    return a[0] if a else None


def lat(c, e):
    """seconds from the end of the first phrase to event e (negative: before it ended)"""
    return (e["t"] - (c.t0 + c.phrases[0]["end"] * 1000)) / 1000


def speaking(e, c):
    return bool(e["data"]["speaking"]) if "speaking" in e["data"] else e["t"] < c.speech_end


def has_num(s, n):
    return re.search(rf"(?<![\d.]){n}(?![\d.])", s) is not None


def calculator():
    """Nothing left in it from before: digits would join the old ones."""
    for what in ("open the calculator", "press escape", "press escape"):
        n = len(read_trace())
        tell("--do", what)
        until(lambda: any(e["event"] == "goal_end" for e in read_trace()[n:]), 15)


def save_text(f):
    """What is really in the file: waits until Swooplet has done the saving, which can queue behind other work."""
    n = len(read_trace())
    tell("--do", "save it")
    until(lambda: any(e["event"] == "goal_end" and "Saved" in e["data"].get("did", []) for e in read_trace()[n:]), 15)
    time.sleep(0.3)
    return f.read_text(errors="replace")


# ---------- scenarios: each check reads the real result, not only Swooplet's words ----------

def check_mid(c):
    fo = first_ok(c.ev)
    shown = has_num(see(), 96)
    early = fo is not None and fo["t"] < c.speech_end
    return shown and early, f"96 on screen: {shown}; first ok act {lat(c, fo):+.2f} s after phrase 1, {'before' if early else 'after'} the end of speech" if fo else "no ok act"


def check_late(c):
    app = [e for e in c.ev if e["event"] == "partial_append" and speaking(e, c)]
    shown = has_num(see(), 90)
    return bool(app) and shown, f"appends while speaking: {len(app)}; 90 on screen: {shown}"


def check_repeat(c):
    shown = has_num(see(), 55)
    return shown, f"55 on screen: {shown}"


def check_cancel(c):
    nm = c.t0 + c.phrases[-1]["end"] * 1000  # end of "Never mind."
    time.sleep(max(0, (nm + 1500 - time.time() * 1000) / 1000))
    s1 = save_text(c.file)
    time.sleep(2.0)
    s2 = save_text(c.file)
    ev = next((e for e in c.ev if e["event"] in ("stop_ui", "halt", "barge_in") and e["t"] >= nm - 500), None)
    stop = (ev["t"] - nm) / 1000 if ev else None
    stopped_text = s1 == s2
    # "Never mind" is a request of its own and may well end as done; the story may not.
    story = next((e for e in c.ev if e["event"] == "goal_end"), None)
    finished = story is None or story["data"]["outcome"] == "done"
    wrote = len(s1.strip())
    ok = stop is not None and stop <= 1.5 and stopped_text and not finished and wrote > 0
    return ok, f"stop event {ev['event'] + ' ' + format(stop, '+.2f') + ' s' if ev else 'none'} after never mind; text still growing: {not stopped_text}; story finished: {finished}; letters written before the stop: {wrote}"


def check_change(c):
    shown = "calculator" in see().lower()
    done = bool(c.end) and c.end[0] == "done"
    return done and shown, f"done: {done}; Calculator in front: {shown}"


def check_long(c):
    text = save_text(c.file).lower()
    words = all(w in text for w in ("rice", "apple", "milk"))
    # "work out" does not say where: in the Calculator, or told by Swooplet
    shown = "in the app" if has_num(see(), 180) else "told" if re.search(r"^answer: .*(?<![\d.])180(?![\d.])", c.log, re.M) else ""
    ends = [e for e in c.ev if e["event"] == "goal_end"]
    did = ends[-1]["data"].get("did", []) if ends else []
    opened = [x for x in did if x.startswith("Opened")]
    done = bool(c.end) and c.end[0] == "done"
    ok = words and bool(shown) and len(did) >= 7 and len(opened) == 2 and done
    return ok, f"list words: {words}; 180: {shown or 'nowhere'}; done: {done}; did {len(did)} of 7: {', '.join(did)}"


def check_remark(c):
    fo = first_ok(c.ev)
    calc = "calculator" in see().lower()
    extra = [e for e in c.ev if fo and e["t"] > fo["t"] + 3000 and (e["event"] == "act" or e["event"].startswith(("plan", "partial_append")))]
    return fo is not None and calc and not extra, f"Calculator open: {calc}; extra actions after the open: {len(extra)}"


def check_question(c):
    answered = "50900" in re.sub(r"[ ,.]", "", c.log)
    plan = [e for e in c.ev if e["event"] == "act" or e["event"].startswith(("plan", "partial_start", "partial_append"))]
    return answered and not plan, f"50900 in the answer: {answered}; acts or plan events: {len(plan)}"


SCENARIOS = [
    NS(name="mid", clip="mid", check=check_mid, timeout=90, setup=lambda: calculator()),
    NS(name="live-append", clip="late", check=check_late, timeout=90, setup=lambda: calculator()),
    NS(name="repeat", clip="repeat", check=check_repeat, timeout=60, setup=lambda: calculator()),
    NS(name="cancel", clip="cancel", check=check_cancel, timeout=40, setup=lambda: paper()),
    NS(name="change", clip="change", check=check_change, timeout=60, setup=None),
    NS(name="long", clip="long", check=check_long, timeout=240, setup=lambda: paper()),
    NS(name="remark", clip="remark", check=check_remark, timeout=60, setup=None),
    NS(name="question", clip="question", check=check_question, timeout=60, setup=None),
]


def run_one(sc, man):
    m = man[sc.clip]
    f = sc.setup() if sc.setup else None
    tell("--clear")
    time.sleep(0.8)
    tell("--talk")  # it only hears while it listens, as after a press of the key
    time.sleep(0.6)
    n = len(log())
    t0 = time.time() * 1000
    speech_end = t0 + m["seconds"] * 1000
    phrase_ms = [round(t0 + p["end"] * 1000) for p in m["phrases"]]
    append_trace("test_speech", {"clip": sc.clip, "start_ms": t0, "end_ms": speech_end, "phrase_end_ms": phrase_ms,
                                 "phrases": [p["text"] for p in m["phrases"]]})
    tell("--hear", m["raw"])
    end, asked, deadline = None, False, time.time() + sc.timeout
    while time.time() < deadline:
        L = log()[n:]
        if not asked and re.search(r"^ask: ", L, re.M):
            asked = True  # never say yes by itself: a question gets no
            time.sleep(0.8)
            tell("--no")
        if (x := re.search(r"^(done|sorry): (.*)$", L, re.M)) and time.time() * 1000 >= speech_end:
            end = (x[1], x[2])
            break
        if time.time() * 1000 > speech_end + 8000 and not any(e["t"] >= t0 and e["event"] != "test_speech" for e in read_trace()):
            break  # nothing was heard: no use in waiting
        time.sleep(0.2)
    took = (time.time() * 1000 - t0) / 1000
    time.sleep(1.0)
    ev = [e for e in read_trace() if e["t"] >= t0 - 300]
    c = NS(name=sc.name, clip=sc.clip, t0=t0, speech_end=speech_end, phrases=m["phrases"], ev=ev, end=end, file=f, log=log()[n:])
    try:
        ok, detail = sc.check(c)
    except Exception as e:  # a broken check is a failure, shown
        ok, detail = False, f"check error: {e!r}"
    fo = first_ok(ev)
    first = f"first step {lat(c, fo):+.2f} s after phrase 1" if fo else "no step"
    if asked:
        detail += "; a question was asked and answered no"
    print(f"{'ok  ' if ok else 'FAIL'}  {sc.name:<12} {took:5.1f} s | {first} | {detail} | {end[0] if end else 'no end'}", flush=True)
    if not ok:
        print("      trace tail:")
        for e in ev[-15:]:
            print(f"        {(e['t'] - t0) / 1000:+7.2f} {e['event']} {json.dumps(e['data'], ensure_ascii=False)[:160]}")
        print("      log tail:")
        for line in c.log.strip().splitlines()[-12:]:
            print("        " + line)
        print("      on screen:", see()[:700])
    return ok


def run(filters):
    if not sp.run(["pgrep", "-f", str(EXE)], capture_output=True).stdout:
        sys.exit("Swooplet is not running: `start` first, or open it yourself")
    if not MANIFEST.exists():
        sys.exit("no clips: run `make` with the venv Python first")
    man = json.loads(MANIFEST.read_text())
    todo = [s for s in SCENARIOS if not filters or any(x in s.name or x in s.clip for x in filters)]
    if not todo:
        sys.exit("no scenario matches: " + ", ".join(s.name for s in SCENARIOS))
    if not TRACE.exists():
        print("warning: no trace file yet; the checks on the trace will fail. Use `start`.")
    res = [run_one(s, man) for s in todo]
    tell("--clear")
    print(f"{sum(res)} of {len(res)} right")


# ---------- report: a timeline of a trace file ----------

STOPS = ("stop_ui", "halt", "barge_in")
STEP_EVENTS = ("partial_start", "partial_append", "partial_replace", "partial_change", "partial_early")


def timeline(ev):
    if not ev:
        return ["no events"]
    out, speech, prev = [], [], None
    t0 = ev[0]["t"]
    counts = {"act_ok": 0, "act_failed": 0, "problems": 0, "gaps": 0}
    for e in ev:
        rel, d, k = (e["t"] - t0) / 1000, e["data"], e["event"]
        if prev and e["t"] - prev["t"] > 2000:
            s = [(a, b) for a, b in speech if a < e["t"] and b > prev["t"]]
            counts["gaps"] += 1
            out.append(f"{rel:7.2f}s GAP {(e['t'] - prev['t']) / 1000:.1f} s after {prev['event']} ({'while speaking' if s else 'silent'})")
        prev = e
        if k == "test_speech":
            speech.append((d.get("start_ms", e["t"]), d.get("end_ms", e["t"])))
            out.append(f"{rel:7.2f}s SPEECH {d.get('clip')} for {(d.get('end_ms', e['t']) - d.get('start_ms', e['t'])) / 1000:.2f} s: {d.get('phrases')}")
        elif k in ("voice_partial", "voice_final"):
            out.append(f"{rel:7.2f}s HEARD {'final' if k == 'voice_final' else 'partial'}: {d.get('text', '')!r}")
        elif k in STEP_EVENTS:
            out.append(f"{rel:7.2f}s STEPS {k}: {d.get('steps') or d.get('request') or d.get('heard') or ''}")
        elif k == "act":
            if d.get("ok") is True:
                counts["act_ok"] += 1
                out.append(f"{rel:7.2f}s ACT ok {d.get('action')} ({d.get('ms')} ms)")
            else:
                counts["act_failed"] += 1
                out.append(f"{rel:7.2f}s ACT FAILED {d.get('action')}: {d.get('error')}")
        elif k in STOPS:
            out.append(f"{rel:7.2f}s STOP {k} latency {d.get('latency_ms', '?')} ms {d.get('said', '')}")
        elif re.search(r"error|timeout", k):
            counts["problems"] += 1
            out.append(f"{rel:7.2f}s PROBLEM {k}: {d.get('what', '')} {d.get('error', d.get('ms', ''))}")
    out.append(f"summary: {counts['act_ok']} ok acts, {counts['act_failed']} failed acts, {counts['problems']} model errors or timeouts, {counts['gaps']} gaps over 2 s")
    return out


def report(path):
    p = Path(path)
    if not p.exists():
        sys.exit(f"no trace: {p}")
    print("\n".join(timeline(parse_trace(p.read_text(errors="replace")))))


# ---------- selftest: the trace parsing on a made-up trace ----------

def selftest():
    sample = "\n".join([
        json.dumps({"t": 1000, "event": "test_speech", "data": {"clip": "mid", "start_ms": 1000, "end_ms": 9000}}),
        "not json at all",
        json.dumps({"t": 1500, "event": "act", "data": {"action": "open calc", "ok": True, "ms": 40}}),
        json.dumps({"t": 2400, "event": "act", "data": {"action": "press 1", "ok": False, "error": "no window"}}),
        json.dumps({"t": 3100, "event": "partial_append", "data": {"steps": ["press 2"]}}),
        json.dumps({"t": 9000, "event": "act", "data": {"action": "press =", "ok": True, "ms": 12}}),
        json.dumps({"t": 9100, "event": "model_timeout", "data": {"what": "plan", "ms": 30000}}),
        "",
        json.dumps({"event": "no time"}),
        json.dumps({"t": 15000, "event": "halt", "data": {"latency_ms": 90}}),
    ])
    ev = parse_trace(sample)
    assert [e["event"] for e in ev] == ["test_speech", "act", "act", "partial_append", "act", "model_timeout", "halt"], ev
    assert first_ok(ev)["data"]["action"] == "open calc"
    assert len(acts_ok(ev)) == 2
    assert parse_trace("") == []
    c = NS(t0=1000, speech_end=9000, phrases=[{"end": 0.5}], ev=ev)
    assert first_ok(ev)["t"] < c.speech_end and abs(lat(c, first_ok(ev)) - 0.0) < 1e-9
    assert speaking({"t": 3100, "data": {}}, c) and not speaking({"t": 9500, "data": {}}, c)
    assert speaking({"t": 9500, "data": {"speaking": True}}, c)
    lines = timeline(ev)
    assert any("GAP" in l and "while speaking" in l for l in lines), lines
    assert lines[-1].startswith("summary: 2 ok acts, 1 failed acts, 1 model errors"), lines[-1]
    print("\n".join(lines))
    print("selftest ok")


if __name__ == "__main__":
    args = sys.argv[1:]
    mode = args[0] if args else ""
    if mode == "make":
        make(force="--force" in args)
    elif mode == "start":
        start()
    elif mode == "run":
        run([a.lower() for a in args[1:]])
    elif mode == "report":
        report(args[1] if len(args) > 1 else TRACE)
    elif mode == "selftest":
        selftest()
    else:
        print(__doc__)
