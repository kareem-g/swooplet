"""Commands for the LFM2.5 version of Swooplet: what a person says -> the action line the model writes.

Answer format, one action per line, x and y from 000 to 999 across the screen:
  click 412 087 | double 412 087 | right 412 087
  scroll down 5 | scroll up 5 | scroll left 5 | scroll right 5 | scroll top | scroll bottom
  type hello world | key enter | key ctrl+c | key copy | wait
"wait" means the sentence is not finished or is not a command, so the app does nothing yet.

TEST_* phrasings are never used for training.
"""
import ast, random, re

# ---------- speech style ----------
def speak(s, rng, keep_case=False):
    """Make a command look like typed text or like what a speech model writes."""
    r = rng.random()
    if rng.random() < 0.22:
        s = rng.choice(["please ", "can you ", "could you ", "ok ", "okay ", "now ", "uh ", "um ", "and ", "then ", "hey ", "so ", "just ", "go ahead and ", "I want you to ", "let's "]) + s
    if not keep_case and rng.random() < 0.08:
        s += rng.choice([" please", " for me", " now", " thanks"])
    if r < 0.45:
        s = s[0].upper() + s[1:]
        if not keep_case: s += "." if rng.random() < 0.8 else ""
    elif r < 0.6 and not keep_case:
        s = s.lower()
    return s

# ---------- clicks ----------
CLICK = ["click {n}", "click the {n}", "click on {n}", "click on the {n}", "click the {n} button", "press the {n} button", "press {n}", "hit {n}", "hit the {n} button",
    "tap {n}", "tap on the {n}", "open {n}", "open the {n}", "select {n}", "select the {n}", "choose {n}", "pick {n}", "go to {n}", "go to the {n}", "{n}", "the {n} button",
    "find the {n}", "point at the {n}", "use the {n}", "push {n}", "I need the {n}", "click, uh, the {n}", "click the the {n}"]
DOUBLE = ["double click {n}", "double click on the {n}", "double-click the {n}", "double tap {n}"]
RIGHT = ["right click {n}", "right click on the {n}", "right-click the {n}", "open the context menu for {n}", "secondary click on {n}"]
TEST_CLICK = ["could you click {n} for me", "let me see {n}", "bring up the {n}"]

def clean_name(text):
    t = re.sub(r"\s+", " ", str(text or "")).strip()
    return t if 2 <= len(t) <= 40 and re.search(r"[A-Za-z]{2}", t) and t.isascii() else None

def descriptions(row):
    try:
        d = ast.literal_eval(row["all_instructions"]) if isinstance(row.get("all_instructions"), str) else (row.get("all_instructions") or {})
        return [v for v in d.values() if isinstance(v, str) and 8 < len(v) < 400] if isinstance(d, dict) else []
    except Exception:
        return []

def spoken_name(row, others):
    """A short name that really belongs to this element and to no other one on the screen."""
    n = clean_name(row.get("text"))
    if not n or others.get(n.lower(), 0) > 1: return None
    return n if any(n.lower() in d.lower() for d in descriptions(row) + [row.get("instruction", "")]) else None

# GroundCUA has sentences like "Scroll down through the pages" or "Press Ctrl+N" whose answer is a click. They taught the model to click
# when it should scroll, type or press a key, so they are not used for training.
OTHER_ACTION = re.compile(r"^(?:please |now |then |just |you can |you should |to [^,]{3,60}, )?(?:scroll|type|write|input|key in|dictate|swipe|page (?:up|down)|fill (?:in|out)|enter (?!the (?:full|edit|presentation)|full)|search for|look up|reply|answer|copy|paste|cut|undo|redo|go back|go forward|refresh|reload|drag"
    r"|(?:press|hit|push|use|tap) (?:the )?(?:(?:keyboard )?shortcut|ctrl|control|cmd|command|alt|option|shift|esc|escape|enter|return|tab|space|backspace|delete|f\d|arrow|up|down|left|right|page|home|end)\b)", re.I)
def means_click(q): return not OTHER_ACTION.match(q.strip())

def click_command(row, others, rng):
    n = spoken_name(row, others)
    if n and rng.random() < 0.6:
        r = rng.random()
        verb, t = ("double", DOUBLE) if r < 0.05 else ("right", RIGHT) if r < 0.10 else ("click", CLICK)
        return verb, speak(rng.choice(t).format(n=n if rng.random() < 0.6 else n.lower()), rng)
    d = [x for x in descriptions(row) if means_click(x)]; q = rng.choice(d) if d and rng.random() < 0.5 else row["instruction"]
    if means_click(q): return "click", q
    if d: return "click", rng.choice(d)
    return ("click", speak(rng.choice(CLICK).format(n=n), rng)) if n else None

SAY_CLICK = ["click ", "click ", "click ", "click on ", "click on ", "press ", "select ", "tap ", "tap on ", "open ", "go to ", "hit ", "choose ", "push ", "now click ", "move to and click ", ""]
def real_click(c, rng):
    """One recorded click of a person (agentnet_prep.py): [verb, x, y, description, short name, kind of thing, own] -> (verb, command)"""
    verb, _, _, what, short, kind, _ = c; n = clean_name(short)
    if rng.random() < 0.6: what = what.replace('"', "")                  # speech has no quotation marks
    if n and rng.random() < 0.5:
        t = rng.choice({"click": CLICK, "double": DOUBLE, "right": RIGHT}[verb]) if not kind or rng.random() < 0.6 else {"click": "click", "double": "double click", "right": "right click"}[verb] + rng.choice([" the {n} ", " {n} ", " on the {n} "]) + kind
        return verb, speak(t.format(n=n if rng.random() < 0.6 else n.lower()), rng)
    lead = rng.choice(SAY_CLICK) if verb == "click" else rng.choice(["double click ", "double-click ", "double click on "] if verb == "double" else ["right click ", "right-click ", "right click on "])
    return verb, speak(lead + what, rng)

# ---------- scrolling ----------
# ways to ask for scrolling without saying "scroll up" or "scroll down"
SOFT_SCROLL = {"scroll down 5": ["show me more", "show more of this page", "what's below", "show me what's below", "show me what comes next", "go lower", "a little lower down the page", "further down", "keep going down", "next part of the page", "see the rest of the page", "bring up the lower part", "continue down the page", "I need to see what's under this", "move on down", "there's more below, show me", "next screen", "let me see the rest", "what's under that", "down we go", "look further down"],
    "scroll up 5": ["go back up", "show me what's above", "what's above this", "go higher", "a little higher up the page", "further up", "keep going up", "previous part of the page", "I passed it, go back up", "bring back the upper part", "back up the page", "I need to see what was before this", "move back up", "there was something above, show me", "previous screen", "let me see the part before", "what was over that", "look further up", "up the page again please"],
    "scroll down 2": ["just a bit lower", "a touch lower", "slightly down", "down a little", "nudge it down", "a little further down"],
    "scroll up 2": ["just a bit higher", "a touch higher", "slightly up", "up a little", "nudge it up", "a little further up"],
    "scroll bottom": ["take me to the end", "show me the end of the page", "go to the end", "all the way to the end", "jump to the last part of the page", "where does this page end", "go to the footer", "straight to the bottom", "very bottom please"],
    "scroll top": ["take me to the start", "show me the start of the page", "go to the beginning", "all the way to the beginning", "jump to the first part of the page", "back to the start of the page", "go to the header", "straight to the top", "very top please"]}
# written after the first trial and never used for training
NEW_SCROLL_TEST = [("is there anything underneath here", "scroll down 5"), ("I can't see the bottom half, move it", "scroll down 5"), ("carry on reading", "scroll down 5"), ("advance the page a little", "scroll down 2"), ("drop down the page", "scroll down 5"),
    ("slide the page downwards", "scroll down 5"), ("slide the page upwards", "scroll up 5"), ("rewind the page a little", "scroll up 2"), ("you went too far, up again", "scroll up 5"), ("what did it say before this section", "scroll up 5"),
    ("climb back up the page", "scroll up 5"), ("finish line of this page", "scroll bottom"), ("get to the last line", "scroll bottom"), ("return to the first line", "scroll top"), ("reset to the top of the document", "scroll top")]
def scroll_command(rng):
    if rng.random() < 0.4:
        a = rng.choices(list(SOFT_SCROLL), [8, 8, 3, 3, 3, 3])[0]; return speak(rng.choice(SOFT_SCROLL[a]), rng), a
    d = rng.choices(["down", "up", "left", "right"], [10, 9, 1, 1])[0]
    amount, word = rng.choices([(5, ""), (2, " a bit"), (2, " a little"), (2, " slightly"), (2, " just a little bit"), (15, " a lot"), (15, " way"), (10, " more"), (10, " one page")], [10, 3, 3, 1, 1, 2, 1, 2, 2])[0]
    if rng.random() < 0.16 and d in ("down", "up"):
        end = "bottom" if d == "down" else "top"
        t = rng.choice(["scroll to the {e}", "scroll all the way {d}", "go to the {e} of the page", "jump to the {e}", "take me to the {e}", "scroll {d} to the very {e}", "back to the {e}" if end == "top" else "right to the {e}"])
        return speak(t.format(e=end, d=d), rng), f"scroll {end}"
    if rng.random() < 0.1:
        n = rng.randint(1, 30)
        return speak(rng.choice([f"scroll {d} {n} times", f"scroll {d} by {n}", f"scroll {d} {n} steps"]), rng), f"scroll {d} {n}"
    if word == " way": s = f"scroll way {d}"
    else: s = rng.choice(["scroll {d}{w}", "scroll {d}{w}", "scroll {d}{w}", "scroll the page {d}{w}", "go {d}{w}", "move {d}{w}", "page {d}{w}", "scroll this {d}{w}", "keep scrolling {d}{w}", "roll {d}{w}"]).format(d=d, w=word)
    return speak(s, rng), f"scroll {d} {amount}"

# ---------- typing ----------
WORDS = """hello world meeting notes tomorrow morning project update budget report invoice address phone number coffee music video playlist recipe chicken soup weather today football
score flight hotel ticket birthday party list shopping milk bread eggs homework math science history teacher class doctor appointment email reply thanks friend family dinner lunch
summer winter holiday beach mountain picture photo camera laptop keyboard screen battery charger cable game level player winner movie series episode season song album artist concert
market price sale discount order delivery package street city country language english arabic turkish french spanish letter word sentence page book chapter title draft final version
blue red green yellow black white big small fast slow new old good great best first last next please check send call open close start stop build test fix release plan idea question""".split()
FIRST = "Alex Sam Maria Omar Lena Yuki David Fatima Noah Aisha Tom Nina Carlos Emma Ali Sofia".split()
def payload(rng, names=()):
    r = rng.random()
    if names and r < 0.25: return rng.choice(names)
    if r < 0.55: return " ".join(rng.choices(WORDS, k=rng.randint(1, 6)))
    if r < 0.68: return rng.choice(["I'll be there at {h}", "see you at {h}", "can we meet on {d}", "thanks for your help {n}", "running {m} minutes late", "happy birthday {n}", "the total is {m} dollars", "call me back after {h}", "{n} said the {w} is ready", "don't forget the {w}", "how do I fix my {w}?", "what's the best {w} in town?"]).format(
        h=f"{rng.randint(1, 12)}" + rng.choice([" pm", " am", ":30", " o'clock"]), d=rng.choice("Monday Tuesday Wednesday Thursday Friday Saturday Sunday".split()), n=rng.choice(FIRST), m=rng.randint(2, 900), w=rng.choice(WORDS))
    if r < 0.76: return f"{rng.choice(FIRST).lower()}{rng.choice(['', '.', '_'])}{rng.choice(WORDS)}{rng.choice(['', str(rng.randint(1, 99))])}@example.{rng.choice(['com', 'org', 'net'])}"
    if r < 0.84: return rng.choice(["https://", "www.", ""]) + f"{rng.choice(WORDS)}{rng.choice(['', '-' + rng.choice(WORDS)])}.{rng.choice(['com', 'org', 'io', 'net', 'dev'])}" + rng.choice(["", "/" + rng.choice(WORDS)])
    if r < 0.93: return rng.choice([str(rng.randint(0, 99999)), f"{rng.randint(1, 999)}.{rng.randint(0, 99):02d}", f"{rng.randint(1, 28)}/{rng.randint(1, 12)}/20{rng.randint(20, 30)}", f"{rng.randint(1, 99)}%", f"{rng.randint(8, 20)}:{rng.choice(['00', '15', '30', '45'])}"])
    return rng.choice(["=SUM(A1:A{a})", "cd ~/{w}", "git commit -m \"{w} {v}\"", "print(\"{w}\")", "{w}_{v} = {a}", "ls -la", "pip install {w}", "SELECT * FROM {w}", "#{w}", "{w}.txt", "{w} {v}.pdf"]).format(a=rng.randint(2, 99), w=rng.choice(WORDS), v=rng.choice(WORDS))
TYPE = ["type {p}", "type {p}", "type {p}", "type in {p}", "write {p}", "write down {p}", "enter {p}", "input {p}", "put in {p}", "type the text {p}", "type the word {p}", "insert {p}", "in the text box type {p}", "now write {p}"]
TYPE_Q = ['type "{p}"', 'write "{p}"', 'enter "{p}" in the field', 'type "{p}" here', 'type "{p}" into the search box', 'put "{p}" in there']
AND_ENTER = [" and press enter", " and hit enter", " then press return", " and hit return", ", then enter", " and press the enter key"]
# more ways to ask: with a lead-in, with the text after a colon or a dash, with the field named after the text
LEAD = ["", "", "", "so ", "okay now ", "and ", "then ", "next ", "now ", "go ahead and ", "please ", "I want you to ", "can you ", "you can now ", "the cursor is in the box, ", "the box is ready, ", "I clicked the field already, ", "in this field, ", "right here, ", "on this line, ", "for the name, "]
TYPE_MORE = ["type {p}", "write {p}", "enter {p}", "input {p}", "type: {p}", "write: {p}", "enter this: {p}", "write this: {p}", "type the following: {p}", "write the following, {p}", "type exactly {p}", "type out the text {p}", "key in {p}", "punch in {p}", "add the text {p}", "add {p} here", "type {p} here", "write {p} in the box", "type {p} in the field",
    "put {p} in the search bar", "type {p} into this box", "write {p} on this line", "enter {p} in the form", "insert the text {p}", "dictate: {p}", "take this down: {p}", "spell out {p}", "my text is {p}", "the text is: {p}", "search for {p}", "look up {p}", "say {p} in the message", "reply with {p}", "answer with {p}", "make it say {p}", "the answer is {p}, type it", "type {p} for me", "type {p} please"]
NEW_TYPE_TEST = ["this goes in the box: {p}", "please get {p} typed in", "have it read {p}", "jot down {p}", "send these letters: {p}", "let's put the words {p}", "with the keyboard, write {p}", "I need {p} written here"]   # never used for training
TEST_TYPE = ['could you type out {p}', 'write the words {p}', 'fill in {p}', 'type this: {p}', 'The field is already focused. Type: {p}', 'Type {p} into the focused field']

def type_command(rng, names=(), templates=None):
    p = payload(rng, names).strip()
    quoted = templates is None and rng.random() < 0.3
    t = rng.choice(templates or (TYPE_Q if quoted else TYPE))
    if templates is None and not quoted and rng.random() < 0.6: t = rng.choice(LEAD) + rng.choice(TYPE_MORE)
    enter = templates is None and rng.random() < 0.2
    s = speak(t.format(p=p) + (rng.choice(AND_ENTER) if enter else ""), rng, keep_case=True)
    if not quoted and not enter and rng.random() < 0.3 and p[-1].isalnum(): s += "."   # speech models add a full stop
    return s, f"type {p}" + ("\nkey enter" if enter else "")

# ---------- keys ----------
KEYS = {"enter": ["enter", "return", "the enter key", "the return key"], "escape": ["escape", "esc", "the escape key"], "tab": ["tab", "the tab key"], "space": ["space", "the space bar", "spacebar"],
    "backspace": ["backspace", "the backspace key"], "delete": ["delete", "the delete key"], "up": ["the up arrow", "up arrow", "arrow up"], "down": ["the down arrow", "down arrow", "arrow down"],
    "left": ["the left arrow", "left arrow", "arrow left"], "right": ["the right arrow", "right arrow", "arrow right"], "pageup": ["page up", "the page up key"], "pagedown": ["page down", "the page down key"],
    "home": ["home", "the home key"], "end": ["the end key", "end"], **{f"f{i}": [f"F{i}", f"f{i}", f"the F{i} key"] for i in range(1, 13)}}
MODS = {"ctrl": ["ctrl", "control", "Ctrl", "Control"], "cmd": ["cmd", "command", "Cmd", "Command"], "alt": ["alt", "Alt"], "option": ["option", "Option"], "shift": ["shift", "Shift"], "win": ["windows key", "win", "the windows key"]}
MEANING = {"copy": ["copy that", "copy this", "copy it", "copy the selection"], "paste": ["paste it", "paste that here", "paste"], "cut": ["cut that", "cut this"], "undo": ["undo that", "undo the last thing"],
    "redo": ["redo that", "redo it"], "save": ["save this", "save the file", "save it"], "selectall": ["select everything", "select all of it"], "find": ["find on this page", "search in this page"],
    "newtab": ["open a new tab", "new tab"], "closetab": ["close this tab", "close the tab"], "back": ["go back", "go back one page", "previous page"], "forward": ["go forward", "go forward one page"], "reload": ["refresh the page", "reload this page", "refresh"]}
PRESS = ["press {k}", "press {k}", "hit {k}", "push {k}", "press {k} now", "hit {k} key" , "tap {k}"]
PRESS_MORE = ["press {k} for me", "press the key {k}", "press {k} on the keyboard", "use {k}", "do {k}", "do a {k}", "send {k}", "shortcut {k}", "use the shortcut {k}", "just press {k}", "now {k}", "and then {k}", "{k} please", "can you do {k}", "go ahead and press {k}", "press {k} once", "then hit {k}", "key {k}", "okay, {k}", "try {k}"]
NEW_PRESS_TEST = ["trigger {k}", "I want {k} pressed", "fire off {k}", "would you push {k} for me", "keyboard: {k}"]   # never used for training
TEST_PRESS = ["use the keyboard to press {k}", "give {k} a press", "I need you to hit {k}"]

def key_command(rng, templates=None):
    r = rng.random()
    if templates is None and r < 0.25:
        k = rng.choice(list(MEANING)); return speak(rng.choice(MEANING[k]), rng), f"key {k}"
    if r < 0.6:
        k = rng.choices(list(KEYS), [8, 6, 4, 3, 4, 3] + [2] * 8 + [0.4] * 12)[0]; said, out = rng.choice(KEYS[k]), k
    else:
        mods = rng.choice([["ctrl"], ["cmd"], ["ctrl"], ["cmd"], ["alt"], ["shift"], ["ctrl", "shift"], ["cmd", "shift"], ["cmd", "option"], ["ctrl", "alt"], ["win"]])
        k = rng.choice(list("abcdefghijklmnopqrstuvwxyz") + list("0123456789") + ["tab", "enter", "left", "right", "f4", "delete"])
        sep = rng.choice(["+", "+", " ", " ", " plus "]); said = sep.join([rng.choice(MODS[m]) for m in mods] + [k.upper() if len(k) == 1 and rng.random() < 0.5 else k]); out = "+".join(mods + [k])
    t = rng.choice(templates or (PRESS_MORE if rng.random() < 0.5 else PRESS))
    if " key" in said or said.endswith("bar"): t = t.replace("{k} key", "{k}")
    return speak(t.format(k=said), rng), f"key {out}"

# ---------- not a finished command ----------
CHAT = ["I think that looks good", "what do you think", "thanks", "okay", "hmm", "let me see", "that's nice", "wait a second", "no no no", "so as I was saying", "where was I", "one moment", "hello", "never mind", "yeah",
    "is this thing working", "I'm not sure", "that was fast", "hold on", "let me think about it", "what time is it", "it's cold today", "he said he would call later"]
STARTS = ["click", "click the", "click on", "click on the", "can you", "could you click", "press", "press the", "open", "open the", "type", "type in", "write", "scroll", "go to", "go to the", "select", "select the", "hit the", "double click",
    "right click on", "and then", "now", "please", "uh", "um", "I want you to", "let's", "okay now click", "scroll to the", "find the", "in the", "then press", "okay so", "could you please"]
TEST_WAIT = ["okay now bring me to", "would you click on", "so then I", "tap on the", "well that was easy", "my sister is calling me", "next press on the", "I was going to say"]
def wait_command(rng):
    return speak(rng.choice(CHAT if rng.random() < 0.4 else STARTS), rng), "wait"

def other_command(rng, names=()):
    r = rng.random()
    return scroll_command(rng) if r < 0.28 else type_command(rng, names) if r < 0.60 else key_command(rng) if r < 0.84 else wait_command(rng)

# ---------- picking from the list of buttons, menus and apps that macOS (AX) and Linux (AT-SPI) give us ----------
# The model gets no picture, only a numbered list. "click 012" is row 012 of the list (a point on a picture has two numbers). "look" means: not on the list, use your eyes.
ROLE = {"Button": ["button"], "Input Elements": ["field", "field", "checkbox", "search field"], "Navigation": ["link", "tab", "button"], "Menu": ["menu", "menu item"], "Sidebar": ["item", "link"], "Information Display": ["text", "link"]}
APPS = """Safari|Google Chrome|Firefox|Brave Browser|Microsoft Edge|Arc|Mail|Calendar|Notes|Reminders|Messages|FaceTime|Photos|Music|Spotify|Podcasts|TV|Maps|Finder|System Settings|App Store|Terminal|iTerm|Preview|TextEdit|Calculator|Stickies|Voice Memos|QuickTime Player|Activity Monitor|Disk Utility|Pages|Numbers|Keynote|Slack|Discord|Telegram|WhatsApp|Signal|Zoom|Microsoft Teams|Microsoft Word|Microsoft Excel|Microsoft PowerPoint|Outlook|OneNote|Visual Studio Code|Xcode|PyCharm|Android Studio|Docker Desktop|Postman|Figma|Sketch|Adobe Photoshop|Illustrator|Premiere Pro|Final Cut Pro|Logic Pro|GarageBand|iMovie|Blender|GIMP|Inkscape|Krita|Audacity|VLC|OBS Studio|HandBrake|Steam|Epic Games Launcher|Minecraft|Notion|Obsidian|Evernote|Todoist|Trello|Linear|1Password|Bitwarden|Dropbox|Google Drive|OneDrive|Files|Nautilus|Konsole|GNOME Terminal|Alacritty|Kitty|Ghostty|Text Editor|Gedit|Kate|Dolphin|Settings|Software Center|Ubuntu Software|Thunderbird|LibreOffice Writer|LibreOffice Calc|LibreOffice Impress|Evince|Okular|Rhythmbox|Shotwell|Synaptic|System Monitor|Screenshot|Weather|Clock|Contacts|Home|Shortcuts|Cursor|Claude|ChatGPT|Raycast|Transmission|FileZilla|VirtualBox|Parallels Desktop""".split("|")
OPEN_APP = ["open {n}", "open {n}", "open {n}", "open up {n}", "launch {n}", "start {n}", "switch to {n}", "go to {n}", "open the {n} app", "take me to {n}", "show me {n}", "open my {n}", "get {n} open", "run {n}", "{n} please"]
OPEN_APP_TEST = ["fire up {n}", "could you get me into {n}", "I need {n} open", "jump over to {n}"]          # never used for training
MENUS = {"File > New Window": ["new window", "open a new window", "give me another window"], "File > New Folder": ["new folder", "make a new folder", "create a folder"], "File > Print...": ["print this", "print the page", "print it"], "File > Export...": ["export this", "export it"],
    "File > Open...": ["open a file", "open a document"], "File > Save As...": ["save as", "save it under another name"], "File > New Note": ["new note", "create a new note", "start a new note", "make a note"], "File > New Message": ["compose an email", "new message", "write a new email", "start a new email"],
    "File > New Event": ["new event", "add an event", "create an event"], "File > Duplicate": ["duplicate this", "duplicate it"], "File > Rename...": ["rename this", "rename it"], "File > Share...": ["share this", "share it"], "View > Zoom In": ["zoom in", "make it bigger"],
    "View > Zoom Out": ["zoom out", "make it smaller"], "View > Enter Full Screen": ["full screen", "make it full screen", "go full screen"], "View > Show Sidebar": ["show the sidebar", "open the sidebar"], "View > as List": ["switch to list view", "show it as a list"], "View > as Icons": ["switch to icon view", "show icons"],
    "Window > Minimize": ["minimize this", "minimize the window"], "Window > Close Window": ["close this window", "close the window"], "Edit > Emoji & Symbols": ["show the emojis", "open the emoji picker"], "Playback > Play": ["play", "start playing", "play the music"], "Playback > Next": ["next song", "skip this song", "next track"],
    "Playback > Previous": ["previous song", "last song", "previous track"], "Format > Bold": ["make it bold", "bold this"], "Format > Italic": ["make it italic", "italic please"], "History > Show All History": ["show my history", "open the history"], "Bookmarks > Bookmark This Page": ["bookmark this", "bookmark this page"],
    "Tools > Word Count": ["count the words", "word count"], "Go > Downloads": ["open the downloads folder", "go to downloads", "show my downloads"], "Go > Documents": ["open my documents", "go to documents"], "Help > Search": ["search the help", "open help"]}
_KEYS = {x.lower() for v in KEYS.values() for x in v} | set(KEYS); _PART = {x.lower() for x in STARTS + CHAT + TEST_WAIT}
def words_of(t): return set(re.findall(r"[a-z0-9]+", t.lower()))

def list_task(rng, pool, commands=8, target=None, names=()):
    """(list as text, [(command, answer), ...]) from named elements of one program. With target=(kind, command template list, row or None): one test question."""
    seen, els, gone = set(), [], []
    for r in rng.sample(pool, min(len(pool), 220)):
        n = clean_name(r.get("text"))
        if n and n.lower() not in seen and n.lower() not in _KEYS: seen.add(n.lower()); els.append((rng.choice(ROLE.get(r.get("category"), ["button", "item", "link", "icon"])), n, r))
    k = rng.randint(4, 45); els, gone = els[:k], els[k:]
    if target and target[2]:
        n = clean_name(target[2].get("text")); els = [e for e in els if e[1].lower() != n.lower()] + [("button", n, target[2])]; rng.shuffle(els)
    apps = [("app", a, None) for a in rng.sample(APPS, rng.randint(3, 30)) if a.lower() not in seen]; menus = [("menu", m, None) for m in rng.sample(sorted(MENUS), rng.randint(0, 16))]
    groups = [els, menus, apps] if rng.random() < 0.6 else [menus, els, apps]
    rows = [e for g in groups for e in g][:999]; all_names = [n.lower() for _, n, _ in rows]
    text = "\n".join(f"{i:03d} {role} {n}" for i, (role, n, _) in enumerate(rows, 1)); number = {id(e): i for i, e in enumerate(rows, 1)}
    known = [words_of(n) for n in all_names]
    missing = [r for _, n, r in gone if not any(words_of(n) & w for w in known)]                     # shares no word with anything on the list
    def said(kind, e):
        if kind == "app": return "click", speak(rng.choice(OPEN_APP).format(n=e[1] if rng.random() < 0.5 else e[1].lower()), rng)
        if kind == "menu":
            if rng.random() < 0.6: return "click", speak(rng.choice(MENUS[e[1]]), rng)
            return "click", speak(rng.choice(["click {n}", "choose {n}", "{n}", "select {n}"]).format(n=e[1].split(" > ")[1].strip(".").lower()), rng)
        c = click_command(e[2], {}, rng)
        return c if c and words_of(e[1]) <= words_of(c[1]) and c[1].lower().strip(" .") not in _PART else None          # the sentence must really name it
    if target:
        kind, templates, row = target
        if kind == "pick": return text, [(rng.choice(templates).format(n=clean_name(row["text"])), f"click {next(number[id(e)] for e in rows if e[2] is row):03d}")]
        if kind == "app": e = rng.choice(apps); return text, [(rng.choice(templates).format(n=e[1]), f"click {number[id(e)]:03d}")]
        if not missing: return None
        return text, [(rng.choice(templates).format(n=clean_name(rng.choice(missing)["text"])), "look")]
    out = []
    for _ in range(commands * 3):
        if len(out) >= commands: break
        r = rng.random()
        if r < 0.45 and els: kind, e = "el", rng.choice(els)
        elif r < 0.62 and apps: kind, e = "app", rng.choice(apps)
        elif r < 0.74 and menus: kind, e = "menu", rng.choice(menus)
        elif r < 0.86 and missing:
            c = said("el", ("", clean_name((m := rng.choice(missing))["text"]), m))
            if c: out.append((c[1], "look"))
            continue
        else: out.append(other_command(rng, names)); continue
        c = said(kind, e)
        if c: out.append((c[1], f"{c[0]} {number[id(e)]:03d}"))
    return text, out

def list_tests(held, pools, seed=77):
    """Held-out elements and ways of asking that are never used for training: 60 things on the list, 20 apps, 20 things that are not on it."""
    rng = random.Random(seed); out = []
    for r in held:
        n = clean_name(r.get("text"))
        if n and n.lower() not in _KEYS and len(out) < 60: t = list_task(rng, pools[r["platform"]], target=("pick", TEST_CLICK, r)); out.append(("pick from list", t[0], *t[1][0]))
    keys = sorted(pools)
    for kind, name, templates in (("app", "open an app", OPEN_APP_TEST), ("look", "not on the list", TEST_CLICK)):
        k = 0
        for _ in range(300):
            t = list_task(rng, pools[rng.choice(keys)], target=(kind, templates, None))
            if t: out.append((name, t[0], *t[1][0])); k += 1
            if k == 20: break
    return out

# ---------- checking ----------
def same_action(got, want):
    """Right if it does the same thing. Scroll distance may differ a little; text must match exactly."""
    g, w = [x.strip() for x in got.strip().split("\n")], [x.strip() for x in want.strip().split("\n")]
    if len(g) != len(w): return False
    for a, b in zip(g, w):
        if b.startswith("scroll ") and b.split()[-1].isdigit():
            p, q = a.split(), b.split()
            if not (len(p) == 3 and p[:2] == q[:2] and p[2].isdigit() and 0.5 <= int(p[2]) / int(q[2]) <= 2): return False
        elif a != b: return False
    return True

def test_commands(n=120, seed=2026):
    """New phrasings and new text, 30 each of scroll, type, key and wait."""
    rng = random.Random(seed)
    scroll = [("Scroll down the page to see more", "scroll down 5"), ("Go back up to the top by scrolling", "scroll top"), ("show me what's further down", "scroll down 5"), ("I want to see the stuff above this", "scroll up 5"),
        ("let me see more below", "scroll down 5"), ("take the page up again", "scroll up 5"), ("down a tiny bit", "scroll down 2"), ("up a tiny bit", "scroll up 2"), ("head to the bottom", "scroll bottom"), ("head to the top", "scroll top"),
        ("could we move further down the page", "scroll down 5"), ("scroll back up some", "scroll up 5"), ("lower please", "scroll down 5"), ("higher please", "scroll up 5"), ("get me to the end of this page", "scroll bottom")]
    out = [("scroll", a, b) for a, b in (scroll * 2)[:n // 4]]
    out += [("new scroll", a, b) for a, b in NEW_SCROLL_TEST]
    out += [("type", *type_command(rng, templates=TEST_TYPE)) for _ in range(n // 4)]
    out += [("key", *key_command(rng, templates=TEST_PRESS)) for _ in range(n // 4)]
    new = random.Random(seed + 1)
    out += [("new type", *type_command(new, templates=NEW_TYPE_TEST)) for _ in range(20)] + [("new key", *key_command(new, templates=NEW_PRESS_TEST)) for _ in range(15)]
    out += [("wait", w, "wait") for w in (TEST_WAIT * 4)[:n // 4]]
    return out

if __name__ == "__main__":
    rng = random.Random(1)
    for f in (scroll_command, type_command, key_command, wait_command):
        print(f"\n{f.__name__}")
        for _ in range(9): print("  ", " -> ".join(repr(x) for x in f(rng)))
    print("\ntest"); [print("  ", t) for t in rng.sample(test_commands(), 16)]
