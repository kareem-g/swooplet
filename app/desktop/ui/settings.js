"use strict";
const $ = (id) => document.getElementById(id), all = (q) => [...document.querySelectorAll(q)], T = window.__TAURI__;
// without the app (in a browser) there is something to look at
const demo = { settings: { provider: false, model: "", senses: "", engine: "", vendor: "openai", vendor_model: "gpt-5-mini", url: "https://api.openai.com/v1", careful: true, practice: false, background: false, web: true, sounds: true, listen: true, phone: false, key: "Alt+Space" }, vendors: [{ id: "openai", name: "OpenAI", url: "https://api.openai.com/v1", model: "gpt-5-mini", needs_key: true }, { id: "ollama", name: "Ollama", url: "http://127.0.0.1:11434/v1", model: "qwen2.5vl", needs_key: false }], files: { model: "Not found yet", senses: "Not found yet", engine: "Found" }, has_key: false, web_key: false, accessibility: false, screen: true, mac: true, status: "The model is not on this computer yet" };
const call = (name, args) => (T ? T.core.invoke(name, args) : Promise.resolve(name === "settings" ? demo : name === "test" ? 0.42 : null));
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
  for (const k of ["careful", "background", "web", "practice", "sounds", "listen", "phone"]) $(k).checked = s[k];
  for (const r of all("[name=provider]")) r.checked = (r.value === "other") === s.provider;
  $("own").hidden = s.provider; $("other").hidden = !s.provider;
  const v = vendors.find((v) => v.id === s.vendor), here = /^http:\/\/(127\.0\.0\.1|localhost|\[::1\])([:/]|$)/.test(s.url);
  $("has_key").textContent = d.has_key ? "Saved in the keychain" : v.needs_key ? "Needed" : "Only if your server wants one";
  $("leaves").textContent = here ? "This server runs on this computer, so nothing leaves it." : `Your words, the names of things on the screen and, when needed, a picture of the screen are sent to ${v.name}. The sound of your voice is not.`;
  $("stays").textContent = s.web ? "The model works without internet. With web search on, only the words of a question are sent." : "Everything stays on this computer and works without internet.";
  $("phone_more").hidden = !s.phone; if (!s.phone) code(null);
  $("web_more").hidden = !s.web; $("web_key").textContent = d.web_key ? "Saved in the keychain. Your questions go to Brave Search" : "Without a key, Swooplet searches Wikipedia";
  $("key").textContent = s.key.replace("Alt", d.mac ? "⌥ Option" : "Alt").replace(/\+/g, " + ");
}
async function save(change) { try { await call("set_settings", { settings: { ...s, ...change } }); } catch (e) { say(e, true); } await load(); }
function say(t, bad) { $("result").textContent = t; $("result").classList.toggle("bad", !!bad); }

for (const k of ["careful", "background", "web", "practice", "sounds", "listen", "phone"]) $(k).onchange = () => save({ [k]: $(k).checked });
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
addEventListener("focus", load); if (T) T.event.listen("changed", load); load();

/** The displays the phone can be shown; only the chosen one is streamed. */
function displays(d) {
  const sel = $("display"), list = d.displays || [];
  $("display_row").hidden = !s.phone || list.length < 2;
  const sig = list.map((x) => x.id).join(",");
  if (sel.dataset.sig !== sig) {
    sel.dataset.sig = sig;
    sel.replaceChildren(...list.map((x) => new Option(x.label, x.id)));
  }
  sel.value = s.display || (list.find((x) => x.primary) || list[0] || {}).id || "";
}
$("display").onchange = () => save({ display: $("display").value });
$("close").onclick = () => call("settings_hide");
if (T) {
  call("ready").then((own) => own && Glass.use({ radius: 18, margin: 0 }));
  T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => Glass.behind(i); i.src = e.payload; });
}
