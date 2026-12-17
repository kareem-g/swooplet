"use strict";
// The panel above the pill: the question, what is being done, and the answer. It grows with its text; Rust places it.
(() => {
  const T = window.__TAURI__, $ = (id) => document.getElementById(id), make = (tag, props) => Object.assign(document.createElement(tag), props);
  const ICON = { done: "m6 12.500 4 4 8-9", wrong: "M7 7l10 10M17 7 7 17" };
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
  function fit() {
    const h = Math.min(400, $("inside").offsetHeight); if (h !== high) { high = h; if (T) T.core.invoke("card_size", { height: h }); }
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
  function begin(c) {
    steps = c.steps.map((text) => ({ text, state: "later" })); from = performance.now(); high = 0;
    $("ask").textContent = c.ask; $("asked").hidden = !c.ask; $("seen").hidden = true; $("answer").replaceChildren(); $("answer").className = ""; $("sources").hidden = true; worked(true); show(true); paint();
  }
  /** s: {at, state: now | done | wrong, text} */
  function step(s) { const x = (steps[s.at] ||= { text: "" }); x.state = s.state; if (s.text) x.text = s.text; paint(); }
  /** More steps while the person is still talking. c: {ask, steps} */
  function more(c) { if (!steps.length) return; $("ask").textContent = c.ask; c.steps.slice(steps.length).forEach((text) => steps.push({ text, state: "later" })); paint(); }
  function end() { steps.forEach((s) => { if (s.state === "now") s.state = "later"; }); worked(false); paint(); }
  function answer(a) {
    $("answer").replaceChildren(...read(a.text)); $("answer").className = a.finished ? "" : "coming"; if (open && steps.length < 2) show(false); // the answer matters more than how it was found
    if (a.finished) end(); else fit();
  }
  /** The pages that the answer comes from. list: [{title, url}] */
  function sources(list) {
    $("sources").replaceChildren(...list.map((p) => { const b = make("button", { textContent: p.title, title: p.url }); b.onclick = () => T && T.core.invoke("open_page", { url: p.url }); return b; }));
    $("sources").hidden = !list.length; fit();
  }
  $("worked").onclick = () => { show(!open); $("card").scrollTop = 0; };
  addEventListener("keydown", (e) => { if (e.key === "Escape" && T) T.core.invoke("hide"); });

  if (T) {
    for (const [name, f] of Object.entries({ card: begin, more, step, answer, sources, end })) T.event.listen(name, (e) => f(e.payload));
    T.event.listen("seen", (e) => { $("seen").onload = fit; $("seen").src = e.payload; $("seen").hidden = false; });
    // Rust sends one picture of the biggest place the panel can take; the lower part of it is what is behind it now
    let back = null;
    const behind = () => { if (!back) return; const k = back.width / innerWidth, h = Math.min(back.height, innerHeight * k), c = make("canvas", { width: back.width, height: h }); c.getContext("2d").drawImage(back, 0, back.height - h, back.width, h, 0, 0, back.width, h); Glass.behind(c); };
    T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => { back = i; behind(); }; i.src = e.payload; }); addEventListener("resize", behind);
    T.core.invoke("ready").then((own) => own && Glass.use({ radius: 26, margin: 18 }));
  } else {                                           // opened in a browser: card.html#steps shows a long task
    if (parent !== window && parent.behind && Glass.use({ radius: 26, margin: 18 })) parent.behind(frameElement, Glass.behind);
    const demo = () => {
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
