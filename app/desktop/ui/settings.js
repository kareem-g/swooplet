"use strict";
const $ = (id) => document.getElementById(id), all = (q) => [...document.querySelectorAll(q)], T = window.__TAURI__;
// without the app (in a browser) there is something to look at
const demo = { settings: { provider: false, model: "", senses: "", engine: "", vendor: "openai", vendor_model: "gpt-5-mini", url: "https://api.openai.com/v1", careful: true, practice: false, background: false, agent_cursor: true, agent_cursor_ghost: true, web: true, sounds: true, listen: true, phone: false, key: "Alt+Space", update_auto: true, update_interval: "daily", update_channel: "stable" }, vendors: [{ id: "openai", name: "OpenAI", url: "https://api.openai.com/v1", model: "gpt-5-mini", needs_key: true }, { id: "ollama", name: "Ollama", url: "http://127.0.0.1:11434/v1", model: "qwen2.5vl", needs_key: false }], files: { model: "Not found yet", senses: "Not found yet", engine: "Found" }, has_key: false, web_key: false, accessibility: false, screen: true, mac: true, status: "The model is not on this computer yet" };
const demoMemory = { available: true, paused: false, path: "~/Library/Application Support/app.swooplet.desktop/memory.json", memories: [
  { id: 3, kind: "rule", text: "Use Firefox as the browser, never Chrome", tags: ["browser", "firefox"], created: Date.now() / 1000 - 5 * 86400, last_used: Date.now() / 1000, uses: 6 },
  { id: 2, kind: "preference", text: "Answers in Egyptian Arabic when I write in Arabic", tags: ["language"], created: Date.now() / 1000 - 6 * 86400, last_used: Date.now() / 1000, uses: 3 },
  { id: 1, kind: "person", text: "Mesut likes short answers", tags: ["mesut"], created: Date.now() / 1000 - 7 * 86400, last_used: Date.now() / 1000, uses: 1 },
] };
function demoCall(name, args) {
  if (name === "settings") return demo;
  if (name === "test") return 0.42;
  if (name === "memory_export") return "~/Downloads/swooplet-memory.json";
  if (!name.startsWith("memory_")) return null;
  const m = demoMemory;
  if (name === "memory_pause") m.paused = args.paused;
  if (name === "memory_forget") m.memories = m.memories.filter((e) => e.id !== args.id);
  if (name === "memory_clear") m.memories = [];
  if (name === "memory_add") m.memories.unshift({ id: Math.max(0, ...m.memories.map((e) => e.id)) + 1, kind: args.kind, text: args.text, tags: args.tags, created: Date.now() / 1000, last_used: Date.now() / 1000, uses: 0 });
  if (name === "memory_edit") Object.assign(m.memories.find((e) => e.id === args.id) || {}, { kind: args.kind, text: args.text, tags: args.tags });
  return JSON.parse(JSON.stringify(m));
}
const call = (name, args) => (T ? T.core.invoke(name, args) : Promise.resolve(demoCall(name, args)));
let s, vendors;

async function load() {
  const d = await call("settings"); s = d.settings; vendors = d.vendors;
  document.documentElement.classList.toggle("solid", !T);
  $("close").hidden = !!d.mac;
  displays(d);
  $("status").textContent = d.status; $("permissions").hidden = !d.mac || (d.accessibility && d.screen);
  for (const b of all(".ask")) { const ok = d[b.dataset.permission]; b.disabled = ok; b.textContent = ok ? "Allowed" : "Allow"; }
  for (const f of all("[data-file]")) f.textContent = d.files[f.dataset.file];
  if (!$("vendor").options.length) $("vendor").append(...vendors.map((v) => new Option(v.name, v.id)));
  for (const k of ["vendor", "vendor_model", "url"]) if (document.activeElement !== $(k)) $(k).value = s[k];
  for (const k of ["careful", "background", "agent_cursor", "web", "practice", "sounds", "listen", "phone", "update_auto"]) $(k).checked = s[k];
  for (const k of ["update_interval", "update_channel"]) $(k).value = s[k];
  updates(d.updates);
  for (const r of all("[name=provider]")) r.checked = (r.value === "other") === s.provider;
  $("own").hidden = s.provider; $("other").hidden = !s.provider;
  const v = vendors.find((v) => v.id === s.vendor), here = /^http:\/\/(127\.0\.0\.1|localhost|\[::1\])([:/]|$)/.test(s.url);
  $("has_key").textContent = d.has_key ? "Saved in the keychain" : v.needs_key ? "Needed" : "Only if your server wants one";
  $("leaves").textContent = here ? "This server runs on this computer, so nothing leaves it." : `Your words, the names of things on the screen and, when needed, a picture of the screen are sent to ${v.name}. The sound of your voice is not.`;
  $("stays").textContent = s.web ? "The model works without internet. With web search on, only the words of a question are sent." : "Everything stays on this computer and works without internet.";
  $("phone_more").hidden = !s.phone; if (!s.phone) code(null);
  $("web_more").hidden = !s.web; $("web_key").textContent = d.web_key ? "Saved in the keychain. Your questions go to Brave Search" : "Without a key, Swooplet searches Wikipedia";
  $("key").textContent = s.key.replace("Alt", d.mac ? "⌥ Option" : "Alt").replace(/\+/g, " + ");
  loadMemory();
}
async function save(change) { try { await call("set_settings", { settings: { ...s, ...change } }); } catch (e) { say(e, true); } await load(); }
function say(t, bad) { $("result").textContent = t; $("result").classList.toggle("bad", !!bad); }

for (const k of ["careful", "background", "agent_cursor", "web", "practice", "sounds", "listen", "phone", "update_auto"]) $(k).onchange = () => save({ [k]: $(k).checked });
for (const k of ["update_interval", "update_channel"]) $(k).onchange = () => save({ [k]: $(k).value });
$("update_check").onclick = async () => { $("update_status").textContent = "Checking for updates…"; await call("update_check"); if (!T) load(); };

/** The Updates section: what waits, when it last looked, the way back. */
function updates(u) {
  if (!u) return;
  const when = u.last_check ? ` · last checked ${new Date(u.last_check * 1000).toLocaleString()}` : "";
  $("update_status").innerHTML = "";
  const head = document.createElement("span");
  head.textContent = `Swooplet ${u.version}`;
  const small = document.createElement("small");
  small.textContent = u.busy ? "Working on an update…" : u.last_error ? u.last_error : (u.offers.length ? "An update is ready" : "Everything is up to date") + when;
  head.append(small); $("update_status").append(head);
  $("update_offers").replaceChildren(...u.offers.map((o) => {
    const d = document.createElement("div"); d.className = "offer";
    const h = document.createElement("h3"); h.textContent = `${o.title} · ${o.size_text}`;
    const notes = document.createElement("div"); notes.className = "notes"; notes.textContent = o.notes || "";
    const acts = document.createElement("div"); acts.className = "acts";
    for (const [label, action] of [["Update", "update"], ["Later", "later"], ["Skip", "skip"]]) {
      const b = document.createElement("button"); b.textContent = label; if (action === "update") b.className = "go";
      b.onclick = async () => { await call("update_act", { action, kind: o.kind }); load(); };
      acts.append(b);
    }
    d.append(h, notes, acts); return d;
  }));
  const names = { app: "app", model: "model", voice: "live words" };
  $("update_backups").replaceChildren(...(u.backups || []).map((kind) => {
    const row = document.createElement("div"); row.className = "row";
    const label = document.createElement("span"); label.textContent = `Go back to the earlier ${names[kind] || kind}`;
    const small2 = document.createElement("small"); small2.textContent = "The version from before the last update is kept on this computer";
    label.append(small2);
    const b = document.createElement("button"); b.textContent = "Roll back";
    b.onclick = async () => { await call("update_rollback", { kind }); load(); };
    row.append(label, b); return row;
  }));
}
/** Shows the code for the phone, or hides it. It comes from Rust as an SVG picture. */
function code(svg) { $("phone_code").hidden = $("phone_new").hidden = !svg; $("phone_code").innerHTML = svg || ""; $("phone_show").textContent = svg ? "Hide code" : "Show code"; }
async function newCode(fresh) { try { code(await call("phone_code", { fresh })); $("phone_hint").textContent = fresh ? "The old code no longer works. Scan this one" : "Whoever scans the code can control this computer"; } catch (e) { code(null); $("phone_hint").textContent = e; } }
$("phone_show").onclick = () => ($("phone_code").hidden ? newCode(false) : code(null)); $("phone_new").onclick = () => newCode(true);
for (const k of ["vendor_model", "url"]) $(k).onchange = () => save({ [k]: $(k).value.trim() });
for (const r of all("[name=provider]")) r.onchange = () => save({ provider: r.value === "other" });
$("vendor").onchange = () => { const v = vendors.find((v) => v.id === $("vendor").value); $("vendor_model").value = v.model; $("url").value = v.url; save({ vendor: v.id, vendor_model: v.model, url: v.url }); };
for (const b of all("[data-pick]")) b.onclick = async () => { const p = await call("pick", { what: b.dataset.pick }); if (p) save({ [b.dataset.pick]: p }); };
for (const b of all(".ask")) b.onclick = () => call("permission", { which: b.dataset.permission });
$("save_key").onclick = async () => { try { await call("save_key", { vendor: s.vendor, key: $("secret").value }); $("secret").value = ""; say("The key is saved"); } catch (e) { say(e, true); } load(); };
$("save_web_key").onclick = async () => { try { await call("save_key", { vendor: "brave-search", key: $("web_secret").value }); $("web_secret").value = ""; } catch (e) { $("web_key").textContent = e; return; } load(); };
$("test").onclick = async () => { $("test").disabled = true; say("Testing"); try { say(`It works. It took ${(await call("test")).toFixed(2)} s`); } catch (e) { say(e, true); } $("test").disabled = false; };
$("key").onclick = () => { $("key").textContent = "Press the new keys"; const take = (e) => {
  e.preventDefault(); if (e.key === "Escape") { removeEventListener("keydown", take); return load(); } if (["Alt", "Control", "Shift", "Meta"].includes(e.key)) return;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Super"].filter(Boolean); if (!mods.length) return; removeEventListener("keydown", take); save({ key: [...mods, e.code.replace(/^(Key|Digit)/, "")].join("+") });
}; addEventListener("keydown", take); };
addEventListener("focus", load); if (T) { T.event.listen("changed", load); T.event.listen("update", load); } load();

/** The displays the phone can be shown; only the chosen one is streamed. */
function displays(d) {
  const sel = $("display"), list = d.displays || [];
  $("display_row").hidden = !s.phone || list.length < 2;
  const sig = list.map((x) => x.id).join(",");
  if (sel.dataset.sig !== sig) {
    sel.dataset.sig = sig;
    sel.replaceChildren(...list.map((x) => new Option(x.label, x.id)));
  }
  sel.value = d.chosen || s.display || (list.find((x) => x.main) || list[0] || {}).id || "";
}
$("display").onchange = () => save({ display: $("display").value });
$("close").onclick = () => call("settings_hide");
$("lang").value = I18N.choice; $("lang").onchange = () => { I18N.choice = $("lang").value; };
if (T) {
  call("ready").then((own) => own && Glass.use({ radius: 18, margin: 0 }));
  T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => Glass.behind(i); i.src = e.payload; });
}

/** ---------- memory ---------- */
const KINDS = ["correction", "rule", "preference", "procedure", "app", "site", "person", "episode"];
let mem = null, memEditing = null, memArmed = false;
for (const k of KINDS) $("mem_new_kind").append(new Option(k[0].toUpperCase() + k.slice(1), k));
$("mem_new_kind").value = "preference";

async function loadMemory() {
  try { mem = await call("memory_list"); } catch (e) { memNote(e, true); return; }
  if (memEditing === null) renderMemory(); // never rebuild the row being edited
}
function memNote(t, bad) { const n = $("mem_note"); n.hidden = !t; n.textContent = t || ""; n.classList.toggle("bad", !!bad); }
async function memDo(name, args) {
  try { mem = await call(name, args); memNote(""); } catch (e) { memNote(e, true); }
  renderMemory();
}
function memWhen(t) {
  if (!t) return "";
  const days = Math.floor((Date.now() / 1000 - t) / 86400);
  return days <= 0 ? "today" : days === 1 ? "yesterday" : days < 30 ? `${days} days ago` : new Date(t * 1000).toLocaleDateString();
}
function renderMemory() {
  if (!mem) return;
  // one thing remembered is one row, even if an older store kept it twice
  const seen = new Set();
  const list = [...mem.memories]
    .sort((a, b) => b.created - a.created || b.id - a.id)
    .filter((e) => { const k = e.text.trim().toLowerCase().replace(/ \(before, it wrongly did:.*$/, "").replace(/[.!؟ ]+$/, ""); if (seen.has(k)) return false; seen.add(k); return true; });
  $("mem_pause").checked = mem.paused;
  $("mem_pause").disabled = !mem.available;
  $("mem_count").textContent = !mem.available ? "Memory could not be opened on this computer"
    : mem.paused ? `Paused · ${list.length} kept` : list.length ? `${list.length} remembered · corrections and preferences are learned on their own` : "Nothing yet · corrections and preferences are learned on their own";
  $("mem_path").textContent = mem.path || "";
  $("mem_add_row").hidden = !mem.available;
  $("mem_clear").disabled = !list.length;
  $("mem_export").disabled = !mem.available;
  const q = $("mem_search").value.trim().toLowerCase();
  const shown = list.filter((e) => !q || e.text.toLowerCase().includes(q) || e.kind.includes(q) || e.tags.some((t) => t.includes(q)));
  const empty = $("mem_empty");
  empty.hidden = shown.length > 0;
  empty.textContent = !mem.available ? "" : q ? `Nothing matches “${$("mem_search").value.trim()}”` : "Nothing remembered yet.";
  $("mem_list").replaceChildren(...shown.map(memRow));
}
function memRow(e) {
  const row = document.createElement("div"); row.className = "mem";
  if (memEditing === e.id) {
    const box = document.createElement("div"); box.className = "mem-edit";
    const text = Object.assign(document.createElement("input"), { value: e.text, ariaLabel: "Memory text" });
    const kind = document.createElement("select"); kind.setAttribute("aria-label", "Kind of memory");
    kind.append(...KINDS.map((k) => new Option(k[0].toUpperCase() + k.slice(1), k))); kind.value = e.kind;
    const tags = Object.assign(document.createElement("input"), { value: e.tags.join(", "), placeholder: "Tags, separated by commas", ariaLabel: "Tags" });
    const pair = document.createElement("span"); pair.className = "pair";
    const cancel = Object.assign(document.createElement("button"), { textContent: "Cancel" });
    const save = Object.assign(document.createElement("button"), { textContent: "Save" });
    cancel.onclick = () => { memEditing = null; renderMemory(); };
    save.onclick = () => { memEditing = null; memDo("memory_edit", { id: e.id, kind: kind.value, text: text.value, tags: tags.value.split(",").map((t) => t.trim()).filter(Boolean) }); };
    pair.append(cancel, save); box.append(text, kind, tags, pair); row.append(box);
    requestAnimationFrame(() => text.focus());
    return row;
  }
  const chip = Object.assign(document.createElement("span"), { className: "mem-kind", textContent: e.kind });
  const body = document.createElement("div"); body.className = "mem-body";
  const meta = [e.tags.length ? e.tags.map((t) => "#" + t).join(" ") : "", memWhen(e.created), e.uses ? `used ${e.uses}×` : ""].filter(Boolean).join(" · ");
  body.append(Object.assign(document.createElement("span"), { className: "mem-text", textContent: e.text }),
              Object.assign(document.createElement("small"), { className: "mem-meta", textContent: meta }));
  const actions = document.createElement("span"); actions.className = "mem-actions";
  const edit = Object.assign(document.createElement("button"), { textContent: "Edit" });
  edit.onclick = () => { memEditing = e.id; renderMemory(); };
  const forget = Object.assign(document.createElement("button"), { textContent: "Forget", className: "danger" });
  forget.onclick = () => memDo("memory_forget", { id: e.id });
  actions.append(edit, forget);
  row.append(chip, body, actions);
  return row;
}
$("mem_search").addEventListener("input", renderMemory);
$("mem_pause").onchange = () => memDo("memory_pause", { paused: $("mem_pause").checked });
$("mem_add").onclick = () => {
  const text = $("mem_new").value.trim(); if (!text) return;
  $("mem_new").value = "";
  memDo("memory_add", { kind: $("mem_new_kind").value, text, tags: [] });
};
$("mem_new").addEventListener("keydown", (e) => { if (e.key === "Enter") $("mem_add").click(); });
$("mem_export").onclick = async () => {
  try { const p = await call("memory_export"); if (p) memNote(`Exported to ${p}`); } catch (e) { memNote(e, true); }
};
$("mem_clear").onclick = () => {
  if (!memArmed) { memArmed = true; $("mem_clear").textContent = "Really forget all?"; setTimeout(() => { memArmed = false; $("mem_clear").textContent = "Forget everything"; }, 4000); return; }
  memArmed = false; $("mem_clear").textContent = "Forget everything";
  memDo("memory_clear");
};
