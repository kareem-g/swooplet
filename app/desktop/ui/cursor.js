"use strict";
/*
 * Desktop agent-cursor overlay renderer. One window per display; Rust tells
 * this window which display it covers ("cursor-display") and broadcasts every
 * executor event ("cursor") to all of them. Each window converts global
 * logical points to its own local points and only paints what is near it, so
 * the orb crossing from the second display (0,0) to the main one (1920,0)
 * just works — no primary-display assumption anywhere.
 *
 * 60fps / low CPU: transform + opacity only, element-sized backdrop blur,
 * and the rAF loop stops completely once the cursor has faded out.
 */
(() => {
  const C = window.CursorCore;
  const orb = document.getElementById("orb");
  const chip = document.getElementById("chip");
  const fx = document.getElementById("fx");
  const NS = "http://www.w3.org/2000/svg";
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const cursor = C.createCursor({ reducedMotion: reduced });

  // Which display this window covers. Default: the whole window at 0,0 (demo/harness).
  let display = { id: "demo", x: 0, y: 0, w: innerWidth, h: innerHeight, scale: devicePixelRatio || 1, main: true };
  const q = new URLSearchParams(location.search);
  if (q.has("dx")) {
    display = { id: q.get("id") || "q", x: +q.get("dx"), y: +q.get("dy"), w: +q.get("dw"), h: +q.get("dh"), scale: 1, main: q.get("main") === "1" };
  }

  let raf = 0;
  function wake() {
    if (!raf && !document.hidden) raf = requestAnimationFrame(frame);
  }
  addEventListener("visibilitychange", () => { if (!document.hidden) wake(); });

  const el = (name, at) => {
    const e = document.createElementNS(NS, name);
    for (const k in at) e.setAttribute(k, at[k]);
    fx.append(e);
    return e;
  };

  function frame(now) {
    raf = 0;
    const s = cursor.tick(now);
    const near = s.pos && C.visibleIn(s.pos, display);
    const show = near && s.opacity > 0.003;

    orb.hidden = !show;
    chip.hidden = !(show && s.label && s.label.text);
    fx.replaceChildren();

    if (show) {
      const p = C.toLocal(s.pos, display);
      const w = orb.offsetWidth || C.DESIGN.orb;
      orb.style.transform = `translate3d(${p.x - w / 2}px, ${p.y - C.DESIGN.orb / 2}px, 0)`;
      orb.style.opacity = s.opacity;
      orb.className = [
        s.state === "typing" ? "typing" : "",
        s.state === "dragging" ? "dragging" : "",
        s.kind === "scroll" && s.state === "acting" ? "scrolling" : "",
        s.ghost ? "ghost" : "",
      ].join(" ").trim();

      if (!chip.hidden) {
        if (chip.textContent !== s.label.text) chip.textContent = s.label.text;
        chip.dir = s.label.dir;
        chip.classList.toggle("ghost", s.ghost);
        const at = C.labelPlacement(p, display.w, display.h, chip.offsetWidth, chip.offsetHeight, s.label.dir === "rtl");
        chip.style.transform = `translate3d(${at.x}px, ${at.y}px, 0)`;
        chip.style.opacity = s.opacity;
      }

      // guide: Freefall-style point ring / circle / highlight, glassy
      if (s.guide) {
        const r = s.guide.rect;
        const gx = r.x - display.x, gy = r.y - display.y;
        const pad = 8;
        const w2 = Math.max(56, r.w + pad * 2), h2 = Math.max(56, r.h + pad * 2);
        const cx = gx + r.w / 2, cy = gy + r.h / 2;
        const pulse = reduced ? 0 : Math.sin(now / 280) * 2.5;
        if (s.guide.shape === "circle") {
          el("ellipse", { cx, cy, rx: w2 / 2 + pulse, ry: h2 / 2 + pulse, fill: "rgba(108,178,255,0.10)", stroke: C.DESIGN.accent, "stroke-width": 2.5 });
        } else {
          el("rect", { x: cx - w2 / 2 - pulse / 2, y: cy - h2 / 2 - pulse / 2, width: w2 + pulse, height: h2 + pulse, rx: Math.min(22, h2 / 2), fill: "rgba(108,178,255,0.10)", stroke: C.DESIGN.accent, "stroke-width": 2.5 });
        }
      }

      // drag trail: tapering glass beads
      s.trail.forEach((t, i) => {
        const lp = C.toLocal(t, display);
        const k = (i + 1) / Math.max(1, s.trail.length);
        el("circle", { cx: lp.x, cy: lp.y, r: 3 + 9 * k, fill: `rgba(108,178,255,${0.20 * t.alpha * k})`, stroke: `rgba(255,255,255,${0.35 * t.alpha * k})`, "stroke-width": 1 });
      });

      // click ripples
      for (const r of s.ripples) {
        if (r.x == null) continue;
        const lp = C.toLocal(r, display);
        el("circle", { cx: lp.x, cy: lp.y, r: r.radius, fill: "none", stroke: `rgba(108,178,255,${r.alpha})`, "stroke-width": 2.5 });
        el("circle", { cx: lp.x, cy: lp.y, r: r.radius * 0.72, fill: "none", stroke: `rgba(255,255,255,${r.alpha * 0.7})`, "stroke-width": 1.5 });
      }
    }

    if (s.awake) wake(); // else: loop stops, zero idle CPU
  }

  function onEvent(e) {
    cursor.event(e, performance.now());
    wake();
  }

  const T = window.__TAURI__;
  if (T) {
    T.event.listen("cursor-display", (e) => { display = e.payload; wake(); });
    T.event.listen("cursor", (e) => onEvent(e.payload));
    T.core.invoke("ready");
  } else if (!q.has("quiet")) {
    // Demo sequence (also the headless harness driver): guide -> swoop -> click -> type -> drag -> hide.
    const W = display.w, H = display.h, ox = display.x, oy = display.y;
    const script = [
      [300, { kind: "highlight", rect: { x: ox + W * 0.62, y: oy + H * 0.30, w: 150, h: 44 }, name: "Save", lang: "en" }],
      [1500, { kind: "click", x: ox + W * 0.62 + 75, y: oy + H * 0.30 + 22, name: "Save", lang: "en" }],
      [2600, { kind: "type", x: ox + W * 0.40, y: oy + H * 0.55, lang: "en" }],
      [3900, { kind: "dragStart", x: ox + W * 0.30, y: oy + H * 0.72, lang: "en" }],
      [4300, { kind: "dragMove", x: ox + W * 0.48, y: oy + H * 0.66, lang: "en" }],
      [4700, { kind: "dragMove", x: ox + W * 0.66, y: oy + H * 0.74, lang: "en" }],
      [5100, { kind: "dragEnd", x: ox + W * 0.78, y: oy + H * 0.68, lang: "en" }],
      [6400, { kind: "hide" }],
    ];
    let seq = 0;
    for (const [at, e] of script) setTimeout(() => onEvent({ ...e, seq: ++seq }), at);
  }

  // Harness hook: parent page can drive this window with global-coord events.
  addEventListener("message", (m) => {
    if (m.data && m.data.cursorEvent) onEvent(m.data.cursorEvent);
    if (m.data && m.data.cursorDisplay) { display = m.data.cursorDisplay; wake(); }
  });
})();
