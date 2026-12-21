"""Drags and long tasks on a real Mac: how many work, how far the others get, and how smooth the drags are.

  python3 mac_bench.py                      lists what it would do; touches nothing (--dry-run)
  python3 mac_bench.py --mock               checks the test set itself, without the desktop, the app or a model
  python3 mac_bench.py --real [name ...]    does it, with the test build of mac_app.sh (takes the screen for some minutes)
  python3 mac_bench.py --real --json before.json --label before
  python3 mac_bench.py --compare before.json after.json

It only works in its own folder, its own TextEdit file, the calculator and its own page in Safari, served on this Mac only.
Keep your hands off the mouse during --real: Swooplet stops when a person takes it."""
import argparse, http.server, json, re, subprocess as sp, sys, tempfile, threading, time, urllib.request
from pathlib import Path

T = Path(tempfile.gettempdir()) / "swooplet-bench"

# ---------- the pages: each one tells the script what state it is in ----------

SCRIPT = """
const S={}, Q={moves:0,jump:0,ms:0,down:0,up:0}; let last=null, t0=0;
const send=()=>fetch('/state/'+location.pathname.split('/').pop(),{method:'POST',body:JSON.stringify({...S,drag:Q})});
const set=(k,v)=>{S[k]=v;send()}, $=id=>document.getElementById(id);
addEventListener('pointerdown',e=>{Object.assign(Q,{moves:0,jump:0,ms:0});Q.down++;last=[e.clientX,e.clientY];t0=e.timeStamp},true);
addEventListener('pointermove',e=>{if(!e.buttons||!last)return;for(const c of (e.getCoalescedEvents?.()||[e])){Q.moves++;
  Q.jump=Math.max(Q.jump,Math.round(Math.hypot(c.clientX-last[0],c.clientY-last[1])));last=[c.clientX,c.clientY]}},true);
addEventListener('pointerup',e=>{Q.up++;Q.ms=Math.round(e.timeStamp-t0);last=null;setTimeout(send,30)},true);
const steps=[]; const step=n=>{steps.push(n);set('steps',steps)};
"""
STYLE = "body{font:20px -apple-system;margin:40px;user-select:none}button,input,select{font:20px -apple-system;margin:8px;padding:8px 16px}.box{width:220px;height:140px;border:2px solid #888;border-radius:12px;padding:12px;display:inline-block;margin:0 160px 0 0;vertical-align:top}.card{padding:14px 18px;background:#cde;border-radius:10px;width:120px;touch-action:none;cursor:grab}li{padding:12px;margin:6px;background:#eee;list-style:none;width:260px;touch-action:none}"
def page(title, body, script=""): return f"<!doctype html><meta charset=utf-8><title>{title}</title><style>{STYLE}</style><h2>{title}</h2>{body}<script>{SCRIPT}{script};send()</script>"
def buttons(*names, extra=""): return "".join(f"<button onclick=\"step('{n}')\">{n}</button>" for n in names) + extra
# a thing that follows the pointer, and where it was let go
CARRY = """
const carry=(el,drop)=>{let g=null;el.onpointerdown=e=>{g=[e.clientX,e.clientY];el.setPointerCapture(e.pointerId)};
 el.onpointermove=e=>{if(g)el.style.transform=`translate(${e.clientX-g[0]}px,${e.clientY-g[1]}px)`};
 el.onpointerup=e=>{if(!g)return;g=null;el.style.transform='';el.style.pointerEvents='none';const at=document.elementFromPoint(e.clientX,e.clientY);el.style.pointerEvents='';drop(at,e)}};
"""
PAGES = {
    "slider": page("Volume", "<input id=v type=range min=0 max=100 value=10 style='width:600px' aria-label=Volume> <b id=n>10</b>", "$('v').oninput=e=>{$('n').textContent=e.target.value;set('volume',+e.target.value)};S.volume=10"),
    "card": page("Board", "<div class=box id=todo>To do<div class=card id=c>Report</div></div><div class=box id=finished>Finished</div>", CARRY + "carry($('c'),at=>{const b=at&&at.closest('.box');if(b){b.append($('c'));set('box',b.id)}});S.box='todo'"),
    "order": page("Songs", "<ul id=l><li>Alpha<li>Bravo<li>Charlie<li>Delta</ul>", CARRY + "const now=()=>set('order',[...$('l').children].map(x=>x.textContent.trim()));for(const li of $('l').children)carry(li,(at,e)=>{const o=at&&at.closest('li');if(o&&o!==li){const r=o.getBoundingClientRect();o[e.clientY<r.y+r.height/2?'before':'after'](li)}now()});S.order=['Alpha','Bravo','Charlie','Delta']"),
    "drop": page("Upload", "<div class=card id=c draggable=true>Photo</div><br><br><div class=box id=in>Drop the photo here</div>", "$('c').ondragstart=e=>e.dataTransfer.setData('text','Photo');$('in').ondragover=e=>e.preventDefault();$('in').ondrop=e=>{e.preventDefault();$('in').textContent='Photo received';set('dropped',e.dataTransfer.getData('text'))};S.dropped=''"),
    "select": page("Reading", "<p id=p style='user-select:text;font-size:28px'>The quick brown fox jumps over the lazy dog</p>", "document.addEventListener('selectionchange',()=>set('selected',String(getSelection())));S.selected=''"),
    "resize": page("Resize me", "<p>This window can be made smaller.</p>", "S.start=[outerWidth,outerHeight];S.size=S.start;onresize=()=>set('size',[outerWidth,outerHeight])"),
    "form": page("Sign up", "<input id=name placeholder='Name' aria-label=Name><input id=city placeholder='City' aria-label=City><label><input id=news type=checkbox>Newsletter</label><button id=b>Send</button><p id=o></p>", "for(const i of ['name','city'])$(i).oninput=e=>set(i,e.target.value);$('news').onchange=e=>set('news',e.target.checked);$('b').onclick=()=>{$('o').textContent='Sent';set('sent',true)}"),
    "buttons": page("Machine", buttons("Power", "Lights", "Music", "Heater", "Alarm")),
    "many": page("Keypad", buttons("Red", "Blue", "Green")),
    "repeat": page("Counter", buttons("Add", "Done", extra="<p>Items</p>")),
    "slow": page("Order", "<button id=a onclick=\"step('Start');setTimeout(()=>{$('w').textContent='Ready';$('x').hidden=false},2000)\">Start</button><p id=w>Waiting</p><span id=x hidden>" + buttons("Pay later", "Confirm", "Print") + "</span>"),
}

# ---------- the tasks: what to say, and what must be true afterwards (one entry for each part) ----------

def ordered(wanted, got):
    """how many of these came, in this order"""
    i = 0
    for g in got or []: i += i < len(wanted) and g == wanted[i]
    return [n < i for n in range(len(wanted))]
def press(names): return "press " + ", then press ".join(names)
THREE = ["Red", "Blue", "Green"]; MANY = THREE * 6; ROOMS = ["Power", "Lights", "Music", "Heater", "Alarm"]
TASKS = {}
def task(name, kind, words, judge, start, good, where, **more): TASKS[name] = dict(name=name, kind=kind, words=words, judge=judge, start=start, good=good, where=where, **more)
def has(s, *words): return [w.lower() in s.get("text", "").lower() for w in words]

FILES = {"Invoice.txt": "a", "Letter.txt": "b"}; TREE = {"files": ["Archive/", "Invoice.txt", "Letter.txt", "Photos/"]}
def moved(what, into): return lambda s: [f"{into}/{what}" in s["files"] and what not in s["files"]]
def after(what, into): return {"files": sorted([f for f in TREE["files"] if f != what] + [f"{into}/{what}"])}
task("file into folder", "drag", "drag Invoice.txt into the Archive folder", moved("Invoice.txt", "Archive"), TREE, after("Invoice.txt", "Archive"), "finder")
task("other file", "drag", "drag the letter to the Photos folder", moved("Letter.txt", "Photos"), TREE, after("Letter.txt", "Photos"), "finder")
task("folder into folder", "drag", "drag the Photos folder into Archive", moved("Photos/", "Archive"), TREE, after("Photos/", "Archive"), "finder")
task("slider", "drag", "drag the volume slider to the middle", lambda s: [40 <= s["volume"] <= 60], {"volume": 10}, {"volume": 52}, "slider")
task("card into box", "drag", "drag the Report card into the Finished box", lambda s: [s["box"] == "finished"], {"box": "todo"}, {"box": "finished"}, "card")
task("reorder a list", "drag", "drag Delta to the top of the list", lambda s: [s["order"][0] == "Delta"], {"order": ["Alpha", "Bravo", "Charlie", "Delta"]}, {"order": ["Delta", "Alpha", "Bravo", "Charlie"]}, "order")
task("drop on a page", "drag", "drag the photo to the box below it", lambda s: [s["dropped"] == "Photo"], {"dropped": ""}, {"dropped": "Photo"}, "drop")
task("select by dragging", "drag", "select the sentence about the fox by dragging over it", lambda s: [len(s["selected"].strip()) >= 30], {"selected": ""}, {"selected": "The quick brown fox jumps over the lazy dog"}, "select")
task("resize a window", "drag", "drag the bottom right corner of the window to make it smaller", lambda s: [s["start"][0] - s["size"][0] > 60 or s["start"][1] - s["size"][1] > 60], {"start": [1200, 800], "size": [1200, 800]}, {"start": [1200, 800], "size": [900, 610]}, "resize")

task("calculator", "long", "open the calculator, then press 1, then press 2, then press times, then press 8, then press equals", lambda s: ["calculator" in s["see"].lower(), bool(re.search(r"\b96\b", s["see"]))], {"see": "TextEdit"}, {"see": "Calculator 12×8 96"}, "screen", steps=6)
task("list and window", "long", "make a shopping list with rice and apples, then save it, then put the window on the left, then go to the top", lambda s: has(s, "rice", "apple"), {"text": ""}, {"text": "Rice\nApples"}, "paper", steps=4)
task("two apps", "long", "make a shopping list with rice, apples and milk, then save it, then put the window on the left, then open the calculator, then work out 12 times 15", lambda s: has(s, "rice", "apple", "milk") + ["180" in s["see"]], {"text": "", "see": ""}, {"text": "rice apples milk", "see": "Calculator 180"}, "paper", steps=5)
task("form", "long", "type Ada into Name, then type London into City, then tick Newsletter, then press Send", lambda s: [s.get("name", "").strip() == "Ada", s.get("city", "").strip() == "London", s.get("news") is True, s.get("sent") is True], {}, {"name": "Ada", "city": "London", "news": True, "sent": True}, "form", steps=4)
task("five buttons", "long", press(ROOMS), lambda s: ordered(ROOMS, s.get("steps")), {}, {"steps": ROOMS}, "buttons", steps=5)
task("eighteen steps", "long", press(MANY), lambda s: ordered(MANY, s.get("steps")), {}, {"steps": MANY}, "many", steps=18, most=240)
task("same step again", "long", "press Add, press Add, press Add, then press Done", lambda s: ordered(["Add"] * 3 + ["Done"], s.get("steps")) + [(s.get("steps") or []).count("Add") == 3], {}, {"steps": ["Add"] * 3 + ["Done"]}, "repeat", steps=4)
task("slow page", "long", "press Start, then press Pay later, then press Confirm, then press Print", lambda s: ordered(["Start", "Pay later", "Confirm", "Print"], s.get("steps")), {}, {"steps": ["Start", "Pay later", "Confirm", "Print"]}, "slow", steps=4)

# ---------- the page server ----------

class Pages(http.server.BaseHTTPRequestHandler):
    states = {}
    def reply(self, body="", code=200):
        self.send_response(code); self.send_header("Content-Type", "text/html; charset=utf-8"); self.send_header("Cache-Control", "no-store"); self.end_headers(); self.wfile.write(body.encode())
    def do_GET(self):
        name = self.path.split("?")[0].strip("/"); self.reply(PAGES[name]) if name in PAGES else self.reply("", 404)
    def do_POST(self):
        name = self.path.split("/")[-1]; body = self.rfile.read(min(int(self.headers.get("Content-Length", 0)), 100_000))
        if name in PAGES: Pages.states[name] = json.loads(body)
        self.reply()
    def log_message(self, *_): pass
def serve():
    s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages); threading.Thread(target=s.serve_forever, daemon=True).start(); return f"http://127.0.0.1:{s.server_address[1]}"

# ---------- without the desktop ----------

def mock(tasks):
    """Every judge must say no before, yes after, and count the parts in between; every page must be served and report back."""
    base = serve(); wrong = []
    for t in tasks:
        before, good = t["judge"](t["start"]), t["judge"](t["good"]); why = ""
        if all(before): why = "it is already done before it begins"
        elif not all(good): why = f"the right end is not accepted: {good}"
        elif len(before) != len(good): why = "the number of parts changes"
        elif "steps" in t["good"] and sum(t["judge"]({"steps": t["good"]["steps"][:2]})) not in (2, 3): why = "two steps are not counted as two"
        if t["where"] in PAGES:
            html = urllib.request.urlopen(f"{base}/{t['where']}").read().decode()
            req = urllib.request.Request(f"{base}/state/{t['where']}", json.dumps(t["good"]).encode(), method="POST"); urllib.request.urlopen(req)
            if "send()" not in html or Pages.states.get(t["where"]) != t["good"]: why = why or "the page does not report its state"
        if t["kind"] == "long" and t["steps"] < 4: why = why or "a long task has at least four steps"
        print(f"{'FAIL' if why else 'ok  '}  {t['kind']:4}  {t['name']}{': ' + why if why else ''}"); wrong += [t["name"]] if why else []
    print(f"{len(tasks) - len(wrong)} of {len(tasks)} right (mock: nothing was done on the screen)"); return not wrong

# ---------- with the desktop ----------

def tree(folder): return sorted(str(p.relative_to(folder)) + ("/" if p.is_dir() else "") for p in folder.rglob("*") if not p.name.startswith("."))
def real(tasks):
    import mac_try as m
    m.start(); T.mkdir(exist_ok=True); base = serve(); out = []
    for n, t in enumerate(tasks):
        w = t["where"]
        if w == "finder":
            f = T / f"Try {int(time.time())} {n}"; [(f / d).mkdir(parents=True) for d in ("Archive", "Photos")]; [(f / k).write_text(v) for k, v in FILES.items()]
            sp.run(["open", f]); m.until(lambda: f.name in m.see(), 8); state = lambda: {"files": tree(f)}
        elif w in PAGES:
            Pages.states.pop(w, None); sp.run(["open", "-a", "Safari", f"{base}/{w}?{n}"]); m.until(lambda: w in Pages.states, 15); state = lambda: Pages.states.get(w, t["start"])
        elif w == "paper":
            f = m.paper(); state = lambda: {"text": f.read_text(errors="replace"), "see": m.see()}
        else: state = lambda: {"see": m.see()}
        time.sleep(1); at = len(m.log()); began = time.time(); m.tell("--do", t["words"])
        end = m.until(lambda: re.search(r"^(done|sorry): (.*)$", m.log()[at:], re.M), t.get("most", 120)); took = time.time() - began; time.sleep(1)
        try: s = state(); parts = t["judge"](s)
        except Exception as e: s, parts = {}, [False]; print("   ", repr(e))
        if not end: m.tell("--clear"); m.until(lambda: re.search(r"^(done|sorry): ", m.log()[at:], re.M), 5)
        r = dict(name=t["name"], kind=t["kind"], ok=all(parts), parts=sum(parts), of=len(parts), seconds=round(took, 1), end=end[0] if end else "no end", drag=s.get("drag") if t["kind"] == "drag" else None)
        out.append(r); d = r["drag"]
        print(f"{'ok  ' if r['ok'] else 'FAIL'}  {r['kind']:4}  {r['name']}: {r['parts']}/{r['of']} {r['seconds']} s | {r['end'][:120]}" + (f" | {d['moves']} moves, biggest {d['jump']} px, {d['ms']} ms, {d['down']} down {d['up']} up" if d else ""), flush=True)
    m.tell("--clear"); return out
def table(results, label):
    good = lambda k: f"{sum(r['ok'] for r in results if r['kind'] == k)} of {sum(r['kind'] == k for r in results)}"
    lines = [f"| {label or 'task'} | kind | result | parts | seconds |", "| --- | --- | --- | ---: | ---: |"]
    lines += [f"| {r['name']} | {r['kind']} | {'ok' if r['ok'] else 'FAIL'} | {r['parts']}/{r['of']} | {r['seconds']} |" for r in results]
    return "\n".join(lines + ["", f"Drags {good('drag')}, long tasks {good('long')}."])
def compare(a, b):
    a, b = (json.loads(Path(p).read_text()) for p in (a, b)); old = {r["name"]: r for r in a["results"]}
    print(f"| task | {a['label'] or 'first'} | {b['label'] or 'second'} |\n| --- | --- | --- |")
    say = lambda r: f"{'ok' if r['ok'] else 'FAIL'} {r['parts']}/{r['of']}, {r['seconds']} s" if r else "not run"
    for r in b["results"]: print(f"| {r['name']} | {say(old.get(r['name']))} | {say(r)} |")

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("names", nargs="*", help="only tasks whose name or kind has this in it")
    for f in ("--dry-run", "--mock", "--real", "--markdown"): p.add_argument(f, action="store_true")
    p.add_argument("--json", metavar="FILE"); p.add_argument("--label", default=""); p.add_argument("--compare", nargs=2, metavar="FILE")
    a = p.parse_args()
    if a.compare: sys.exit(compare(*a.compare))
    chosen = [t for t in TASKS.values() if not a.names or any(n.lower() in t["name"] or n.lower() == t["kind"] for n in a.names)]
    if not chosen: sys.exit("no task has that name")
    if a.mock: sys.exit(0 if mock(chosen) else 1)
    if not a.real:
        for t in chosen: print(f"{t['kind']:4}  {t['name']}: {t['words']!r} (in: {t['where']}, parts judged: {len(t['judge'](t['good']))})")
        sys.exit(print(f"{len(chosen)} tasks. Nothing was done; --mock checks them, --real does them."))
    sys.argv = sys.argv[:1]                                                         # mac_try reads names from there too
    results = real(chosen)
    if a.json: Path(a.json).write_text(json.dumps({"label": a.label, "results": results}, indent=1))
    print("\n" + table(results, a.label) if a.markdown else f"{sum(r['ok'] for r in results)} of {len(results)} right")
