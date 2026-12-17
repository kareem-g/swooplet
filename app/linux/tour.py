#!/usr/bin/python3
"""Uses Swooplet like a person does, on a real (invisible) desktop: types and says commands, then looks into the apps to see
whether it really happened. `tour.py OUT` tests; `tour.py OUT film` also makes OUT/film.mp4.
Run: dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" /usr/bin/python3 app/linux/tour.py OUT [film]"""
import json, os, re, subprocess as sp, sys, tempfile, threading, time
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

out = os.path.abspath(sys.argv[1]); film = "film" in sys.argv[2:]; os.makedirs(out, exist_ok=True)
tmp = tempfile.mkdtemp(); voice = os.environ.get("VOICE", "en_US-libritts_r-medium"); only = os.environ.get("ONLY", "")
os.environ.update(XDG_SESSION_TYPE="x11", XDG_CURRENT_DESKTOP="XFCE", GTK_THEME="Adwaita", NO_AT_BRIDGE="0", SWOOPLET_LOG="1", RUST_BACKTRACE="1")
os.environ.setdefault("XDG_RUNTIME_DIR", tempfile.mkdtemp()); os.chmod(os.environ["XDG_RUNTIME_DIR"], 0o700)
def run(*a, **k): return sp.run([str(x) for x in a], capture_output=True, text=True, **k).stdout.strip()
def start(*a, log=None): return sp.Popen([str(x) for x in a], stdout=log or sp.DEVNULL, stderr=sp.STDOUT, stdin=sp.DEVNULL)
def until(f, most=20, every=0.25):
    end = time.time() + most
    while time.time() < end:
        try:
            if f(): return True
        except Exception: pass
        time.sleep(every)
    return False

# ---------- the desktop ----------
run("convert", "-size", "1280x800", "gradient:#2b5a9b-#c98fb4", f"{tmp}/wall.png")
start("xfwm4", "--compositor=on"); start("/usr/libexec/at-spi-bus-launcher", "--launch-immediately"); time.sleep(3); run("feh", "--no-fehbg", "--bg-fill", f"{tmp}/wall.png")
run("pulseaudio", "--start", "--exit-idle-time=-1"); run("pactl", "load-module", "module-null-sink", "sink_name=speaker"); run("pactl", "load-module", "module-null-sink", "sink_name=voice")
run("pactl", "set-default-sink", "speaker"); run("pactl", "set-default-source", "voice.monitor")
with open(os.path.expanduser("~/.asoundrc"), "w") as f: f.write("pcm.!default pulse\nctl.!default pulse\n")
run("gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>")
Atspi.init()

def app(name):
    d = Atspi.get_desktop(0)
    for i in range(d.get_child_count()):
        a = d.get_child_at_index(i)
        if a and name in (a.get_name() or "").lower(): return a
def every(n, deep=0):
    if n is None or deep > 25: return
    yield n
    for i in range(min(n.get_child_count(), 300)): yield from every(n.get_child_at_index(i), deep + 1)
def part(name, role): return next((n for n in every(app(name)) if n.get_role_name() in role and n.get_state_set().contains(Atspi.StateType.SHOWING)), None)
def words_of(n): return Atspi.Text.get_text(n, 0, -1) if n else ""
def doc(): return words_of(part("mousepad", ("text",)))
def caret(): return Atspi.Text.get_caret_offset(part("mousepad", ("text",)))
def down(): return max((Atspi.Value.get_current_value(n) for n in every(app("mousepad")) if n.get_role_name() == "scroll bar"), default=0)
def calc(): return " ".join(words_of(n) or n.get_name() or "" for n in every(app("calculator")) if n.get_role_name() in ("text", "entry", "label", "static"))
def window(kind):
    i = run("xdotool", "search", "--onlyvisible", "--class", kind).split()
    g = [dict(l.split("=") for l in run("xdotool", "getwindowgeometry", "--shell", w).splitlines()) for w in i]
    g = [{k: int(v) for k, v in x.items()} for x in g if int(x.get("WIDTH", 0)) > 100]
    for x in g:                                         # without the shadow
        e = re.findall(r"\d+", run("xprop", "-id", x["WINDOW"], "_GTK_FRAME_EXTENTS").split("=")[-1]) if x else []
        if len(e) == 4: l, r, t, b = map(int, e); x["X"] += l; x["Y"] += t; x["WIDTH"] -= l + r; x["HEIGHT"] -= t + b
    return g[-1] if g else None
def left(kind): w = window(kind); return w and w["X"] < 100 and w["WIDTH"] < 760
def right(kind): w = window(kind); return w and w["X"] > 560
def saved(): return open(f"{tmp}/notes.txt").read()

def end(*names):
    for n in names: run("pkill", "-f", rf"^(\S*/)?{re.escape(n)}( |$)")          # -x knows only 15 letters of a name
    time.sleep(0.6)
def notes(text):
    end("mousepad", "gnome-calculator", "soffice.bin"); open(f"{tmp}/notes.txt", "w").write(text); start("mousepad", f"{tmp}/notes.txt"); until(lambda: app("mousepad") and part("mousepad", ("text",))); time.sleep(1.2)
def lines300(): notes("\n".join(f"line {i}" for i in range(1, 301)))
def nothing(): end("mousepad", "gnome-calculator", "soffice.bin")
SHAPES = """
import tkinter as t
w=t.Tk();w.title("Shapes");w.geometry("640x460+90+60");c=t.Canvas(w,bg="white");c.pack(fill="both",expand=True);s=t.Label(w,text="Nothing pressed",font=("DejaVu Sans",16));s.pack()
def hit(n):
    def f(e): s.config(text=n+" pressed");open(%r,"w").write(n)
    return f
for n,k,x,y in [("green circle","oval",90,60),("red square","rect",380,50),("blue circle","oval",400,250),("yellow square","rect",100,260)]:
    i=(c.create_oval if k=="oval" else c.create_rectangle)(x,y,x+120,y+120,fill=n.split()[0],outline="");c.tag_bind(i,"<Button-1>",hit(n))
w.mainloop()""" % f"{tmp}/shape"
def shapes():
    nothing(); open(f"{tmp}/shape", "w").close(); open(f"{tmp}/shapes.py", "w").write(SHAPES); start("/usr/bin/python3", f"{tmp}/shapes.py"); time.sleep(2.5)
def sheet(): nothing(); run("pkill", "-f", "shapes.py"); start("soffice", "--calc", "--norestore", "--nologo"); until(lambda: window("libreoffice"), 60); time.sleep(6)
def cell(x, y):
    run("xdotool", "key", "ctrl+Home", *["Right"] * x, *["Down"] * y, "ctrl+c"); time.sleep(1); return run("xclip", "-o", "-selection", "clipboard")

# ---------- Swooplet ----------
SET = os.path.expanduser("~/.config/app.swooplet.desktop/settings.json")
def settings(**k): os.makedirs(os.path.dirname(SET), exist_ok=True); json.dump(k, open(SET, "w"))
os.environ["SWOOPLET_NOTES"] = "1"; log = open(f"{out}/app.log", "w"); settings(); swooplet = start("swooplet", log=log)
def said(): return [l for l in open(f"{out}/app.log", errors="replace").read().splitlines() if not l.startswith(("ALSA", "keyboard "))]
def notes_of(since): return [l for l in open(f"{out}/app.log", errors="replace").read().splitlines()[since:] if l.startswith("keyboard ")]
def popup(): return next((w for w in run("xdotool", "search", "--onlyvisible", "--name", "^Swooplet$").split()), None)
def show():
    if not popup(): start("swooplet").wait(); until(popup, 8)
    p = popup() or 0
    try: run("xdotool", "windowactivate", "--sync", p, timeout=8)
    except sp.TimeoutExpired: print("      THE POPUP DOES NOT TAKE THE KEYBOARD:", run("xdotool", "getwindowfocus", "getwindowname"), run("xprop", "-id", p, "WM_HINTS").splitlines()[1:2], flush=True)
    time.sleep(0.3)
def speak(text, wait=True):
    f = f"{tmp}/say{abs(hash(text))}.wav"
    if not os.path.exists(f): sp.run([os.environ.get("PIPER", "piper"), "-m", voice, "--data-dir", os.environ.get("VOICES", "."), "-f", f, "--", text], capture_output=True)
    a = start("paplay", "-d", "speaker", f); b = start("paplay", "-d", "voice", f)
    if wait: a.wait(); b.wait()
ANSWER = re.compile(r"^(done|sorry|ask): ?(.*)"); begin = time.time(); film_p = None; R = []
def now(): return time.time() - begin
def ask(title, text, check, how="type", then=None, most=170, kind="one", hold=0):
    """then: what to answer to a question, "yes" or "no", said aloud"""
    r = {"kind": kind, "title": title, "words": text, "how": how}
    if how == "say":
        if popup(): start("swooplet").wait(); time.sleep(0.6)
        show(); time.sleep(0.5)
    elif how == "click" and popup():                                                                       # like a person: no key, only the mouse
        at = dict(x.split("=") for x in run("xdotool", "getwindowgeometry", "--shell", popup()).split() if "=" in x)
        run("xdotool", "mousemove", str(int(at["X"]) + int(at["WIDTH"]) // 2), str(int(at["Y"]) + int(at["HEIGHT"]) // 2)); time.sleep(0.2); run("xdotool", "click", "1"); time.sleep(0.5)
    else: show()
    n = len(said()); r["t0"] = now()
    if how == "say": speak(text)
    else: run("xdotool", "type", "--delay", "28", text); time.sleep(0.4); run("xdotool", "key", "Return")
    r["t1"] = now(); answer = lambda a: [m for m in map(ANSWER.match, said()[n:]) if m][a:]
    until(lambda: len(said()) > n, 20, 0.1) and until(lambda: answer(0), most, 0.1); got = answer(0)          # nothing at all: the popup did not get it
    if then and got and got[0][1] == "ask":
        r["asked"] = got[0][2]; time.sleep(0.8); speak(then); until(lambda: answer(1), 60, 0.1); got = answer(1)
    r["t2"] = now(); r["took"] = round(r["t2"] - r["t1"], 1); r["said"] = [l for l in said()[n:] if not l.startswith(("idle", "listen"))][-6:]
    time.sleep(1.2)
    try: r["ok"] = bool(until(lambda: check(r), 4))
    except Exception as e: r["ok"] = False; r["error"] = repr(e)
    time.sleep(1.0 + (hold if film else 0)); r["t3"] = now(); run("import", "-window", "root", f"{out}/{len(R) + 1:02d}.jpg"); R.append(r)
    print(("ok    " if r["ok"] else "FAIL  ") + f"{title}: {text!r} {r['took']} s | {' | '.join(r['said'][-3:])}"[:420], flush=True)
    json.dump(R, open(f"{out}/results.json", "w"), indent=1)
def did(r, *w): s = " ".join(r["said"]).lower(); return all(x.lower() in s for x in w) and "done:" in s

def everyday():
    nothing()
    ask("Open an app", "open the calculator", lambda r: window("calculator"))
    ask("Press a button", "press the seven button", lambda r: "7" in calc())
    ask("Move a window", "put this window on the right side", lambda r: right("calculator"))
    notes("")
    ask("Write a list", "make me a grocery list with milk, eggs, bread and two lemons", lambda r: all(w in doc().lower() for w in ("milk", "egg", "bread", "lemon")))
    ask("Keys", "select everything", lambda r: did(r))
    ask("Keys", "cut it", lambda r: doc().strip() == "")
    ask("Keys", "undo that", lambda r: "milk" in doc().lower())
    notes("")
    ask("Type exact words", "type Meeting at 10:30 with Lena & Omar, room #4", lambda r: "Meeting at 10:30 with Lena & Omar, room #4" in doc())
    ask("Use a menu", "turn on the line numbers", lambda r: run("gsettings", "get", "org.xfce.mousepad.preferences.view", "show-line-numbers") == "true" or did(r, "line numbers"))
    notes("")
    ask("Write an email", "write an email to Sam that I will be ten minutes late", lambda r: "sam" in doc().lower() and ("10" in doc() or "ten" in doc().lower()) and len(doc()) > 40)
    lines300(); at = down()
    ask("Scroll", "scroll down a bit", lambda r: down() > at)
    ask("Scroll", "take me to the very end", lambda r: caret() > 2000 or down() > 4000)
    ask("Scroll", "go back to the top", lambda r: caret() < 10 or down() < 5)
    ask("Show where something is", "where is the file menu", lambda r: did(r, "file menu"))
    ask("Draw", "draw a red arrow at the middle of the screen", lambda r: did(r, "arrow"))
    ask("Draw", "circle the top left corner in blue", lambda r: did(r, "circle"))
    ask("Write on the screen", "write Look here on the screen", lambda r: did(r))
    ask("Clear the drawings", "clear the drawings", lambda r: did(r))
    notes("Baked salmon with rice\n\n4 salmon fillets\n300 g rice\n1 broccoli\n2 spoons of soy sauce\n\nBake the salmon for 15 minutes at 200 degrees.\nCook the rice and the broccoli. Add the soy sauce.\n")
    ask("Ask about the screen", "what is this window about?", lambda r: any(l.startswith("answer:") and re.search("salmon|recipe", l.lower()) for l in r["said"]), hold=6)
    ask("Work out a sum", "what is 4197 times 771?", lambda r: any("3,235,887" in l for l in r["said"]), hold=2)
    notes("my secret plan")
    ask("Asks first, you say no", "delete everything", lambda r: "asked" in r and doc() == "my secret plan", then="No.")
    ask("Asks first, you say yes", "delete everything", lambda r: "asked" in r and doc() == "", then="Yes, do it.")
    lines300(); at = down()
    ask("By voice", "Scroll down.", lambda r: down() > at, how="say")
    ask("By voice", "Open the calculator.", lambda r: window("calculator"), how="say")
    notes("")
    ask("By voice", "Make a shopping list with apples, rice and olive oil.", lambda r: all(w in doc().lower() for w in ("apple", "rice", "oil")), how="say")
    shapes(); pressed = lambda: open(f"{tmp}/shape").read()
    ask("Find it by looking", "click the green circle", lambda r: pressed() == "green circle")
    ask("Find it by looking", "click the yellow square", lambda r: pressed() == "yellow square")
    run("pkill", "-f", "shapes.py")
    if run("which", "soffice"):
        sheet(); ask("Spreadsheet", "go to cell B3 and type 25", lambda r: cell(1, 2) == "25")
def long():
    nothing(); L = dict(kind="long", most=420)
    ask("5 steps: calculate", "open the calculator, then press 7, then press times, then press 8, then press equals", lambda r: "56" in calc(), **L)
    ask("Click on the popup", "press 5", lambda r: did(r, "Clicked 5"), how="click")
    notes("First line")
    ask("4 steps: add and save", "go to the end of the document, then press enter, then type Buy batteries, then save the file", lambda r: saved().split() == "First line Buy batteries".split(), **L)
    ask("4 steps: two windows", "put this window on the left, then open the calculator, then put the window on the right", lambda r: left("mousepad") and right("calculator"), **L)
    notes("one two three\n")
    ask("5 steps: copy", "select everything, then copy it, then go to the end of the document, then paste it, then save it", lambda r: saved().split() == "one two three one two three".split(), **L)
    notes("")
    ask("4 steps: list and layout", "make a shopping list with rice and apples, then save it, then put the window on the left, then go to the top", lambda r: "rice" in saved().lower() and "apple" in saved().lower() and left("mousepad"), **L)
    ask("10 steps: two apps", "open the calculator, then press 1, then press 2, then press plus, then press 3, then press equals, then put the window on the right, then open mousepad, then go to the end, then type The answer is 15", lambda r: "The answer is 15" in doc() and "15" in calc() and right("calculator"), **L)
    nothing()
    ask("In your own words", "open the calculator and work out 12 plus 30", lambda r: "42" in calc(), **L)

MINE = """
import os,tkinter as t
p=%r
w=t.Tk();w.title("My work");w.geometry("560x420+690+340");x=t.Text(w,font=("DejaVu Sans",15),wrap="word");x.pack(fill="both",expand=True);x.focus_set()
def keep():
    with open(p+"~","w") as f: f.write(x.get("1.0","end-1c"))
    os.replace(p+"~",p);w.after(100,keep)      # never half written
keep();w.mainloop()""" % f"{tmp}/mine"
STORY = "I keep writing my own text here while Swooplet does its job in the other window. My mouse stays where I put it, and every letter has to arrive. "
def beside(title, text, check, before=lambda: None, most=420, late=0.0):
    """Like `ask`, but the person goes on typing and moves their own mouse at the same time."""
    run("pkill", "-f", "mine.py"); time.sleep(0.3); open(f"{tmp}/mine.py", "w").write(MINE); start("/usr/bin/python3", f"{tmp}/mine.py"); until(lambda: run("xdotool", "search", "--name", "^My work$")); time.sleep(1)
    before()                                            # the window for Swooplet is in front when the command is given; then the person goes to their own
    me = run("xdotool", "search", "--name", "^My work$").split()[-1]; typed = []; lost = []; stop = []
    def person():
        until(lambda: len([l for l in said()[n:] if l.startswith(("think", "done"))]), 60, 0.05)      # as soon as the command is given, or a moment later
        time.sleep(late); run("xdotool", "mousemove", "900", "600"); run("xdotool", "windowactivate", "--sync", me)
        while not stop:
            for c in STORY:
                if stop: break
                if run("xdotool", "getactivewindow") != me: lost.append(c)
                run("xdotool", "type", "--delay", "0", c); typed.append(c); time.sleep(0.06)
    n = len(said()); t = threading.Thread(target=person); t.start()
    def right(r):
        stop.append(1); t.join(); time.sleep(0.5); mine = open(f"{tmp}/mine").read(); r["mine"] = [len(mine), len(typed)]; r["mouse"] = run("xdotool", "getmouselocation", "--shell").split()[:2]
        r["front"] = run("xdotool", "getactivewindow", "getwindowname"); r["not_in_front"] = len(lost); r["work"] = bool(until(lambda: check(r), 4))
        return r["work"] and mine == "".join(typed) and r["mouse"] == ["X=900", "Y=600"] and r["front"] == "My work"
    once = []; begun = len(open(f"{out}/app.log", errors="replace").read().splitlines())
    ask(title, text, lambda r: once[0] if once else once.append(right(r)) or once[0], kind="beside", most=most)
    r = R[-1]; print("      the person's letters:", r.get("mine"), "mouse:", r.get("mouse"), "in front:", r.get("front"), "letters typed while another window was in front:", r.get("not_in_front"), "the task itself:", r.get("work"), flush=True)
    if not r["ok"]: print(f"      my window is {int(me):x}. What Swooplet noted:\n        " + "\n        ".join(notes_of(begun)[:60]), flush=True)
def again(**k):
    """Starts Swooplet with other settings."""
    global swooplet
    n = len(said()); swooplet.terminate(); time.sleep(3); settings(**k); swooplet = start("swooplet", log=log); until(lambda: any(l.startswith("model: ready") for l in said()[n:]), 240, 1)
def online():
    """Needs internet. Wikipedia gets two questions, not more."""
    again(web=True); notes("my own notes"); answer = lambda r, w: any(l.startswith("answer:") and re.search(w, l) for l in r["said"])
    ask("Look something up", "look up the height of the Eiffel Tower", lambda r: answer(r, "330|1,083") and any("Searched Wikipedia" in l for l in r["said"]), kind="web", hold=4)
    time.sleep(5)
    ask("A question about the world", "who wrote The Old Man and the Sea?", lambda r: answer(r, "Hemingway") and any("Searched Wikipedia" in l for l in r["said"]), kind="web", hold=4)
    ask("A question about the screen", "what does this text say?", lambda r: answer(r, "notes") and not any("Wikipedia" in l for l in r["said"]), kind="web", hold=4)
def together():
    again(background=True)
    for late in ((0, 0.04, 0.08, 0.15, 0.4) if only == "together" else (0,)):      # alone, it looks for trouble at many moments
        beside("While you keep working", "make me a grocery list with milk, eggs and bread", lambda r: all(w in doc().lower() for w in ("milk", "egg", "bread")), lambda: (notes(""), run("xdotool", "search", "--class", "mousepad", "windowmove", "20", "40")), late=late)
        beside("While you keep working", "open the calculator, then press 7, then press times, then press 8, then press equals", lambda r: "56" in calc(), nothing, late=late)
        beside("While you keep working", "go to the end of the document, then press enter, then type Buy batteries, then save the file", lambda r: saved().split() == "First line Buy batteries".split(), lambda: notes("First line"), late=late)
    for late in ((0, 0.02, 0.06, 0.1, 0.12, 0.2, 0.25, 0.3, 0.5, 0.7) if only == "together" else ()):      # a program that opens is the hardest part
        beside("While you keep working", "open the calculator, then press 7, then press times, then press 8, then press equals", lambda r: "56" in calc(), nothing, late=late)
    marks = re.findall(r"marked|window \w+ came: front (\w+) typing (\w+) person (\w+)", "\n".join(notes_of(0))); came = [m for m in marks if m[0]]
    print(f"programs opened: {len(came)}, took the keyboard for a moment: {sum(len(set(m)) > 1 for m in came)}")
    run("pkill", "-f", "mine.py"); print("second pointers:", run("xinput", "list", "--short").count("master pointer") - 1)

ready = until(lambda: any(l.startswith("model: ready") for l in said()), 240, 1); print("model ready" if ready else "THE MODEL DID NOT START", [l for l in said() if l.startswith("model")], f"{now():.0f} s", flush=True)
assert swooplet.poll() is None, "\n".join(said()[-30:])
if film:
    raw = f"{tmp}/raw.mkv"; begin = time.time()
    film_p = sp.Popen(["ffmpeg", "-loglevel", "error", "-y", "-thread_queue_size", "512", "-f", "x11grab", "-framerate", "12", "-video_size", "1280x800", "-i", os.environ["DISPLAY"], "-thread_queue_size", "512", "-f", "pulse", "-i", "speaker.monitor", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "20", "-c:a", "aac", raw], stdin=sp.PIPE); time.sleep(1.5)
if only in ("", "everyday"): everyday()
if only in ("", "long"): long()
if only in ("", "web"): online()
if only in ("", "together"): together()
use = run("ps", "-eo", "rss=,comm="); print("memory in MB:", {l.split()[1]: int(l.split()[0]) // 1024 for l in use.splitlines() if re.search("swooplet|llama|WebKit", l)})
for k in ("one", "long", "web", "beside"):
    a = [r for r in R if r["kind"] == k]
    if a: print(f"{dict(one='everyday', long='long tasks', web='web search', beside='beside the person')[k]}: {sum(r['ok'] for r in a)} of {len(a)} right, middle time {sorted(r['took'] for r in a)[len(a) // 2]} s")
def lasts(f, what="format"): return float(run("ffprobe", "-v", "error", *(["-select_streams", what] if what != "format" else []), "-show_entries", ("stream" if what != "format" else "format") + "=duration", "-of", "csv=p=0", f).split()[0])
if film:
    time.sleep(4); stop = now(); film_p.communicate(b"q", timeout=60); late = max(0.0, stop - lasts(raw)); print(f"the recording began {late:.2f} s late")
swooplet.terminate(); time.sleep(3); nothing(); print("left over:", run("pgrep", "-l", "llama-server") or "nothing")

# ---------- the film: waiting is shown faster, and says so ----------
if film:
    font = "/usr/share/fonts/truetype/dejavu/DejaVuSans%s.ttf"; parts = []
    def clip(a, b, fast, top, low, colour="white"):
        i = len(parts); f = f"{tmp}/p{i:03d}.mp4"; long_ = max(0.2, b - a)
        for n, t in (("a", top), ("b", low)): open(f"{tmp}/{n}{i}.txt", "w").write(t)
        v = f"setpts=(PTS-STARTPTS)/{fast},fps=24,pad=1280:896:0:96:color=0x15171c,drawtext=fontfile={font % '-Bold'}:textfile={tmp}/a{i}.txt:expansion=none:x=28:y=18:fontsize=26:fontcolor=white,drawtext=fontfile={font % ''}:textfile={tmp}/b{i}.txt:expansion=none:x=28:y=58:fontsize=19:fontcolor={colour},format=yuv420p"
        sound = "asetpts=PTS-STARTPTS" if fast == 1 else "volume=0"
        sp.run(["ffmpeg", "-loglevel", "error", "-y", "-ss", f"{a:.2f}", "-t", f"{long_:.2f}", "-i", raw, "-vf", v, "-af", f"{sound},aresample=44100,apad", "-t", f"{long_ / fast:.2f}", "-c:v", "libx264", "-crf", "23", "-preset", "fast", "-c:a", "aac", "-ac", "2", f], check=True); parts.append(f)
    def card(text, secs=4):
        i = len(parts); f = f"{tmp}/p{i:03d}.mp4"; open(f"{tmp}/c{i}.txt", "w").write(text)
        sp.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=0x15171c:s=1280x896:r=24", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-vf", f"drawtext=fontfile={font % ''}:textfile={tmp}/c{i}.txt:expansion=none:x=90:y=(h-text_h)/2:fontsize=30:line_spacing=16:fontcolor=white,format=yuv420p", "-t", str(secs), "-c:v", "libx264", "-crf", "23", "-c:a", "aac", f], check=True); parts.append(f)
    off = late
    good = lambda k: f"{sum(r['ok'] for r in R if r['kind'] == k)} of {sum(r['kind'] == k for r in R)}"
    card("Swooplet - test with the trial model\n\nThe model runs on a small GitHub computer without a\ngraphics chip, so it is slow. Only web search uses the internet.\nRecording the screen slows it down even more.\nWaiting is sped up. The real time is always shown.", 6)
    for i, r in enumerate(R):
        if r["kind"] != "one" and (i == 0 or R[i - 1]["kind"] != r["kind"]): card(dict(long="Long tasks\n\nSeveral steps from one sentence", web="Web search\n\nOff until you switch it on.\nOnly the words of the question are sent", beside="Work in the background\n\nThe person keeps typing in their own window\nwhile Swooplet works in another one")[r["kind"]], 4)
        how = "says" if r["how"] == "say" else "types"; top = f"{i + 1}/{len(R)}  {r['title']}"; q = r["words"] if len(r["words"]) < 100 else r["words"][:97] + "..."
        wait = r["t2"] - r["t1"]; aim = 3.0 if r["kind"] in ("one", "web") else 12.0; fast = round(max(1.0, wait / aim), 1)
        clip(r["t0"] - off, r["t1"] - off, 1, top, f"The person {how}: {q}")
        clip(r["t1"] - off, r["t2"] - off, fast, top, f"{q}" if fast == 1 else f"Working, shown {fast:g} times faster")
        clip(r["t2"] - off, r["t3"] - off, 1, top, f"{'Worked' if r['ok'] else 'Went wrong'}. It took {r['took']:g} s here", "0x7ee2a8" if r["ok"] else "0xff9b8f")
    card(f"Everyday commands: {good('one')} worked\nLong tasks: {good('long')} worked\nWeb search: {good('web')} worked\nIn the background: {good('beside')} worked\n\nTrial model. A better one was still training when this was made.", 5)
    open(f"{tmp}/all.txt", "w").write("".join(f"file '{p}'\n" for p in parts))
    sp.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i", f"{tmp}/all.txt", "-c", "copy", "-movflags", "+faststart", f"{out}/film.mp4"], check=True)
    long_ = [lasts(f"{out}/film.mp4", k) for k in "va"]; print("film:", round(os.path.getsize(f"{out}/film.mp4") / 1e6, 1), "MB, picture and sound in seconds:", long_, "" if abs(long_[0] - long_[1]) < 1 else "THE FILM IS BROKEN")
