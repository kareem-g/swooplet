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
    if (!$("steps").hidden && steps.some((s) => (s.text || "").trim())) return true;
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
  function paint() {
    $("steps").replaceChildren(...steps.map((s) => { const li = make("li", { className: s.state }); li.append(make("i"), make("span", { textContent: s.text })); if (ICON[s.state]) li.firstChild.innerHTML = `<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="${ICON[s.state]}"/></svg>`; return li; })); fit();
  }
  /** c: {ask, steps} */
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
    steps = (c.steps || []).map((text) => ({ text, state: "later" })); from = performance.now(); high = 0;
    $("ask").textContent = c.ask; $("asked").hidden = !c.ask; $("seen").hidden = true; $("answer").replaceChildren(); $("answer").className = ""; $("sources").hidden = true; worked(true); show(true); paint();
  }
  /** s: {at, state: now | done | wrong, text} */
  function step(s) { const x = (steps[s.at] ||= { text: "" }); x.state = s.state; if (s.text) x.text = s.text; paint(); }
  /** More steps while the person is still talking. c: {ask, steps} */
  function more(c) { if (!steps.length) return; $("ask").textContent = c.ask; (c.steps || []).slice(steps.length).forEach((text) => steps.push({ text, state: "later" })); paint(); }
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
    $("steps").hidden = false; $("steps").replaceChildren();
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
    for (const [name, f] of Object.entries({ card: begin, more, step, blocked, approval, answer, sources, end, update })) T.event.listen(name, (e) => f(e.payload));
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
        begin({ ask: "how tall is the Eiffel Tower?", steps: [""] }); from -= 3100; step({ at: 0, state: "done", text: "Searched Wikipedia for “how tall is the Eiffel Tower?”: 3 pages" });
        answer({ text: "The Eiffel Tower is 330 metres (1,083 ft) tall.", finished: true }); sources(["Eiffel Tower", "Gustave Eiffel", "Amazon Tall Tower Observatory"].map((title) => ({ title, url: "https://en.wikipedia.org/" }))); return;
      }
      if (location.hash === "#steps") { begin({ ask: "open the calculator, then press 7, then press times, then press 8, then press equals", steps: ["open the calculator", "press 7", "press times", "press 8", "press equals"] }); from -= 4000; step({ at: 0, state: "done", text: "Opened Calculator" }); step({ at: 1, state: "done", text: "Clicked 7" }); step({ at: 2, state: "now" }); return; }
      begin({ ask: "what is this page about?", steps: ["Look at the screen"] }); from -= 2300; step({ at: 0, state: "done", text: "Looked at the screen" });
      answer({ text: "# Yellow curry salmon bowls\nThis page is a **recipe** for baked salmon with rice and broccoli in a yellow curry sauce.\n- 35 minutes\n- 4 people\n- The list of things to buy is further down", finished: location.hash !== "#coming" });
    };
    addEventListener("hashchange", demo); demo();
  }
})();
