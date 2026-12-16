"""Spreadsheets (Excel, Google Sheets, LibreOffice Calc, Numbers) and controlling software: sliders, fields, dropdowns, checkboxes, dragging, windows, repeated keys.

A spreadsheet adds one line above the numbered list, so the model knows the table:
  sheet Budget | selected F2 | data A1:D12 | A Item, B Price, C Quantity, D Category
New answers, one action per line:
  cell B5 | cell A1:C10 | cell B:B | cell 3:3     go to a cell, or select a range, a column, a row
  type =SUM(B2:B12)  then  key enter               a formula or a value, finished with enter
  key filldown | key bold | key deleterow | ...    names the app turns into the right shortcut of that program and system
  key down 5                                       press it five times
  set 012 50 | set 012 on | set 012 Georgia        give a slider, checkbox, dropdown or field a value
  drag 003 010                                     drag row 3 onto row 10
  window left|right|full|minimize|close|next       the window itself
Phrasings in the *_TEST lists are never used for training."""
import random, re
from lfm_data import speak, FIRST, WORDS

ONES = "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty".split()
def say_num(n, rng): return ONES[n] if n <= 20 and rng.random() < 0.4 else str(n)
def say_cell(c, rng):
    """B5 the way people type it or a speech model writes it"""
    m = re.match(r"([A-Z]+)(\d+)$", c); L, n = m[1], int(m[2]); r = rng.random()
    return c if r < 0.6 else c.lower() if r < 0.75 else f"{L} {n}" if r < 0.88 else f"{L} {say_num(n, rng)}" if r < 0.95 else f"column {L} row {n}"
def say_range(a, b, rng): return f"{a}:{b}" if rng.random() < 0.15 else say_cell(a, rng) + rng.choice([" to ", " to ", " through ", " until "]) + say_cell(b, rng)

# ---------- a table ----------
TEXT_COLS = {"Category": ["food", "rent", "travel", "office", "fun"], "Status": ["done", "open", "paid", "late"], "City": ["Cairo", "Paris", "London", "Dubai", "Rome"], "Team": ["red", "blue", "green"], "Region": ["north", "south", "east", "west"], "Month": ["January", "March", "June", "October"]}
NAME_COLS = ["Item", "Name", "Product", "Customer", "Task", "Employee", "Student", "Date"]
NUM_COLS = ["Price", "Quantity", "Cost", "Amount", "Sales", "Hours", "Score", "Salary", "Units", "Revenue", "Expenses", "Discount", "Stock", "Rate", "Budget", "Weight"]
TITLES = ["Budget", "Sheet1", "Sales 2026", "Expenses", "Inventory", "Grades", "Invoices", "Timesheet", "Orders", "Payroll"]
class Sheet:
    def __init__(self, rng):
        k = rng.randint(2, 5); t = rng.sample(sorted(TEXT_COLS), min(rng.randint(0, 2), k - 1)); heads = [rng.choice(NAME_COLS)] + rng.sample(NUM_COLS, k) + t; self.heads = {chr(65 + i): h for i, h in enumerate(heads)}
        self.num = [c for c, h in self.heads.items() if h in NUM_COLS]; self.txt = [c for c, h in self.heads.items() if h in TEXT_COLS]; self.last = rng.randint(4, 120); self.end = list(self.heads)[-1]
        self.free = chr(ord(self.end) + rng.randint(1, 2)); self.row = rng.choice([2, 2, rng.randint(2, self.last)]); self.selected = f"{self.free}{self.row}"; self.title = rng.choice(TITLES)      # an empty cell, so a formula there never counts itself
    def line(self): return f"sheet {self.title} | selected {self.selected} | data A1:{self.end}{self.last} | " + ", ".join(f"{c} {h}" for c, h in self.heads.items())

def empty_cell(s, rng): return rng.choice([f"{rng.choice(s.num)}{s.last + 1}", f"{s.free}{rng.randint(1, s.last)}", f"{chr(ord(s.free) + 1)}{rng.randint(1, 30)}"])
FUNC = {"SUM": ["add up {x}", "sum {x}", "total {x}", "get the total of {x}", "the sum of {x}", "what's the total of {x}", "calculate the sum of {x}"], "AVERAGE": ["average {x}", "get the average of {x}", "the average of {x}", "calculate the mean of {x}", "what's the average of {x}"],
    "MAX": ["find the highest {x}", "the maximum of {x}", "get the biggest number in {x}", "the largest value in {x}"], "MIN": ["find the lowest {x}", "the minimum of {x}", "get the smallest number in {x}", "the lowest value in {x}"], "COUNT": ["count the numbers in {x}", "how many numbers are in {x}"]}
FUNC_TEST = {"SUM": ["I need {x} added together", "tally {x}"], "AVERAGE": ["work out the average for {x}"], "MAX": ["what is the top value of {x}"], "MIN": ["what is the bottom value of {x}"]}
IN = [" in {c}", " in {c}", " in cell {c}", " and put it in {c}", " into {c}"]
def spot(s, rng):
    """(words, first lines of the answer): a named cell, under the column, or where the cursor already is"""
    if rng.random() < 0.45: return "", ""
    c = empty_cell(s, rng); return rng.choice(IN).format(c=say_cell(c, rng)), f"cell {c}\n"
def formula(f): return f"type ={f}\nkey enter"
def number(rng): return rng.choice([5, 10, 12, 14, 15, 20, 25, 30, 50])
def formula_task(s, rng, test=False):
    r = rng.random(); w, at = spot(s, rng); c = rng.choice(s.num); h = s.heads[c].lower()
    if r < 0.45 or test:
        f = rng.choices(["SUM", "AVERAGE", "MAX", "MIN", "COUNT"], [8, 4, 2, 2, 0 if test else 1])[0]; t = rng.choice((FUNC_TEST if test else FUNC)[f])
        if rng.random() < 0.5: a, b = sorted(rng.sample(range(2, s.last + 1), 2)); x, ref = say_range(f"{c}{a}", f"{c}{b}", rng), f"{c}{a}:{c}{b}"
        else: x, ref = rng.choice([f"the {h} column", f"the {h} column", f"all the {h}" if t.startswith(("add", "sum", "total")) else f"the {h} column", f"column {c}"]), f"{c}2:{c}{s.last}"
        if not test and rng.random() < 0.15: w, at = rng.choice([" under the column", " at the bottom of the column", " below it"]), f"cell {c}{s.last + 1}\n"
        return t.format(x=x) + w, at + formula(f"{f}({ref})")
    if r < 0.55 and s.txt:
        k = rng.choice(s.txt); v = rng.choice(TEXT_COLS[s.heads[k]]); H = s.heads[k].lower(); rg = f"{k}2:{k}{s.last}"
        if rng.random() < 0.5: return rng.choice(["count how many rows have {v} as {H}", "how many times is the {H} {v}", "count the rows where {H} is {v}"]).format(v=v, H=H) + w, at + formula(f'COUNTIF({rg},"{v}")')
        return rng.choice(["add up the {h} where {H} is {v}", "sum the {h} for {H} {v}", "total {h} where the {H} is {v}"]).format(h=h, H=H, v=v) + w, at + formula(f'SUMIF({rg},"{v}",{c}2:{c}{s.last})')
    row = s.row if not at else rng.randint(2, s.last); d = rng.choice([x for x in s.num if x != c] or [c]); A, B = f"{c}{row}", f"{d}{row}"; a, b = say_cell(A, rng), say_cell(B, rng); n = number(rng)
    if at: w, at = rng.choice(IN).format(c=say_cell(f"{s.free}{row}", rng)), f"cell {s.free}{row}\n"
    if r < 0.66 and d != c: a, b = h, s.heads[d].lower()                                              # "multiply price by quantity": the same row as the cell it goes into
    q, f = rng.choice([(f"multiply {a} by {b}", f"{A}*{B}"), (f"{a} times {b}", f"{A}*{B}"), (f"subtract {b} from {a}", f"{A}-{B}"), (f"{a} minus {b}", f"{A}-{B}"), (f"divide {a} by {b}", f"{A}/{B}"), (f"{a} plus {b}", f"{A}+{B}")] if r < 0.82 else
        [(f"{n} percent of {a}", f"{A}*{n}%"), (f"{n}% of {a}", f"{A}*{n}%"), (f"add {n} percent to {a}", f"{A}*(1+{n}%)"), (f"take {n} percent off {a}", f"{A}*(1-{n}%)"), (f"round {a} to two decimals", f"ROUND({A},2)"), ("put today's date", "TODAY()"), (f"if {a} is more than {n} say high, otherwise low", f'IF({A}>{n},"high","low")'), (f"if {a} is under {n} write no, else yes", f'IF({A}<{n},"no","yes")')])
    return q + w, at + formula(f)

VALUES = ["milk", "rent", "coffee", "paper", "total", "notes", "done", "paid", "Cairo", "invoice 12", "new laptop", "bus ticket"]
def value(rng): return rng.choice([rng.choice(VALUES), rng.choice(FIRST), str(rng.randint(1, 2000)), f"{rng.randint(1, 99)}.{rng.choice([25, 50, 75, 99])}", " ".join(rng.sample(WORDS, 2))])
GO = ["go to {c}", "go to cell {c}", "select {c}", "click on {c}", "jump to {c}", "move to {c}", "click cell {c}", "select cell {c}"]
GO_TEST = ["take me over to cell {c}", "put the cursor in {c}"]
PUT = ["put {v} in {c}", "type {v} in {c}", "write {v} in cell {c}", "enter {v} in {c}", "set {c} to {v}", "in {c} put {v}", "in cell {c} write {v}", "change {c} to {v}", "make {c} {v}"]
PUT_TEST = ["cell {c} should say {v}", "I want {v} inside {c}"]
DO = {"bold": ["make {x} bold", "bold {x}"], "italic": ["make {x} italic"], "copy": ["copy {x}"], "cut": ["cut {x}"], "delete": ["clear {x}", "delete what's in {x}", "empty {x}"], "currency": ["format {x} as currency", "show {x} as money"], "percent": ["format {x} as a percentage", "show {x} as percent"], "center": ["center {x}"]}
DO_TEST = {"bold": ["I want {x} in bold"], "delete": ["wipe {x}"], "currency": ["turn {x} into currency"], "copy": ["grab a copy of {x}"]}
def area(s, rng):
    """(said, cells): a range, a column by letter or name, a row, the headers"""
    r = rng.random(); c = rng.choice(list(s.heads)); n = rng.randint(1, s.last)
    if r < 0.4: a, b = sorted(rng.sample(range(1, s.last + 1), 2)); d = c if rng.random() < 0.6 else rng.choice([x for x in s.heads if x >= c]); return say_range(f"{c}{a}", f"{d}{b}", rng), f"{c}{a}:{d}{b}"
    if r < 0.55: return f"column {c}", f"{c}:{c}"
    if r < 0.7: return f"the {s.heads[c].lower()} column", f"{c}:{c}"
    if r < 0.85: return f"row {say_num(n, rng)}", f"{n}:{n}"
    return rng.choice(["the header row", "the headers", "the top row", "the first row"]), "1:1"
def sheet_task(s, rng, test=False):
    r = rng.random(); c = f"{rng.choice(list(s.heads) + [s.free])}{rng.randint(1, s.last + 2)}"
    if r < 0.34: q, a = formula_task(s, rng, test)
    elif r < 0.44: q, a = rng.choice(GO_TEST if test else GO).format(c=say_cell(c, rng)), f"cell {c}"
    elif r < 0.58: v = value(rng); q, a = rng.choice(PUT_TEST if test else PUT).format(c=say_cell(c, rng), v=v), f"cell {c}\ntype {v}\nkey enter"
    elif r < 0.72 or test: D = DO_TEST if test else DO; k = rng.choice(sorted(D)); x, at = area(s, rng); q, a = rng.choice(D[k]).format(x=x), f"cell {at}\nkey {k}"
    elif r < 0.76: x, at = area(s, rng); q, a = rng.choice(["select {x}", "highlight {x}", "mark {x}"]).format(x=x), f"cell {at}"
    elif r < 0.82:
        n = rng.randint(2, s.last); m = say_num(n, rng); q, a = rng.choice([(f"delete row {m}", f"cell {n}:{n}\nkey deleterow"), (f"remove row {m}", f"cell {n}:{n}\nkey deleterow"), (f"insert a row above row {m}", f"cell {n}:{n}\nkey insertrow"), (f"add a row above {m}", f"cell {n}:{n}\nkey insertrow"), (f"delete column {s.end}", f"cell {s.end}:{s.end}\nkey deletecolumn"), (f"insert a column before {s.end}", f"cell {s.end}:{s.end}\nkey insertcolumn")])
    elif r < 0.87:
        b = rng.randint(s.row + 1, s.last + 5); C = s.free; q, a = rng.choice([(f"fill this down to row {b}", f"cell {C}{s.row}:{C}{b}\nkey filldown"), (f"copy this formula down to row {b}", f"cell {C}{s.row}:{C}{b}\nkey filldown"), (f"drag this down to {say_cell(f'{C}{b}', rng)}", f"cell {C}{s.row}:{C}{b}\nkey filldown"), ("fill down", "key filldown")])
        if s.row < s.last and rng.random() < 0.3: q, a = rng.choice(["do this for every row", "fill this down for all the rows", "same for the rest of the rows"]), f"cell {C}{s.row}:{C}{s.last}\nkey filldown"
    elif r < 0.91: x, at = area(s, rng); t = f"{s.free}1"; q, a = f"copy {x} {rng.choice(['and paste it in', 'to', 'and paste it into'])} {say_cell(t, rng)}" if " to " not in x else f"copy {x} and paste it in {say_cell(t, rng)}", f"cell {at}\nkey copy\ncell {t}\nkey paste"
    elif r < 0.96:                                                                                     # a new line of data
        vs = [rng.choice(VALUES)] + [str(rng.randint(1, 900)) if h in NUM_COLS else rng.choice(TEXT_COLS[h]) for h in list(s.heads.values())[1:]]
        q, a = rng.choice(["add a row with ", "add a new row: ", "new row, ", "add this at the bottom: "]) + ", ".join(vs), f"cell A{s.last + 1}\n" + "\nkey tab\n".join(f"type {v}" for v in vs) + "\nkey enter"
    else:                                                                                              # a small table from nothing
        k = rng.sample(["rent", "food", "gas", "internet", "gym", "phone", "water", "coffee", "books", "travel"], rng.randint(2, 4)); v = [rng.randint(5, 1500) for _ in k]; C, D = s.free, chr(ord(s.free) + 1); tot = rng.random() < 0.6
        said = [f"{x} {y}" for x, y in zip(k, v)]; q = rng.choice(["make a little table here with ", "make a table with ", "make a small budget with "]) + ", ".join(said[:-1]) + " and " + said[-1] + (rng.choice([" and a total", ", and add a total at the bottom"]) if tot else "")
        a = "\n".join(f"cell {C}{s.row + i}\ntype {x}\nkey tab\ntype {y}\nkey enter" for i, (x, y) in enumerate(zip(k, v))) + (f"\ncell {C}{s.row + len(k)}\ntype total\nkey tab\ntype =SUM({D}{s.row}:{D}{s.row + len(k) - 1})\nkey enter" if tot else "")
    return speak(q, rng, keep_case=True), a

# ---------- software ----------
SLIDERS = ["Volume", "Brightness", "Opacity", "Contrast", "Saturation", "Zoom", "Playback speed", "Bass", "Treble", "Brush size", "Exposure", "Sharpness", "Blur", "Balance", "Temperature", "Font size", "Line spacing", "Corner radius", "Width", "Height"]
CHECKS = ["Dark mode", "Snap to grid", "Bluetooth", "Wi-Fi", "Do not disturb", "Auto save", "Spell check", "Show ruler", "Night light", "Loop", "Mute", "Grid lines", "Track changes", "Airplane mode", "Subtitles", "Notifications", "Wrap text", "Lock layer"]
DROPS = {"Font": ["Arial", "Georgia", "Verdana", "Courier", "Helvetica"], "Language": ["English", "Arabic", "French", "German", "Spanish"], "Quality": ["low", "medium", "high"], "File type": ["PDF", "PNG", "JPEG", "CSV"], "Paper size": ["A4", "A3", "Letter"], "Blend mode": ["Normal", "Multiply", "Screen", "Overlay"], "Resolution": ["720p", "1080p", "1440p"], "Alignment": ["left", "center", "right"], "Sort by": ["name", "date", "size"]}
FIELDS = {"First name": lambda r: r.choice(FIRST), "Subject": lambda r: " ".join(r.sample(WORDS, 2)), "City": lambda r: r.choice(TEXT_COLS["City"]), "File name": lambda r: " ".join(r.sample(WORDS, 2)), "Title": lambda r: " ".join(r.sample(WORDS, 3)), "Company": lambda r: r.choice(["Blue Star", "North Lab", "Green Shop"]), "Comment": lambda r: " ".join(r.sample(WORDS, 4)), "To": lambda r: r.choice(FIRST)}
SET = ["set the {n} to {v}", "set {n} to {v}", "change the {n} to {v}", "make the {n} {v}", "{n} to {v}", "put the {n} at {v}", "{n} {v}"]
FIELD = ["put {v} in the {n} field", "type {v} in the {n} field", "fill in the {n} with {v}", "set the {n} to {v}", "the {n} is {v}", "enter {v} as the {n}", "in the {n} box write {v}"]
ON, OFF = ["turn on {n}", "enable {n}", "switch on {n}", "check {n}", "turn {n} on"], ["turn off {n}", "disable {n}", "switch off {n}", "uncheck {n}", "turn {n} off"]
SET_TEST, FIELD_TEST, ON_TEST, OFF_TEST = ["I'd like the {n} at {v}", "bring the {n} to {v}"], ["for {n} use {v}", "the {n} should be {v}"], ["activate {n}", "I want {n} on"], ["deactivate {n}", "I want {n} off"]
DRAG, DRAG_TEST = ["drag {a} to {b}", "drag {a} onto {b}", "move {a} into {b}", "drag {a} over to {b}", "drop {a} on {b}"], ["pull {a} across to {b}", "take {a} and drop it in {b}"]
WINDOW = {"left": ["put this window on the left", "snap this to the left half", "move the window to the left side"], "right": ["put this window on the right", "snap this to the right half", "move the window to the right side"], "full": ["maximize the window", "make the window fill the screen", "make this window as big as possible"], "next": ["switch to the other window", "go to my other window", "switch windows"], "minimize": ["hide this window", "minimize this window"], "close": ["shut this window", "close the whole window"]}
WINDOW_TEST = [("dock this window to the left", "window left"), ("dock this window to the right", "window right"), ("blow the window up to full size", "window full"), ("flip to the other window", "window next")]
REPEAT = {"down": ["press down {n} times", "go down {n} cells", "down arrow {n} times"], "up": ["press up {n} times", "go up {n} cells", "up arrow {n} times"], "right": ["press right {n} times", "go right {n} cells", "right arrow {n} times"], "left": ["press left {n} times", "go left {n} cells"], "tab": ["press tab {n} times", "tab {n} times", "hit tab {n} times"], "backspace": ["press backspace {n} times", "hit backspace {n} times"], "undo": ["undo {n} times", "undo the last {n} things"], "enter": ["press enter {n} times"]}
REPEAT_TEST = [("give the down arrow {n} presses", "down"), ("I need tab pressed {n} times", "tab"), ("take back the last {n} changes", "undo"), ("{n} backspaces please", "backspace")]
def panel(rng):
    """Rows of a settings panel or a toolbar: [(role, name, value)]"""
    out = [("slider", n, str(rng.randint(0, 100))) for n in rng.sample(SLIDERS, rng.randint(1, 6))] + [("checkbox", n, rng.choice(["on", "off"])) for n in rng.sample(CHECKS, rng.randint(1, 5))]
    out += [("dropdown", n, rng.choice(DROPS[n])) for n in rng.sample(sorted(DROPS), rng.randint(0, 4))] + [("field", n, "empty") for n in rng.sample(sorted(FIELDS), rng.randint(0, 5))]; rng.shuffle(out); return out
def panel_task(rows, rng, test=False):
    """rows: [(number, role, name, value)] -> (command, answer)"""
    def one(row, t=None):
        i, role, n, _ = row; n = n.lower()
        if role == "checkbox": on = rng.random() < 0.5; return rng.choice((ON_TEST if on else OFF_TEST) if test else ON if on else OFF).format(n=n), f"set {i} {'on' if on else 'off'}"
        v = str(rng.randint(0, 20) * 5) if role == "slider" else rng.choice(DROPS[row[2]]) if role == "dropdown" else FIELDS[row[2]](rng); f = role == "field"
        s = v + rng.choice(["", "", " percent"]) if role == "slider" and n not in ("font size", "width", "height", "line spacing", "corner radius", "brush size", "temperature") else v
        return rng.choice(t or ((FIELD_TEST if f else SET_TEST) if test else FIELD if f else SET)).format(n=n, v=s), f"set {i} {v}"
    if not test and len(rows) > 2 and rng.random() < 0.2: (q, a), (p, b) = (one(r, ["set the {n} to {v}", "the {n} is {v}"] if r[1] != "checkbox" else None) for r in rng.sample(rows, 2)); return speak(q + rng.choice([" and ", ", ", " and then "]) + p, rng, keep_case=True), a + "\n" + b
    q, a = one(rng.choice(rows)); return speak(q, rng, keep_case=True), a
def other_tool(rng, named, text, test=False):
    """Dragging, windows, repeated keys. named: [(number, name)] of things on the list"""
    r = rng.random()
    if r < 0.4 and len(named) > 1: (i, a), (j, b) = rng.sample(named, 2); return speak(rng.choice(DRAG_TEST if test else DRAG).format(a=a, b=b), rng, keep_case=True), f"drag {i} {j}"
    if r < 0.65:
        if test: return rng.choice(WINDOW_TEST)
        k = rng.choice([k for k in sorted(WINDOW) if f"Window > {k.title()}" not in text]); return speak(rng.choice(WINDOW[k]), rng), f"window {k}"
    n = rng.randint(2, 12)
    if test: t, k = rng.choice(REPEAT_TEST); return t.format(n=say_num(n, rng)), f"key {k} {n}"
    k = rng.choice(sorted(REPEAT)); return speak(rng.choice(REPEAT[k]).format(n=say_num(n, rng)), rng), f"key {k} {n}"

if __name__ == "__main__":
    rng = random.Random(4)
    for _ in range(4):
        s = Sheet(rng); print("\n" + s.line())
        for _ in range(12): q, a = sheet_task(s, rng); print(f"  {q!r:80} -> {a!r}")
    s = Sheet(rng); print("\nTEST " + s.line()); [print("  ", *map(repr, sheet_task(s, rng, True))) for _ in range(10)]
    p = [(f"{i:03d}", *r) for i, r in enumerate(panel(rng), 1)]; print(p); [print("  ", *map(repr, panel_task(p, rng, k > 11))) for k in range(16)]; [print("  ", *map(repr, other_tool(rng, [("001", "Report"), ("002", "Archive")], "", k > 7))) for k in range(13)]
