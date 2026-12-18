"use strict";
/*
 * Desktop agent-cursor overlay renderer: one transparent canvas per display,
 * cleared and redrawn every frame. Rust tells this window which display it
 * covers ("cursor-display") and broadcasts executor events ("cursor"). The
 * drawing is the Swooplet logo glyph itself with one clean action chip and a
 * single subtle click ring — no blue icon tile, no stacked ripples, no stale
 * pixels. The rAF loop stops completely once hidden/faded.
 */
(() => {
  const C = window.CursorCore;
  const canvas = document.getElementById("wipe");
  const ctx = canvas.getContext("2d");
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const darkQuery = matchMedia("(prefers-color-scheme: dark)");
  const cursor = C.createCursor({ reducedMotion: reduced });

  // Swooplet logo mark paths (same viewBox 0 0 24 24 as pill.html).
  const TAIL = new Path2D("M3.5 5.5c5-.9 8.6 1.5 9.9 6.1");
  const ARROW = new Path2D("m11.4 11.5 9.1 3.3-4 1.9-1.9 4z");
  const CHEV = new Path2D("M6 9.5 12 4l6 5.5M6 14.5 12 20l6-5.5");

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

  function roundRect(g, x, y, w, h, r) {
    r = Math.min(r, w / 2, h / 2);
    g.beginPath();
    g.moveTo(x + r, y);
    g.arcTo(x + w, y, x + w, y + h, r);
    g.arcTo(x + w, y + h, x, y + h, r);
    g.arcTo(x, y + h, x, y, r);
    g.arcTo(x, y, x + w, y, r);
    g.closePath();
  }

  function drawGlyph(g, x, y, opacity, state, ghost) {
    const size = 28;
    const k = size / 24;
    g.save();
    g.translate(x - size / 2, y - size / 2);
    g.scale(k, k);
    g.globalAlpha = opacity * (ghost ? 0.55 : 1);
    g.lineJoin = "round";
    g.lineCap = "round";
    // soft dark shadow + blue-ink rim keep the white glyph readable on any page
    g.shadowColor = "rgba(0,0,0,0.50)";
    g.shadowBlur = 4;
    g.shadowOffsetY = 1.5;
    g.strokeStyle = "rgba(8,45,125,0.95)";
    g.fillStyle = "rgba(8,45,125,0.95)";
    g.lineWidth = state === "typing" ? 3.8 : 3.6;
    g.stroke(TAIL);
    g.stroke(ARROW);
    g.fill(ARROW);
    g.shadowColor = "transparent";
    g.shadowBlur = 0;
    g.shadowOffsetY = 0;
    // subtle blue glow while typing
    if (state === "typing") {
      g.shadowColor = "rgba(108,178,255,0.75)";
      g.shadowBlur = 7;
    }
    g.strokeStyle = "#fff";
    g.fillStyle = "#fff";
    g.lineWidth = 2.35;
    if (state === "typing" && !reduced) {
      g.setLineDash([5, 14]);
      g.lineDashOffset = -((performance.now() / 900) * 19) % 19;
    }
    g.stroke(TAIL);
    g.setLineDash([]);
    g.fill(ARROW);
    g.lineWidth = 0.9;
    g.stroke(ARROW);
    g.restore();
  }

  function drawDots(g, x, y, opacity, now) {
    const bx = x + 7, by = y + 9;
    g.save();
    g.globalAlpha = opacity;
    g.shadowColor = "rgba(0,0,0,0.28)";
    g.shadowBlur = 5; g.shadowOffsetY = 2;
    roundRect(g, bx, by, 22, 13, 7);
    g.fillStyle = darkQuery.matches ? "rgba(16,23,38,0.88)" : "rgba(255,255,255,0.92)";
    g.fill();
    g.shadowColor = "transparent"; g.shadowBlur = 0; g.shadowOffsetY = 0;
    g.strokeStyle = darkQuery.matches ? "rgba(255,255,255,0.4)" : "rgba(255,255,255,0.95)";
    g.lineWidth = 1; g.stroke();
    const accent = darkQuery.matches ? "#6cb2ff" : "#0a6cff";
    for (let i = 0; i < 3; i++) {
      const ph = reduced ? 0 : Math.sin((now / 170) - i * 0.8);
      g.globalAlpha = opacity * (0.55 + 0.35 * (ph * 0.5 + 0.5));
      g.beginPath();
      g.arc(bx + 5 + i * 6, by + 6.5 - (reduced ? 0 : ph * 1.2), 1.5, 0, Math.PI * 2);
      g.fillStyle = accent;
      g.fill();
    }
    g.restore();
  }

  function drawChevron(g, x, y, opacity, now) {
    g.save();
    g.translate(x, y + 17 + (reduced ? 0 : Math.sin(now / 210) * 1.5));
    g.scale(14 / 24, 14 / 24);
    g.translate(-12, -12);
    g.globalAlpha = opacity;
    g.strokeStyle = darkQuery.matches ? "#b9dcff" : "#0a6cff";
    g.lineWidth = 2.7; g.lineCap = "round"; g.lineJoin = "round";
    g.shadowColor = "rgba(0,0,0,0.45)";
    g.shadowBlur = 2.5; g.shadowOffsetY = 1;
    g.stroke(CHEV);
    g.restore();
  }

  const FONT = '600 12.5px -apple-system, "Segoe UI Variable Text", "Segoe UI", "Adwaita Sans", Cantarell, system-ui, sans-serif';
  function chipSize(g, label) {
    g.save();
    g.font = FONT;
    const maxText = 236;
    let text = label.text || "";
    if (g.measureText(text).width > maxText) {
      while (text.length > 1 && g.measureText(text + "…").width > maxText) text = text.slice(0, -1);
      text += "…";
    }
    const w = Math.min(260, Math.ceil(g.measureText(text).width) + 22);
    g.restore();
    return { text, w, h: 27 };
  }

  function drawChip(g, at, label, opacity, ghost, text) {
    const dark = darkQuery.matches;
    g.save();
    g.globalAlpha = opacity;
    if (!ghost) {
      g.shadowColor = "rgba(0,0,0,0.26)";
      g.shadowBlur = 10; g.shadowOffsetY = 4;
    }
    roundRect(g, at.x, at.y, at.w || chipSize(g, label).w, 27, 13.5);
    g.fillStyle = dark ? "rgba(18,21,30,0.94)" : "rgba(255,255,255,0.97)";
    g.fill();
    g.shadowColor = "transparent"; g.shadowBlur = 0; g.shadowOffsetY = 0;
    g.strokeStyle = dark ? "rgba(255,255,255,0.35)" : "rgba(255,255,255,0.95)";
    if (ghost) { g.setLineDash([4, 3]); g.strokeStyle = dark ? "rgba(255,255,255,0.55)" : "rgba(13,13,13,0.4)"; }
    g.lineWidth = 1;
    g.stroke();
    g.setLineDash([]);
    g.fillStyle = dark ? "#fff" : "#0d0d0d";
    g.font = FONT;
    g.textBaseline = "middle";
    const rtl = label.dir === "rtl";
    g.direction = rtl ? "rtl" : "ltr";
    g.textAlign = rtl ? "right" : "left";
    g.fillText(text || label.text, rtl ? at.x + at.w - 11 : at.x + 11, at.y + 14, Math.max(10, at.w - 22));
    g.restore();
  }

  function frame(now) {
    raf = 0;
    const dpr = Math.min(devicePixelRatio || 1, 2);
    const vw = innerWidth, vh = innerHeight;
    const pw = Math.round(vw * dpr), ph = Math.round(vh * dpr);
    if (canvas.width !== pw || canvas.height !== ph) { canvas.width = pw; canvas.height = ph; }
    // clear the whole transparent surface every frame, then draw in CSS px
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, pw, ph);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const s = cursor.tick(now);
    const near = s.pos && C.visibleIn(s.pos, display);
    const show = near && s.opacity > 0.003;
    if (show) {
      const p = C.toLocal(s.pos, display);
      const dark = darkQuery.matches;
      const accent = dark ? "#6cb2ff" : "#0a6cff";

      // target highlight / circle guide
      if (s.guide) {
        const r = s.guide.rect;
        const gx = r.x - display.x, gy = r.y - display.y;
        const pad = 8;
        const w2 = Math.max(56, r.w + pad * 2), h2 = Math.max(56, r.h + pad * 2);
        const cx = gx + r.w / 2, cy = gy + r.h / 2;
        const pulse = reduced ? 0 : Math.sin(now / 280) * 2.5;
        ctx.save();
        ctx.globalAlpha = s.opacity;
        ctx.fillStyle = "rgba(108,178,255,0.10)";
        ctx.strokeStyle = accent;
        ctx.lineWidth = 2.5;
        if (s.guide.shape === "circle") {
          ctx.beginPath();
          ctx.ellipse(cx, cy, w2 / 2 + pulse, h2 / 2 + pulse, 0, 0, Math.PI * 2);
          ctx.fill(); ctx.stroke();
        } else {
          roundRect(ctx, cx - w2 / 2 - pulse / 2, cy - h2 / 2 - pulse / 2, w2 + pulse, h2 + pulse, Math.min(22, h2 / 2));
          ctx.fill(); ctx.stroke();
        }
        ctx.restore();
      }

      // drag trail beads (behind everything)
      s.trail.forEach((t, i) => {
        const lp = C.toLocal(t, display);
        const k = (i + 1) / Math.max(1, s.trail.length);
        ctx.save();
        ctx.beginPath();
        ctx.arc(lp.x, lp.y, 3 + 9 * k, 0, Math.PI * 2);
        ctx.fillStyle = `rgba(108,178,255,${0.20 * t.alpha * k})`;
        ctx.fill();
        ctx.lineWidth = 1;
        ctx.strokeStyle = `rgba(255,255,255,${0.35 * t.alpha * k})`;
        ctx.stroke();
        ctx.restore();
      });

      // one subtle click ring at the exact acting point
      for (const r of s.ripples) {
        if (r.x == null) continue;
        const lp = C.toLocal(r, display);
        ctx.save();
        ctx.beginPath();
        ctx.arc(lp.x, lp.y, r.radius, 0, Math.PI * 2);
        ctx.strokeStyle = `rgba(108,178,255,${r.alpha})`;
        ctx.lineWidth = 2;
        ctx.stroke();
        ctx.restore();
      }

      drawGlyph(ctx, p.x, p.y, s.opacity, s.state, s.ghost);
      if (s.state === "typing") drawDots(ctx, p.x, p.y, s.opacity, now);
      if (s.kind === "scroll" && s.state === "acting") drawChevron(ctx, p.x, p.y, s.opacity, now);

      if (s.label && s.label.text) {
        const dims = chipSize(ctx, s.label);
        const at = C.labelPlacement(p, display.w, display.h, dims.w, dims.h, s.label.dir === "rtl");
        drawChip(ctx, { ...at, w: dims.w, h: dims.h }, s.label, s.opacity, s.ghost, dims.text);
      }
    }

    if (s.awake) wake();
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

  addEventListener("message", (m) => {
    if (m.data && m.data.cursorEvent) onEvent(m.data.cursorEvent);
    if (m.data && m.data.cursorDisplay) { display = m.data.cursorDisplay; wake(); }
  });
})();
