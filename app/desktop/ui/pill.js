"use strict";
// The pill only shows things and passes on what the person types. All thinking happens in Rust.
const $ = (id) => document.getElementById(id), T = window.__TAURI__;
const call = (name, args) => (T ? T.core.invoke(name, args).catch((e) => show({ state: "sorry", text: String(e) })) : console.log(name, args));
const bars = [...document.querySelectorAll(".g-live i")], SHAPE = [0.45, 0.8, 1, 0.7, 0.4];
const BUSY = ["think", "look", "write"], LIVE = ["listen", "hear"], NAMES = { talk: "Talk", send: "Send", stop: "Stop", live: "Stop listening" };
let state = "idle", back = 0, panel = false, remembered = null, attached = false;
/** The plan step the pill shows while thinking: {n, total, label}; null when no plan runs. Rust sends it on "plan". */
let plan = null, last = null;

/** The placeholder shows only while the field is empty AND the typing layer is the visible one, like the Mac.
    WebKitGTK does not hide it by itself and keeps painting it over the status words, so clear it outright
    whenever a status is showing, not just hide the input. */
function hint(typing = !$("text").hidden) {
  $("text").placeholder = !typing || $("text").value ? "" : attached ? "Image attached — ask about it or press Enter" : state === "listen" ? "Listening. Say or type what to do" : panel ? "Ask a follow-up" : "Type or say what to do";
}
/** What the round button does now */
function button() {
  const go = BUSY.includes(state) ? "stop" : !$("text").hidden && $("text").value.trim() ? "send" : LIVE.includes(state) ? "live" : "talk";
  $("pill").dataset.go = go; $("go").setAttribute("aria-label", NAMES[go]); return go;
}
/** The words for the pill: the current plan step while thinking or looking, else what the status says. */
function planWords(s) {
  if (!plan || !["think", "look"].includes(s.state)) return s.text || "";
  return [`${plan.n}/${plan.total}`, plan.label].filter(Boolean).join(" ");
}
/** Rust: {at, total, label} when a step starts; {clear: true} when the plan ends. */
function setPlan(p) {
  plan = p && p.total ? { n: Number(p.at) + 1, total: Number(p.total), label: String(p.label || "").trim() } : null;
  if (last && ["think", "look"].includes(last.state)) show(last);
}
/** s: {state, text, guess, seconds}. States: idle, listen, hear, think, look, write, done, sorry, ask, stopped */
function show(s) {
  clearTimeout(back); state = s.state; last = s;
  if (["done", "sorry", "stopped", "idle"].includes(state)) plan = null; $("pill").dataset.state = state; $("pill").classList.toggle("busy", BUSY.includes(state));
  // while a plan runs, the thinking words give way to its current step: "3/12 Press equals"
  const words = planWords(s), typing = state === "idle" || (state === "listen" && !words);
  // exactly one layer at a time: WebKitGTK keeps painting a hidden input's placeholder over the status words
  $("text").hidden = !typing; $("said").hidden = typing;
  $("text").style.visibility = typing ? "visible" : "hidden";
  $("said").style.visibility = typing ? "hidden" : "visible";
  $("said").replaceChildren(...[[state === "ask" ? `${words}?` : words, ""], [s.guess ? " " + s.guess : "", "guess"]].filter(([t]) => t).map(([t, c]) => Object.assign(document.createElement("span"), { textContent: t.replace(/\s*\n\s*/g, "  "), className: c })));
  $("time").hidden = !(state === "done" && s.seconds !== undefined); $("time").textContent = s.seconds === undefined ? "" : `${s.seconds < 0.095 ? s.seconds.toFixed(2) : s.seconds.toFixed(1)} s`;
  $("choice").hidden = !["ask", "update", "note"].includes(state); $("go").hidden = ["ask", "update", "note"].includes(state);
  $("skip").hidden = !["update", "note"].includes(state);
  $("skip").textContent = state === "update" ? "Skip" : "OK";
  $("yes").hidden = $("no").hidden = state === "note";
  $("yes").textContent = state === "update" ? "Update" : "Yes";
  $("no").textContent = state === "update" ? "Later" : "No";
  $("said").classList.toggle("long", [...$("said").children].reduce((n, x) => n + x.offsetWidth, 0) > $("line").clientWidth);
  hint(typing);
  if (state === "ask" || state === "update") $("no").focus(); else if (typing) $("text").focus();
  // a new request clears the last chip: Undo belongs to what just finished
  if (BUSY.includes(state)) remembered = null;
  // just remembered something: one Undo chip, up long enough to reach it
  const undoable = (state === "done" || state === "sorry") && remembered && Date.now() - remembered.at < 12000;
  $("undo").hidden = !undoable;
  if (state === "done" || state === "sorry" || state === "stopped") back = setTimeout(() => call("rest"), undoable ? 7000 : state === "done" ? 1800 : 4000);
  button();
}
function level(v) { bars.forEach((b, i) => b.style.setProperty("--h", Math.max(0.2, Math.min(1, v * SHAPE[i] * (0.8 + Math.random() * 0.4))).toFixed(2))); }
function send() { const t = $("text").value.trim(); if (!t && !attached) return; attached = false; $("text").value = ""; hint(); show({ state: "think", text: t || "Image" }); call("submit", { text: t }); }

$("text").addEventListener("paste", (e) => {
  const items = e.clipboardData ? [...e.clipboardData.items] : [];
  const item = items.find((it) => it.type && it.type.startsWith("image/"));
  if (!item) return;
  e.preventDefault();
  const file = item.getAsFile();
  if (!file) return;
  const fr = new FileReader();
  fr.onload = () => {
    const img = new Image();
    img.onload = () => {
      let w = img.naturalWidth || img.width, h = img.naturalHeight || img.height;
      const max = 1280;
      if (Math.max(w, h) > max) { const k = max / Math.max(w, h); w = Math.max(1, Math.round(w * k)); h = Math.max(1, Math.round(h * k)); }
      const c = document.createElement("canvas"); c.width = w; c.height = h;
      c.getContext("2d").drawImage(img, 0, 0, w, h);
      const data = c.toDataURL("image/jpeg", 0.85);
      attached = true; show({ state: "idle", text: "" });
      call("paste_image", { data });
    };
    img.src = fr.result;
  };
  fr.readAsDataURL(file);
});
$("text").addEventListener("input", () => { hint(); if (state === "listen") { state = "idle"; $("pill").dataset.state = "idle"; call("talk", { on: false }); } button(); });
$("text").addEventListener("keydown", (e) => {
  if (/Linux/.test(navigator.platform || navigator.userAgent) && (e.ctrlKey || e.metaKey) && (e.key === "v" || e.key === "V")) {
    if (!T) return;
    e.preventDefault();
    call("paste_clipboard").then((r) => {
      if (!r) return;
      if (r.image) {
        attached = true; hint(); show({ state: "idle", text: "" });
      } else if (r.text) {
        const el = $("text"); const a = el.selectionStart ?? el.value.length, b = el.selectionEnd ?? a;
        el.value = el.value.slice(0, a) + r.text + el.value.slice(b);
        try { el.setSelectionRange(a + r.text.length, a + r.text.length); } catch {}
        hint(); button();
      }
    });
    return;
  }
  if (e.key === "Enter" && !e.isComposing) send();
});
addEventListener("keydown", (e) => {
  if (e.key === "," && (e.metaKey || e.ctrlKey)) { e.preventDefault(); return call("settings_window"); }
  if (e.key === "Escape") { e.preventDefault(); if (state === "ask") call("reply", { yes: false }); else if (BUSY.includes(state) || LIVE.includes(state)) { show({ state: "stopped", text: "Stopped" }); call("stop"); } else call("hide"); }
  // typing while a result is still shown starts the next request and keeps
  // the character that started it (it used to be swallowed, so "continue"
  // arrived as "ontinue" after a blocker).
  else if (["done", "sorry", "stopped", "hear"].includes(state) && (e.key.length === 1 || e.key === "Backspace" || e.key === "Delete") && !e.metaKey && !e.ctrlKey) {
    e.preventDefault();
    call("talk", { on: false });
    const ch = e.key.length === 1 ? e.key : "";
    show({ state: "idle" });
    if (ch) {
      $("text").value = ch;
      try { $("text").setSelectionRange(ch.length, ch.length); } catch {}
      hint();
      button();
    }
  }
});
$("go").onclick = () => { const go = button(); if (go === "send") send(); else if (go === "stop") call("stop"); else { call("talk", { on: go === "talk" }); if (go === "live") show({ state: "idle" }); } };
$("mark").onclick = () => call("settings_window");
$("undo").onclick = () => { const r = remembered; remembered = null; $("undo").hidden = true; if (r) call("memory_forget", { id: r.id }).then(() => show({ state: "done", text: "Forgotten" })); };
$("yes").onclick = () => state === "update" ? call("update_act", { action: "update", kind: "" }) : call("reply", { yes: true });
$("no").onclick = () => state === "update" ? call("update_act", { action: "later", kind: "" }) : call("reply", { yes: false });
$("skip").onclick = () => state === "update" ? call("update_act", { action: "skip", kind: "" }) : call("rest");

if (T) {
  T.event.listen("pill", (e) => show(e.payload));
  T.event.listen("remembered", (e) => { remembered = { id: e.payload.id, text: e.payload.text, at: Date.now() }; }); T.event.listen("update", (e) => { $("dot").hidden = !(e.payload.offers || []).length; }); T.event.listen("panel", (e) => { panel = e.payload; hint(); }); T.event.listen("level", (e) => level(e.payload)); T.event.listen("plan", (e) => setPlan(e.payload));
  call("ready").then((own) => own && Glass.use({ radius: 26, margin: 18 }));
  T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => Glass.behind(i); i.src = e.payload; });
} else {                                             // opened in a browser: pill.html#listen shows that state
  const demo = { listen: {}, hear: { text: "hey open", guess: "spotify and" }, think: { text: "hey open spotify and play kind of blue" }, look: { text: "Looking" }, write: { text: "Milk\nEggs\nBread\nTwo lemons\nRice and a bag of oranges\nOlive oil" }, done: { text: "Opened Spotify", seconds: 0.21 }, remembered: { text: "Remembered: use Firefox as the browser" }, stopped: { text: "Stopped" }, sorry: { text: "I can't find that on the screen" }, ask: { text: "Delete" }, update: { text: "The model update ready" }, note: { text: "Wayland support is coming soon. For full control today, please log in with an X11 session." }, type: {} };
  if (parent !== window && parent.behind && Glass.use({ radius: 26, margin: 18 })) parent.behind(frameElement, Glass.behind);
  const at = () => { const s = location.hash.slice(1) || "idle";
    if (s === "plan") { show({ state: "think", text: "Working" }); setPlan({ at: 4, total: 12, label: "Press equals" }); level(0); return; } if (s === "type") $("text").value = "make me a grocery list"; $("dot").hidden = s !== "update"; show({ ...demo[s], state: s === "type" ? "idle" : s }); level(LIVE.includes(s) ? 0.9 : 0); };
  addEventListener("hashchange", at); at();
}
