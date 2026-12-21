"""Commands for the all-in-one Swooplet (LFM3-Omni-2B). Builds on lfm_data.py and adds: show, write, two steps in one sentence, and sentences that stop in the middle.

The model gets the numbered list of what is on the screen (or a picture), then what the person says as text or as sound. Answer, one action per line:
  click 012 | double 012 | right 012      row 012 of the list            click 412 087   a point on a picture (000-999)
  show 012                                 circle it on the screen        look            not on the list, look at the picture
  scroll down 5 | scroll top | type hello world | key ctrl+c | wait
  write                                    the person wants a text made up for them (the app then asks the same model to write it)
  tell                                     a question about what is on the screen (the app then gives the same model the picture and lets it answer freely)
  next WORDS                               the rest of the sentence, to be done after the screen has changed
Spreadsheets, sliders, fields, dragging and windows are in tool_data.py.
Phrasings in *_TEST are never used for training."""
import random, re
from lfm_data import list_task, list_tests, speak, other_command, type_command, key_command, scroll_command, wait_command, words_of, same_action, test_commands, payload, CLICK, WORDS, FIRST, MENUS
from tool_data import Sheet, sheet_task, panel, panel_task, other_tool

SHOW = ["where is {n}", "where is the {n}", "where's the {n} button", "where's {n}", "show me where {n} is", "show me where to find {n}", "highlight {n}", "highlight the {n} button", "circle {n}", "put a circle around {n}", "mark the {n}", "which button is {n}", "which one is {n}",
    "I can't find {n}", "where do I click for {n}", "where can I find {n}", "show me the {n} button", "draw an arrow to {n}", "help me find {n}"]
SHOW_TEST = ["can you tell me where {n} is", "draw a circle around {n}", "I'm looking for {n}, where is it", "where would I find {n}"]

_D = ["Monday", "Tuesday", "Friday", "tomorrow", "next week", "tonight", "this weekend"]
_WHO = ["my boss", "my mom", "my teacher", "the team", "my landlord", "a customer", "my friend", "the doctor", "HR", "my neighbor", "the school", "my brother", "the support team"] + FIRST
_WHY = ["I'm running late", "I can't come {d}", "the report is done", "I'm sick today", "we need to move the meeting to {d}", "thanks for the help", "the order never arrived", "I'll call {d}", "I need a day off {d}", "the price is too high", "I got the job", "the heating is broken", "I loved the dinner", "we are out of paper", "I changed my number"]
_TOPIC = ["a pasta dinner for four", "a birthday party", "a camping trip", "a week in Rome", "moving house", "a new puppy", "the first day of school", "a small garden", "a home office", "a job interview", "a road trip", "a movie night", "learning guitar", "a healthy breakfast", "a baby shower", "saving money", "better sleep", "cleaning the kitchen", "a chocolate cake", "a football match"]
_ITEMS = ["milk", "eggs", "bread", "butter", "rice", "tomatoes", "chicken", "apples", "bananas", "cheese", "coffee", "sugar", "onions", "potatoes", "fish", "pasta", "yogurt", "orange juice", "soap", "paper towels", "olive oil", "lemons", "carrots", "tea", "honey"]
WRITE = ["write an email to {w} saying {y}", "write an email to {w} that {y}", "email {w} that {y}", "draft an email to {w} about {t}", "write a message to {w} saying {y}", "make me a grocery list", "make me a grocery list of {i}", "make a grocery list with {i}", "make me a shopping list for {t}", "make a shopping list with {i}",
    "make me a list for {t}", "make a to do list for {t}", "write a to do list for {t}", "make a packing list for {t}", "write a short note about {t}", "write a note that says {y}", "write me a poem about {t}", "write a story about {t}", "write a birthday message for {w}", "write a thank you note to {w}", "write a reply saying {y}",
    "help me write an email to {w}", "come up with a title for {t}", "give me five ideas for {t}", "write a summary of {t}", "write two sentences about {t}", "draft a letter to {w} saying {y}", "write a tweet about {t}", "make a plan for {t}", "write instructions for {t}"]
WRITE_TEST = ["compose an email telling {w} {y}", "put together a grocery list with {i}", "I need a nice message for {w} about {t}", "could you make up a list of things for {t}", "hey make me a grocery list of {i}", "write something polite to {w} saying {y}"]
# what the app sends before a writing request (the second step after the answer "write")
WRITER = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out."
def write_command(rng, templates=None):
    i = rng.sample(_ITEMS, rng.randint(2, 6)); i = ", ".join(i[:-1]) + " and " + i[-1] if rng.random() < 0.7 else " ".join(i)
    return speak(rng.choice(templates or WRITE).format(w=rng.choice(_WHO), y=rng.choice(_WHY).format(d=rng.choice(_D)), t=rng.choice(_TOPIC), i=i), rng), "write"

TELL = ["what's on my screen", "what am I looking at", "read this to me", "read this out loud", "what does this say", "what does this error say", "what does this error mean", "summarize this page", "give me a summary of this", "explain this to me", "explain this chart", "what is this picture", "describe this image", "what app is this", "what is this button for", "is there an error here",
    "how many unread messages do I have", "which tab is open right now", "what's the price on this page", "what's the title of this page", "translate this for me", "what time is the meeting on the screen", "who sent this message", "what colour is the header", "did the download finish", "what does this setting do", "is the box ticked", "read the last message", "what's the second item here", "what went wrong here"]
TELL_TEST = ["tell me what you see", "can you read me this paragraph", "what is this window about", "what's this warning telling me", "sum this article up for me", "how much does it cost according to this page"]
JOIN = [" and ", " and ", " and ", " and then ", " then ", ", then ", ", and ", " after that "]
OPENING = re.compile(r"^(click|open|press|hit|tap|select|choose|pick|go to|launch|start|switch to|show|push|double|right)", re.I)
def bare(t): return re.sub(r"^(?:(?:please|can you|could you|ok|okay|now|uh|um|and|then|hey|so|just|go ahead and|I want you to|let's) )+", "", t.strip().rstrip("."), flags=re.I)
def lower1(t): return t[:1].lower() + t[1:] if t[:2] not in ("I ", "I'") and not t[:2].isupper() else t
def two_steps(a, b, rng):
    """(command, answer) + (command, answer) -> one sentence. Typing and keys can follow at once, anything else waits for the new screen."""
    qa, qb = bare(a[0]), lower1(bare(b[0])); ka, kb = a[1].split()[0], b[1].split()[0]
    if "\n" in a[1] or "\n" in b[1] or ka in ("wait", "look", "write", "show", "type") or kb in ("wait", "look", "show") or not qa or not qb: return None
    return speak(qa + rng.choice(JOIN) + qb, rng, keep_case=True), a[1] + "\n" + (b[1] if kb in ("type", "key") else "next " + qb)

def rows_of(text): return [(l[:3], l[4:].split(" ", 1)[0], l[4:].split(" ", 1)[1]) for l in text.split("\n") if l[:3].isdigit()]
def tool_list(rng, text):
    """The same list with a settings panel mixed in: (text, [(number, role, name, value)])"""
    rows = [f"{r} {n}" for _, r, n in rows_of(text)]; have = " ".join(rows).lower(); p = [x for x in panel(rng) if x[1].lower() not in have]; at = rng.randint(0, len(rows))
    lines = rows[:at] + [f"{r} {n} {v}" for r, n, v in p] + rows[at:]
    return "\n".join(f"{i:03d} {l}" for i, l in enumerate(lines, 1)), [(f"{at + i:03d}", *x) for i, x in enumerate(p, 1)]
def omni_task(rng, pool, names=(), commands=10):
    """(list as text, [(command, answer, can it be said out loud)])"""
    text, turns = list_task(rng, pool, commands=commands, names=names); sheet, knobs, mode = None, [], rng.random()
    if mode < 0.20: sheet = Sheet(rng)
    elif mode < 0.45:
        n0 = {r[0]: r[2] for r in rows_of(text)}; text, knobs = tool_list(rng, text); at = int(knobs[0][0]) if knobs else 1000
        turns = [(q, a if a[-3:] not in n0 or a.split()[0] not in ("click", "double", "right") or int(a[-3:]) < at else f"{a[:-3]}{int(a[-3:]) + len(knobs):03d}") for q, a in turns]
    rows = rows_of(text); out = []; taken = {k[0] for k in knobs}
    lows = [n.lower() for _, _, n in rows]; single = [r for r in rows if lows.count(r[2].lower()) == 1 and r[0] not in taken]; things = [(i, n) for i, k, n in single if k not in ("menu", "app")]
    for q, a in turns:
        r = rng.random(); z = rng.random()
        if sheet and z < 0.6: out.append(sheet_task(sheet, rng)); continue
        if knobs and z < 0.45: out.append(panel_task(knobs, rng)); continue
        if z > 0.93: out.append(other_tool(rng, things, text)); continue
        if z > 0.89: out.append((speak(rng.choice(TELL), rng), "tell")); continue
        if r < 0.10 and single:
            i, kind, n = rng.choice(single); n = n.split(" > ")[-1].strip(".") if kind == "menu" else n
            if sum(n.lower() == x.split(" > ")[-1].strip(".") for x in lows) == 1: out.append((speak(rng.choice(SHOW).format(n=n if rng.random() < 0.6 else n.lower()), rng), f"show {i}")); continue
        elif r < 0.17: out.append(write_command(rng)); continue
        elif r < 0.31:
            first = (q, a) if a.startswith(("click", "key")) else None; k = rng.random(); m = rng.choice(["{n}", "click {n}", "open {n}", "go to {n}", "press {n}"]).format(n=rng.choice(rows)[2].split(" > ")[-1].strip(".").lower())
            second = type_command(rng, names) if k < 0.35 else key_command(rng) if k < 0.5 else write_command(rng) if k < 0.58 else scroll_command(rng) if k < 0.7 else (m if OPENING.match(m) else "click " + m, "click 000")
            t = first and two_steps(first, second, rng)
            if t: out.append(t); continue
        elif r < 0.38 and a.startswith("click"):                              # the first step is clear, the next one is not said yet: start already
            out.append((speak(bare(q) + rng.choice([" and", " and then", " then", " and uh"]), rng, keep_case=True).rstrip("."), a)); continue
        elif r < 0.46 and a.startswith("click"):                              # cut off before the name is said
            n = next((x for i, _, x in rows if i == a[-3:]), ""); p = bare(q).lower().find(n.lower()) if n else -1
            if p > 3: out.append((speak(bare(q)[:p].strip(), rng, keep_case=True).rstrip("."), "wait")); continue
        out.append((q, a))
    return (sheet.line() + "\n" if sheet else "") + text, out

def omni_tests(held, pools, seed=78):
    """New kinds, with held-out phrasings: (kind, list, command, answer)."""
    rng = random.Random(seed); out = []; keys = sorted(pools)
    def a_list():
        while True:
            text, _ = list_task(rng, pools[rng.choice(keys)]); rows = rows_of(text); low = [n.lower().split(" > ")[-1] for _, _, n in rows]
            if len(rows) > 8: return text, [r for r in rows if r[1] != "menu" and low.count(r[2].lower()) == 1]
    for k in range(25):
        text, rows = a_list(); i, _, n = rng.choice(rows); out.append(("show", text, rng.choice(SHOW_TEST).format(n=n), f"show {i}"))
        text, rows = a_list(); q, a = write_command(rng, WRITE_TEST); out.append(("write", text, q, a))
        text, rows = a_list(); i, kind, n = rng.choice(rows); w = " ".join(rng.sample(WORDS, 3)); j, _, m = rng.choice(rows)
        q, a = [(f"could you open {n} and type {w}", f"click {i}\ntype {w}"), (f"open {n}, then hit enter", f"click {i}\nkey enter"), (f"bring up {n} and then click {m}", f"click {i}\nnext click {m}"), (f"get {n} and after that scroll down", f"click {i}\nnext scroll down")][k % 4]
        out.append(("two steps", text, q, a))
        text, rows = a_list(); i, kind, n = rng.choice(rows); out.append(("cut off", text, *[("could you bring up the", "wait"), (f"bring up {n} and after", f"click {i}"), ("I would like to open", "wait"), ("then take me over to the", "wait")][k % 4]))
        text, rows = a_list(); new, knobs = tool_list(rng, text); out.append(("set a value", new, *panel_task(knobs, rng, True))) if knobs else None
        text, rows = a_list(); out.append(("drag, window, repeat", text, *other_tool(rng, [(i, n) for i, _, n in rows], text, True)))
        text, rows = a_list(); s = Sheet(rng); out.append(("spreadsheet", s.line() + "\n" + text, *sheet_task(s, rng, True)))
        if k < 12: text, rows = a_list(); out.append(("question", text, TELL_TEST[k % 6], "tell"))
    return out

def norm(t):
    """The words without capitals and dots. Other languages do not all put spaces between words, so there only the letters count."""
    return re.sub(r"[^a-z0-9 ]", "", t.lower()).split() if t.isascii() else [re.sub(r"[\W_]", "", t.lower())]
def right(got, want):
    """Same action; the words after "next" may differ in capitals and dots."""
    g, w = got.strip().split("\n"), want.strip().split("\n")
    if len(g) != len(w): return False
    return all(norm(a) == norm(b) if b.startswith("next ") else a.replace(" ", "").upper() == b.replace(" ", "").upper() if b.startswith("type =") else same_action(a.rstrip(" ."), b.rstrip(" .")) for a, b in zip(g, w))

if __name__ == "__main__":
    import sys, json
    pools = json.load(open(sys.argv[1])); rng = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    for _ in range(5):
        text, turns = omni_task(rng, pools[rng.choice(sorted(pools))]); rows = {r[0]: r[2] for r in rows_of(text)}
        for q, a in turns: print(f"{q!r:75} -> {a!r}  {rows.get(a.split(chr(10))[0][-3:], '')}")
    for t in omni_tests([], pools)[:16]: print(t[0], "|", t[2], "->", repr(t[3]))
