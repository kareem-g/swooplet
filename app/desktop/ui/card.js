"use strict";
// The panel above the pill: the question, what is being done, and the answer. It grows with its text; Rust places it.
(() => {
  const T = window.__TAURI__, $ = (id) => document.getElementById(id), make = (tag, props) => Object.assign(document.createElement(tag), props);
  const ICON = { done: "m6 12.500 4 4 8-9", wrong: "M7 7l10 10M17 7 7 17" };
  const SCOPES = [["once", "Once"], ["session", "This session"], ["surface", "This site/page"], ["always", "Always"]];
  let steps = [], from = 0, clock = 0, open = true, high = 0;

  /** Only what answers need: titles, lists and bold words. Everything else stays plain text. */
  function words(to, line) { line.split(/\*\*(.+?)\*\*/).forEach((t, i) => t && to.append(i % 2 ? make("strong", { textContent: t }) : t)); return to; }
  function read(text) {
    const all = []; let list = null;
    const make = (tag, props) => Object.assign(document.createElement(tag), { dir: "auto" }, props);   // each paragraph runs its own way
    for (const line of text.split("\n")) {
      const [, title] = line.match(/^#{1,4}\s+(.*)/) || [], [, dot] = line.match(/^\s*[-*•]\s+(.*)/) || [], [, n, item] = line.match(/^\s*(\d+)[.)]\s+(.*)/) || [];
      if (dot !== undefined || item !== undefined) {
        const tag = item === undefined ? "UL" : "OL"; if (list?.tagName !== tag) all.push(list = make(tag, tag === "OL" ? { start: +n } : {})); list.append(words(make("li"), dot ?? item));
      } else { if (line.trim()) { list = null; all.push(words(make(title === undefined ? "p" : "h2"), title ?? line)); } }
    }
    return all;
  }
  // Rust anchors the card directly above the pill from this height, so a
  // settled card always reports it again (force), even when it is the
  // same height as before: the pill may have moved since.
  function hasContent() {
    // Real content only: the ask bubble, visible steps with text, an
    // answer, sources, or an update offer. Padding + the worked line
    // alone are NOT content — that is what left a big empty glass
    // rectangle floating above the pill (its height, ~56px+, never
    // fell under Rust's old hide threshold).
    if (!$("update").hidden && $("update").children.length) return true;
    if (!$("approval").hidden && $("approval").children.length) return true;
    if (!$("blocked").hidden && $("blocked").children.length) return true;
    if (!$("asked").hidden && ($("ask").textContent.trim() || !$("seen").hidden)) return true;
    if (!$("steps").hidden && steps.some((s) => (s.label || "").trim())) return true;
    if ($("answer").children.length && $("answer").textContent.trim()) return true;
    if (!$("sources").hidden && $("sources").children.length) return true;
    return false;
  }
  function fit(force = false) {
    if (!hasContent()) { high = 0; if (T) T.core.invoke("card_size", { height: 0 }); return; }
    // Send the real content height; Rust gives the card all the room above
    // the pill (up to its generous cap), so a blocker with many options is
    // not clipped at an arbitrary 400px. Anything taller still scrolls.
    const h = $("inside").offsetHeight; if (force || h !== high) { high = h; if (T) T.core.invoke("card_size", { height: h }); }
    $("card").scrollTop = $("card").scrollHeight;
  }
  function time() { const s = (performance.now() - from) / 1000; return s < 9.95 ? s.toFixed(1) : Math.round(s); }
  function worked(busy) {
    clearInterval(clock); const say = () => ($("worked").firstChild.textContent = busy ? `Working for ${Math.round((performance.now() - from) / 1000)} s` : `Worked for ${time()} s`);
    $("card").classList.toggle("busy", busy); say(); if (busy) clock = setInterval(say, 1000);
  }
  function show(list) { open = list; $("steps").hidden = !list; $("worked").setAttribute("aria-expanded", list); fit(); }
  const NS = "http://www.w3.org/2000/svg", WORD = { later: "waiting", now: "running", done: "done", wrong: "failed" };
  /** A step is { label, state, result, el, parts }: the label is the plan's own
      words, the result is what came back when it finished. States: later, now, done, wrong. */
  function icon(d) {
    const svg = document.createElementNS(NS, "svg"), path = document.createElementNS(NS, "path");
    svg.setAttribute("viewBox", "0 0 24 24"); svg.setAttribute("class", "i"); svg.setAttribute("aria-hidden", "true");
    path.setAttribute("d", d); svg.append(path); return svg;
  }
  /** Each row is built once and then only updated, so a new step is the only thing that moves. */
  function row(s) {
    const li = make("li"), parts = { mark: make("i"), no: make("span", { className: "no" }), label: make("span", { className: "label" }), tag: make("span", { className: "sr" }), result: make("span", { className: "result" }), shown: null };
    li.dir = "auto"; li.append(parts.mark, parts.no, parts.label, parts.tag, parts.result);
    s.el = li; s.parts = parts; return li;
  }
  function sync(s, i) {
    if (!s.el) row(s);
    const p = s.parts;
    s.el.className = s.state; s.el.setAttribute("aria-current", s.state === "now" ? "step" : "false");
    p.no.textContent = `${i + 1}.`; p.label.textContent = s.label || ""; p.tag.textContent = WORD[s.state] || "";
    p.result.textContent = s.result || ""; p.result.hidden = !s.result;
    if (p.shown !== s.state) { p.shown = s.state; p.mark.replaceChildren(); if (ICON[s.state]) p.mark.append(icon(ICON[s.state])); }
  }
  /** Keep the running step in view; when none runs, the last one that ended. */
  function follow() {
    const list = $("steps"); let target = steps.find((s) => s.state === "now");
    if (!target) for (let k = steps.length - 1; k >= 0 && !target; k--) if (steps[k].state !== "later") target = steps[k];
    if (target && target.el && !list.hidden) list.scrollTop = Math.max(0, target.el.offsetTop - (list.clientHeight - target.el.offsetHeight) / 2);
    list.classList.toggle("scrolls", !list.hidden && list.scrollHeight > list.clientHeight + 1);   // fade the cut edges only when there is more to scroll to
  }
  function paint() {
    const list = $("steps");
    steps.forEach((s, i) => { sync(s, i); if (s.el.parentNode !== list) list.append(s.el); });   // appends only: existing rows keep their place and motion
    const started = steps.filter((s) => s.state !== "later").length;
    $("count").hidden = !steps.length; $("count").textContent = steps.length ? `${started}/${steps.length}` : "";
    follow(); fit();
  }
  /** A new plan, or a replan: steps that still have the same label at the same index keep their state and result. */
  function merge(labels, ids) {
    let same = true;
    const next = labels.map((label, i) => {
      const old = steps[i], id = ids[i] ?? label;
      if (same && old && old.id === id) { old.label = label; return old; }
      same = false; return { id, label, state: "later", result: "", el: null, parts: null };
    });
    steps.forEach((s) => { if (!next.includes(s) && s.el) s.el.remove(); });
    steps = next;
  }
  /** c: {ask, steps, ids}. A step whose words are not known yet in the person's language is "";
      its id tells it apart from the others and is never shown. */
  /** u: {offers: [{kind, title, notes, size_text}]} — the glass update card */
  function update(u) {
    const box = $("update"), offers = (u && u.offers) || [];
    // A waiting blocker owns the card: a background update offer must never
    // replace its reason and option buttons.
    if (!$("blocked").hidden && $("blocked").children.length) return;
    box.hidden = !offers.length;
    if (!offers.length) { fit(); return; }
    $("asked").hidden = true; $("worked").hidden = true; $("steps").hidden = true; $("answer").replaceChildren(); $("sources").hidden = true;
    box.replaceChildren(...offers.map((o) => {
      const d = make("div", { className: "offer" });
      const notes = make("div", { className: "notes" }); notes.replaceChildren(...read(o.notes || "No notes with this update."));
      const acts = make("div", { className: "acts" });
      for (const [label, action] of [["Update", "update"], ["Later", "later"], ["Skip", "skip"]]) {
        const b = make("button", { textContent: label, className: action === "update" ? "go" : "" });
        b.onclick = () => T && T.core.invoke("update_act", { action, kind: o.kind });
        acts.append(b);
      }
      d.append(make("h2", { textContent: `${o.title} is ready` }),
        make("div", { className: "meta", textContent: `${o.size_text} · your settings and memory are kept · the old version is backed up` }),
        notes, acts);
      return d;
    }));
    fit();
  }
  function begin(c) {
    $("update").hidden = true; $("blocked").hidden = true; $("blocked").replaceChildren();
    $("approval").hidden = true; $("approval").replaceChildren(); $("worked").hidden = false;
    merge((c.steps || []).map(String), c.ids || []); from = performance.now(); high = 0;
    $("ask").textContent = c.ask; $("asked").hidden = !c.ask; $("seen").hidden = true; $("answer").replaceChildren(); $("answer").className = ""; $("sources").hidden = true; worked(true); show(true); paint();
  }
  /** s: {at, state: now | done | wrong, text} */
  function step(s) {
    const at = Number(s.at) || 0; if (at < 0 || at > 500) return;
    while (steps.length <= at) steps.push({ id: "", label: "", state: "later", result: "", el: null, parts: null });
    const x = steps[at];
    if (s.state === "now" || s.state === "done" || s.state === "wrong") x.state = s.state;
    const text = typeof s.text === "string" ? s.text.trim() : "";
    if (s.state === "now") { if (text && !x.label) x.label = text; }   // a running step shows its own plan label
    else if (text) x.result = text;                                  // a finished step shows what came back
    paint();
  }
  /** More steps while the person is still talking. The list is the FULL plan so far:
      only steps past the end are added, so running and finished steps are never reset.
      c.ask is the joined step list from Rust, so the request on screen is not replaced. */
  function more(c) {
    const all = (c.steps || []).map(String);
    if (!steps.length) { begin(c); return; }
    all.forEach((label, i) => { if (i < steps.length) { if (!steps[i].label && label) steps[i].label = label; } else steps.push({ id: (c.ids || [])[i] ?? label, label, state: "later", result: "", el: null, parts: null }); });
    paint();
  }
  /** The words of steps that had none, once they are known. Never opens the card. */
  function labels(c) {
    let any = false;
    steps.forEach((s, i) => { if (s.id === (c.ids || [])[i] && c.steps[i] && s.label !== c.steps[i]) { s.label = c.steps[i]; any = true; } });
    if (any) paint();
  }
  function end() {
    $("blocked").hidden = true; $("blocked").replaceChildren();
    $("approval").hidden = true; $("approval").replaceChildren();
    steps.forEach((s) => { if (s.state === "now") s.state = "later"; }); worked(false); paint(); fit(true);
  }
  function answer(a) {
    $("blocked").hidden = true; $("blocked").replaceChildren();
    $("approval").hidden = true; $("approval").replaceChildren();
    $("answer").replaceChildren(...read(a.text)); $("answer").className = a.finished ? "" : "coming"; if (open && steps.length < 2) show(false); // the answer matters more than how it was found
    if (a.finished) end(); else fit();
  }
  function clearApproval(refit) {
    const box = $("approval"); if (!box) return;
    box.hidden = true; box.replaceChildren();
    if (refit) fit(true);
  }
  function scopeChoices(a) {
    const raw = a && Array.isArray(a.scopes) ? a.scopes : [];
    const out = [], seen = new Set();
    for (const item of raw) {
      const value = typeof item === "string" ? item : item && typeof item.value === "string" ? item.value : "";
      const known = SCOPES.find(([v]) => v === value);
      if (!known || seen.has(value)) continue;
      seen.add(value);
      const custom = item && typeof item === "object" && typeof item.label === "string" ? item.label.trim().slice(0, 80) : "";
      out.push({ value, label: custom || known[1] });
    }
    return out.length ? out : SCOPES.map(([value, label]) => ({ value, label }));
  }
  /** Scoped safety approval: risk text plus Once / This session / This site/page / Always. */
  function approval(a) {
    const box = $("approval");
    const text = a && typeof a.text === "string" ? a.text.trim() : "";
    if (!text) { clearApproval(true); return; }
    box.hidden = false;
    $("blocked").hidden = true; $("blocked").replaceChildren();
    $("asked").hidden = true; $("worked").hidden = true; $("steps").hidden = true;
    $("answer").replaceChildren(); $("sources").hidden = true; $("update").hidden = true;
    const acts = make("div", { className: "acts scopes" });
    const buttons = scopeChoices(a).map((choice, i) => {
      const btn = make("button", { textContent: choice.label });
      btn.type = "button";
      btn.dataset.scope = choice.value;
      btn.setAttribute("aria-label", choice.label);
      if (i === 0) btn.className = "go";
      btn.onclick = () => {
        if (!T) return;
        const all = [...acts.querySelectorAll("button")];
        all.forEach((b) => { b.disabled = true; });
        const sent = T.core.invoke("approve", { yes: true, scope: choice.value });
        if (sent && typeof sent.then === "function") sent.then(() => clearApproval(true)).catch(() => all.forEach((b) => { b.disabled = false; }));
        else clearApproval(true);
      };
      acts.append(btn);
      return btn;
    });
    box.replaceChildren(make("h2", { textContent: "Confirm" }), make("p", { textContent: text }), acts);
    worked(false);
    fit(true);
    $("card").scrollTop = 0;
    if (buttons[0]) { try { buttons[0].focus({ preventScroll: true }); } catch { buttons[0].focus(); } }
  }
  /** A blocker stopped the task and waits for the person: why, and real
      choices (tap sends the option label; "Continue" resumes the same task). */
  function blocked(b) {
    const box = $("blocked");
    const why = b && typeof b.why === "string" ? b.why.trim() : "";
    const options = b && Array.isArray(b.options) ? b.options.map((label) => String(label)) : [];
    if (!why && !options.length) { box.hidden = true; box.replaceChildren(); fit(true); return; }
    box.hidden = false;
    $("asked").hidden = true; $("worked").hidden = true; $("steps").hidden = true;
    $("approval").hidden = true; $("approval").replaceChildren();
    $("answer").replaceChildren(); $("sources").hidden = true; $("update").hidden = true;
    const acts = make("div", { className: "acts" });
    options.forEach((label, i) => {
      const btn = make("button", { textContent: label });
      btn.dataset.n = String(i + 1);
      btn.setAttribute("aria-label", `${i + 1}. ${label}`);
      if (i === 0) btn.className = "go";
      btn.onclick = () => {
        if (!T) return;
        // One choice is sent at a time; a rejected invoke lets the person tap again.
        const all = [...acts.querySelectorAll("button")];
        all.forEach((b) => { b.disabled = true; });
        const sent = T.core.invoke("submit", { text: label });
        if (sent && typeof sent.catch === "function") sent.catch(() => all.forEach((b) => { b.disabled = false; }));
      };
      acts.append(btn);
    });
    const parts = [make("h2", { textContent: "Blocked" })];
    parts.push(make("p", { textContent: why || "Waiting for your answer" }));
    if (options.length) parts.push(acts);
    box.replaceChildren(...parts);
    worked(false);
    // Force the height report: the card may have been hidden at this same
    // height before, and this is what makes Rust show it above the pill.
    fit(true);
    // Read the reason and first choices from the top, not the end of a long scroll.
    $("card").scrollTop = 0;
  }
  /** The pages that the answer comes from. list: [{title, url}] */
  function sources(list) {
    $("sources").replaceChildren(...list.map((p) => { const b = make("button", { textContent: p.title, title: p.url }); b.onclick = () => T && T.core.invoke("open_page", { url: p.url }); return b; }));
    $("sources").hidden = !list.length; fit();
  }
  /** Rust hid the card: clear the old content and measured height so a
      stale blocker or answer cannot resurface or report the old height. */
  function reset() {
    clearInterval(clock); high = 0; steps = []; from = 0; open = true;
    $("card").classList.remove("busy");
    $("asked").hidden = true; $("seen").hidden = true; $("seen").removeAttribute("src"); $("ask").textContent = "";
    $("worked").hidden = true; $("worked").setAttribute("aria-expanded", "true"); $("worked").firstChild.textContent = "Worked for 0.0 s";
    $("steps").hidden = false; $("steps").replaceChildren(); $("count").hidden = true; $("count").textContent = "";
    $("blocked").hidden = true; $("blocked").replaceChildren();
    $("approval").hidden = true; $("approval").replaceChildren();
    $("answer").replaceChildren(); $("answer").className = "";
    $("sources").hidden = true; $("sources").replaceChildren();
    $("update").hidden = true; $("update").replaceChildren();
    $("card").scrollTop = 0;
  }
  $("worked").onclick = () => { show(!open); $("card").scrollTop = 0; };
  addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const box = $("approval");
    if (box && !box.hidden && box.children.length) {
      if (T) T.core.invoke("approve", { yes: false, scope: "once" });
      clearApproval(true);
      return;
    }
    if (T) T.core.invoke("hide");
  });

  if (T) {
    for (const [name, f] of Object.entries({ card: begin, more, labels, step, blocked, approval, answer, sources, end, update })) T.event.listen(name, (e) => f(e.payload));
    T.event.listen("approval_clear", () => clearApproval(true));
    T.event.listen("reset", reset);
    T.event.listen("seen", (e) => { $("seen").onload = fit; $("seen").src = e.payload; $("seen").hidden = false; });
    // Rust sends one picture of the biggest place the panel can take; the lower part of it is what is behind it now
    let back = null;
    const behind = () => { if (!back) return; const k = back.width / innerWidth, h = Math.min(back.height, innerHeight * k), c = make("canvas", { width: back.width, height: h }); c.getContext("2d").drawImage(back, 0, back.height - h, back.width, h, 0, 0, back.width, h); Glass.behind(c); };
    T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => { back = i; behind(); }; i.src = e.payload; }); addEventListener("resize", behind);
    T.core.invoke("ready").then((own) => own && Glass.use({ radius: 26, margin: 18 }));
  } else {                                           // opened in a browser: card.html#steps shows a long task
    if (parent !== window && parent.behind && Glass.use({ radius: 26, margin: 18 })) parent.behind(frameElement, Glass.behind);
    const demo = () => {
      if (location.hash === "#update") {
        update({ offers: [
          { kind: "model", title: "The model abcdef1", size_text: "1.3 GB", notes: "- Hears names better\n- Faster on small laptops" },
          { kind: "app", title: "Swooplet 0.2.0", size_text: "84 MB", notes: "- Updates itself from now on" }] });
        return;
      }
      if (location.hash === "#approval") {
        approval({ text: "pay 49,99 — Cart → Bob", risk: "pay", target: "Cart", to: "Bob", amount: "49,99" });
        return;
      }
      if (location.hash === "#web") {
        begin({ ask: "how tall is the Eiffel Tower?", steps: ["Search Wikipedia"] }); from -= 3100; step({ at: 0, state: "done", text: "Searched Wikipedia for “how tall is the Eiffel Tower?”: 3 pages" });
        answer({ text: "The Eiffel Tower is 330 metres (1,083 ft) tall.", finished: true }); sources(["Eiffel Tower", "Gustave Eiffel", "Amazon Tall Tower Observatory"].map((title) => ({ title, url: "https://en.wikipedia.org/" }))); return;
      }
      // Plan demos: #plan is a 12-step plan (a repeated label), #plan-live appends while it runs,
      // #plan-fail has a failed step and a replan with the same beginning, #plan-ar is Arabic.
      const PLAN = ["Open Calculator", "Press 1", "Press plus", "Press 2", "Press equals", "Press 1", "Press times", "Press 3", "Press equals", "Copy the result", "Paste into Notes", "Save the note"];
      const PLAN_AR = ["افتح الحاسبة", "اضغط ٧", "اضغط ×", "اضغط ٨", "اضغط =", "انسخ النتيجة", "افتح الملاحظات", "ألصق النتيجة"];
      if (location.hash === "#plan") {
        begin({ ask: "calculate 1+2 and 1×3 and paste both into Notes", steps: PLAN }); from -= 9000;
        [[0, "Calculator is open"], [1, "Pressed 1"], [2, "Pressed plus"], [3, "Pressed 2"], [4, "3"]].forEach(([at, text]) => step({ at, state: "done", text }));
        step({ at: 5, state: "now" }); return;
      }
      if (location.hash === "#plan-live") {
        begin({ ask: "calculate 1+2 and paste it into Notes", steps: PLAN.slice(0, 3) }); from -= 2000;
        step({ at: 0, state: "done", text: "Calculator is open" }); step({ at: 1, state: "now" });
        setTimeout(() => more({ ask: "", steps: PLAN.slice(0, 7) }), 1200);
        setTimeout(() => { step({ at: 1, state: "done", text: "Pressed 1" }); step({ at: 2, state: "now" }); more({ ask: "", steps: PLAN }); }, 2600);
        return;
      }
      if (location.hash === "#plan-fail") {
        const first = PLAN.slice(0, 5);
        begin({ ask: "calculate 1+2 and paste it into Notes", steps: first }); from -= 5000;
        step({ at: 0, state: "done", text: "Calculator is open" }); step({ at: 1, state: "wrong", text: "Could not press 1: the button is hidden" }); step({ at: 2, state: "now" });
        setTimeout(() => begin({ ask: "calculate 1+2 and paste it into Notes", steps: [...first.slice(0, 3), "Press 9", "Press equals"] }), 1500);
        return;
      }
      if (location.hash === "#plan-ar") {
        begin({ ask: "افتح الحاسبة واضغط ٧ ثم اضغط ×", steps: PLAN_AR }); from -= 3000;
        step({ at: 0, state: "done", text: "تم فتح الحاسبة" }); step({ at: 1, state: "now" }); return;
      }
      if (location.hash === "#steps") { begin({ ask: "open the calculator, then press 7, then press times, then press 8, then press equals", steps: ["open the calculator", "press 7", "press times", "press 8", "press equals"] }); from -= 4000; step({ at: 0, state: "done", text: "Opened Calculator" }); step({ at: 1, state: "done", text: "Clicked 7" }); step({ at: 2, state: "now" }); return; }
      begin({ ask: "what is this page about?", steps: ["Look at the screen"] }); from -= 2300; step({ at: 0, state: "done", text: "Looked at the screen" });
      answer({ text: "# Yellow curry salmon bowls\nThis page is a **recipe** for baked salmon with rice and broccoli in a yellow curry sauce.\n- 35 minutes\n- 4 people\n- The list of things to buy is further down", finished: location.hash !== "#coming" });
    };
    addEventListener("hashchange", demo); demo();
  }
})();
