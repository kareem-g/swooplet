"""Tries Swooplet on a real Mac, with the test build of mac_app.sh.   python3 mac_try.py [part of a name ...]
It only works in its own new files in TextEdit and in the calculator. Swooplet needs Accessibility (and Screen Recording for what it has to look at)."""
import os, re, subprocess as sp, sys, tempfile, time
from pathlib import Path
HERE = Path(__file__).resolve().parent; APP = Path(os.environ.get("SWOOPLET_APP", HERE.parent / "target/debug/Swooplet.app")); EXE = APP / "Contents/MacOS/swooplet"
T = Path(tempfile.gettempdir()) / "swooplet-try"; T.mkdir(exist_ok=True); LOG = T / "log.txt"; only = [a.lower() for a in sys.argv[1:]]; R = []
def tell(*a): sp.run([EXE, *a], timeout=20, capture_output=True)
def log(): return LOG.read_text(errors="replace")
def until(f, s):
    end = time.time() + s
    while time.time() < end:
        if v := f(): return v
        time.sleep(0.1)
def see():
    n = len(log()); tell("--see"); return until(lambda: (m := re.search(r"^see: (.*)$", log()[n:], re.M)) and m[1], 8) or ""
def paper(text=""):
    """a new file of its own in TextEdit, in front"""
    for f in T.glob("*.txt"): f != LOG and f.unlink()
    f = T / f"Demo {int(time.time())}.txt"; f.write_text(text); sp.run(["open", "-a", "TextEdit", f]); until(lambda: f.stem in see() or see().startswith("TextEdit"), 8); return f
def ask(name, words, right, before=None, answer=None, most=60):
    if only and not any(o in name.lower() for o in only): return
    f = before() if before else None; time.sleep(0.6); n = len(log()); t = time.time(); tell("--do", words)
    if answer: until(lambda: re.search(r"^ask: ", log()[n:], re.M), most) and (time.sleep(0.8), tell("--yes" if answer == "yes" else "--no"))
    end = until(lambda: re.search(r"^(done|sorry): (.*)$", log()[n:], re.M), most); took = time.time() - t; time.sleep(0.7)
    try: ok = bool(right(f, end))
    except Exception as e: ok = False; print("   ", repr(e))
    R.append(ok); print(f"{'ok  ' if ok else 'FAIL'}  {name}: {words!r} {took:.1f} s | {end[0] if end else 'no end'}", flush=True)
    if not ok: print("      " + "\n      ".join(log()[n:].strip().splitlines()[-12:])); print("      on screen:", see()[:700])
text = lambda f: (time.sleep(0.5), f.read_text(errors="replace"))[1]
done = lambda e: e and e[1] == "done"
def start():
    """the test build of Swooplet, started anew, with its log"""
    tell("--quit") if sp.run(["pgrep", "-f", str(EXE)], capture_output=True).stdout else None; time.sleep(1); LOG.write_text("")
    sp.run(["open", "--env", "SWOOPLET_LOG=1", "--env", "SWOOPLET_EAR=1", "--stdout", LOG, "--stderr", LOG, APP], check=True)
    until(lambda: "model: ready" in log(), 60); time.sleep(1)                      # a second start before that would become a second Swooplet
    s = until(lambda: see(), 30); print("Swooplet runs:", (s or "no answer")[:160])
    if "permissions (true" not in (s or ""): sys.exit("Accessibility is not allowed yet: System Settings, Privacy & Security, Accessibility, Swooplet")
if __name__ == "__main__":
    start()
    save = lambda f: (tell("--do", "save it"), time.sleep(1.2), text(f))[2]
    ask("open", "open the calculator", lambda f, e: done(e) and "Calculator" in see())
    ask("list", "make me a grocery list with milk, eggs and bread", lambda f, e: all(w in save(f).lower() for w in ("milk", "egg", "bread")), paper)
    ask("type", "type hello from Swooplet", lambda f, e: "hello from swooplet" in save(f).lower(), paper)
    ask("question", "what is 509 times 100", lambda f, e: "50900" in re.sub(r"[ ,.]", "", log()[-3000:]))
    ask("scroll", "scroll to the bottom", lambda f, e: done(e), lambda: paper("\n".join(f"Line {i}" for i in range(1, 300))))
    ask("draw", "point at the close button", lambda f, e: done(e), paper)
    ask("window", "put the window on the left", lambda f, e: done(e), paper)
    ask("yes", "close the window", lambda f, e: done(e), lambda: paper("some words"))
    ask("yes to delete", "select all, then click delete", lambda f, e: done(e) and "old words" not in save(f), lambda: paper("old words"), answer="yes")
    ask("no to delete", "select all, then click delete", lambda f, e: "old words" in save(f), lambda: paper("old words"), answer="no")
    ask("sorry", "click the purple elephant", lambda f, e: e and e[1] == "sorry", paper)
    ask("no such app", "open Photoshop", lambda f, e: e and (e[1] == "sorry" or "Left it alone" in e[2]), paper, answer="no")
    ask("long calculator", "open the calculator, then press 1, then press 2, then press times, then press 8, then press equals", lambda f, e: re.search(r"12\D*8\D.*\D96\D", see()), most=90)
    ask("long list", "make a shopping list with rice and apples, then save it, then put the window on the left, then go to the top", lambda f, e: done(e) and all(w in text(f).lower() for w in ("rice", "apple")), paper, most=90)
    ask("long two apps", "make a shopping list with rice, apples and milk, then save it, then put the window on the left, then open the calculator, then put the window on the right, then work out 12 times 15", lambda f, e: all(w in text(f).lower() for w in ("rice", "apple", "milk")) and "180" in see(), paper, most=120)
    tell("--clear"); print(f"{sum(R)} of {len(R)} right")
