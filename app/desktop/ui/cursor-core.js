"use strict";
/*
 * Swooplet agent cursor — shared design + motion core.
 *
 * One source of truth for every surface:
 *   desktop overlay (Linux / macOS / Windows, Tauri webview, one window per display)
 *   iOS remote marker (Swift mirror in ios/AgentCursor.swift, same constants)
 *   executor events (Rust mirror in brain/cursor.rs, same wire shape)
 *
 * Loaded as a classic script in the Tauri UI (window.CursorCore) and as a
 * CommonJS module in the Node tests. No DOM in here: pure state + geometry,
 * so the motion is unit-testable headless.
 *
 * Coordinates are GLOBAL logical points (the executor's space: Spot::At and
 * Row rects). Each overlay window owns one display rect and converts to local
 * points itself — never assume the primary display, never assume origin 0,0
 * (Kareem's desk: main at 1920,0, second at 0,0).
 */
const CursorCore = (() => {
  const DESIGN = Object.freeze({
    orb: 28, // glass orb diameter, logical px
    dot: 7, // bright centre dot: the exact acting point
    rim: 1.5, // lit rim width
    accent: "#6cb2ff", // matches ui/style.css --accent (dark)
    accentLight: "#0a6cff", // matches ui/style.css --accent (light)
    glow: "rgba(108,178,255,0.55)",
    labelMaxWidth: 260,
    labelGap: 14, // orb edge -> label chip
    rippleMs: 520,
    rippleFrom: 11,
    rippleTo: 48,
    trailMs: 450, // drag trail point lifetime
    trailMax: 24, // hard cap: low CPU, bounded memory
    idleHideMs: 2600, // fade out after this long with no event
    fadeMs: 240,
    guideHoldMs: 900, // Freefall-style point/circle/highlight shown before acting
    moveMinMs: 180,
    moveMaxMs: 560,
    bowMax: 18, // gentle swoop arc, perpendicular offset cap
    ghostOpacity: 0.55, // background ("beside the person") ghost
  });

  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  const dist = (a, b) => Math.hypot(b.x - a.x, b.y - a.y);
  const easeInOutCubic = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);

  /** How long a move of this many logical px should take. Short hops stay snappy, long swoops cap out. */
  function moveDuration(d, reducedMotion) {
    if (reducedMotion || d < 2) return 0;
    return Math.round(clamp(DESIGN.moveMinMs + d * 0.22, DESIGN.moveMinMs, DESIGN.moveMaxMs));
  }

  /**
   * One eased segment from -> to. Slight perpendicular bow (the swoop),
   * exact landing: at(1) === to, always, so a click ripple never lies.
   */
  function segment(from, to, startMs, reducedMotion) {
    const d = dist(from, to);
    const ms = moveDuration(d, reducedMotion);
    const bow = reducedMotion ? 0 : Math.min(DESIGN.bowMax, d * 0.045);
    // perpendicular unit vector; bow upward-ish (negative y side) for a dive feel
    const ux = d > 0 ? (to.x - from.x) / d : 0;
    const uy = d > 0 ? (to.y - from.y) / d : 0;
    const px = -uy, py = ux;
    const sign = py > 0 ? -1 : 1;
    return {
      from, to, startMs, ms,
      at(nowMs) {
        if (ms === 0) return { x: to.x, y: to.y, done: true, t: 1 };
        const t = clamp((nowMs - startMs) / ms, 0, 1);
        if (t >= 1) return { x: to.x, y: to.y, done: true, t: 1 };
        const e = easeInOutCubic(t);
        const arc = Math.sin(e * Math.PI) * bow * sign;
        return { x: from.x + (to.x - from.x) * e + px * arc, y: from.y + (to.y - from.y) * e + py * arc, done: false, t };
      },
    };
  }

  // ---------- displays ----------

  /** Display rects: {id, x, y, w, h, scale, main} in global logical points. */
  function displayForPoint(displays, p) {
    if (!displays || !displays.length) return null;
    const inside = displays.find((d) => p.x >= d.x && p.x < d.x + d.w && p.y >= d.y && p.y < d.y + d.h);
    if (inside) return inside;
    // nearest by clamped distance (point in a gap / just past an edge)
    let best = null, bestD = Infinity;
    for (const d of displays) {
      const cx = clamp(p.x, d.x, d.x + d.w), cy = clamp(p.y, d.y, d.y + d.h);
      const dd = Math.hypot(p.x - cx, p.y - cy);
      if (dd < bestD) { bestD = dd; best = d; }
    }
    return best;
  }

  /** Global point -> local point inside one display's overlay window. */
  const toLocal = (p, d) => ({ x: p.x - d.x, y: p.y - d.y });

  /** Is the orb (plus ripple/label margin) visible in this display at all? */
  function visibleIn(p, d, margin = DESIGN.rippleTo + DESIGN.labelMaxWidth) {
    return p.x >= d.x - margin && p.x <= d.x + d.w + margin && p.y >= d.y - margin && p.y <= d.y + d.h + margin;
  }

  /**
   * For the phone: where is the agent point inside the CHOSEN display's frame?
   * Returns {u, v, inside} with u/v in 0..1 of that display. When the agent
   * acts on another display, inside=false and the phone shows an edge hint
   * ("on the other display") instead of a marker in the wrong place.
   */
  function normalizedForChosen(p, chosen) {
    if (!chosen || chosen.w <= 0 || chosen.h <= 0) return { u: 0, v: 0, inside: false };
    const u = (p.x - chosen.x) / chosen.w;
    const v = (p.y - chosen.y) / chosen.h;
    return { u: clamp(u, 0, 1), v: clamp(v, 0, 1), inside: u >= 0 && u <= 1 && v >= 0 && v <= 1 };
  }

  /** Aspect-fit rect of an image inside a container (iOS picture + fullscreen Zoom). */
  function aspectFitRect(containerW, containerH, imageW, imageH) {
    if (containerW <= 0 || containerH <= 0 || imageW <= 0 || imageH <= 0) return { x: 0, y: 0, w: 0, h: 0 };
    const s = Math.min(containerW / imageW, containerH / imageH);
    const w = imageW * s, h = imageH * s;
    return { x: (containerW - w) / 2, y: (containerH - h) / 2, w, h };
  }

  /** Normalized frame point -> container point, honouring letterboxing. */
  function pointInAspectFit(u, v, containerW, containerH, imageW, imageH) {
    const r = aspectFitRect(containerW, containerH, imageW, imageH);
    return { x: r.x + u * r.w, y: r.y + v * r.h, rect: r };
  }

  /**
   * Label chip placement in display-local points: prefer below-right of the
   * orb, flip near edges, always fully inside the display (8px inset).
   * RTL labels prefer below-left so the chip grows away from the reading side.
   */
  function labelPlacement(p, viewW, viewH, labelW, labelH, rtl) {
    const gap = DESIGN.orb / 2 + DESIGN.labelGap;
    let sideX = rtl ? -1 : 1;
    let x = sideX > 0 ? p.x + gap : p.x - gap - labelW;
    if (x + labelW > viewW - 8 || x < 8) {
      sideX = -sideX;
      x = sideX > 0 ? p.x + gap : p.x - gap - labelW;
    }
    let sideY = 1;
    let y = p.y + gap * 0.72;
    if (y + labelH > viewH - 8) { sideY = -1; y = p.y - gap * 0.72 - labelH; }
    return {
      x: clamp(x, 8, Math.max(8, viewW - labelW - 8)),
      y: clamp(y, 8, Math.max(8, viewH - labelH - 8)),
      sideX, sideY,
    };
  }

  // ---------- words: the label chip speaks the user's language ----------

  const WORDS = {
    en: {
      click: (n) => (n ? `Clicking ${n}` : "Clicking"),
      double: (n) => (n ? `Double-clicking ${n}` : "Double-clicking"),
      right: (n) => (n ? `Right-clicking ${n}` : "Right-clicking"),
      drag: () => "Dragging",
      type: () => "Typing", // never the typed text: it may be a password
      key: (n) => (n ? `Pressing ${n}` : "Pressing a key"),
      scroll: () => "Scrolling",
      open: (n) => (n ? `Opening ${n}` : "Opening"),
      guide: (n) => n || "Here",
      menu: (n) => (n ? `Opening ${n}` : "Opening the menu"),
      set: (n) => n || "Changing it",
      window: () => "Window",
      otherDisplay: () => "On the other display",
    },
    ar: {
      click: (n) => (n ? `بيضغط على ${n}` : "بيضغط"),
      double: (n) => (n ? `بيضغط مرتين على ${n}` : "بيضغط مرتين"),
      right: (n) => (n ? `بيضغط يمين على ${n}` : "بيضغط يمين"),
      drag: () => "بيسحب",
      type: () => "بيكتب",
      key: (n) => (n ? `بيضغط ${n}` : "بيضغط زرار"),
      scroll: () => "بيمرّر",
      open: (n) => (n ? `بيفتح ${n}` : "بيفتح"),
      guide: (n) => n || "هنا",
      menu: (n) => (n ? `بيفتح ${n}` : "بيفتح القائمة"),
      set: (n) => n || "بيغيّرها",
      window: () => "النافذة",
      otherDisplay: () => "على الشاشة التانية",
    },
    tr: {
      click: (n) => (n ? `${n} tıklanıyor` : "Tıklanıyor"),
      double: (n) => (n ? `${n} çift tıklanıyor` : "Çift tıklanıyor"),
      right: (n) => (n ? `${n} sağ tıklanıyor` : "Sağ tıklanıyor"),
      drag: () => "Sürükleniyor",
      type: () => "Yazılıyor",
      key: (n) => (n ? `${n} basılıyor` : "Tuşa basılıyor"),
      scroll: () => "Kaydırılıyor",
      open: (n) => (n ? `${n} açılıyor` : "Açılıyor"),
      guide: (n) => n || "Burada",
      menu: (n) => (n ? `${n} açılıyor` : "Menü açılıyor"),
      set: (n) => n || "Değiştiriliyor",
      window: () => "Pencere",
      otherDisplay: () => "Diğer ekranda",
    },
  };

  /** Language of a command: Arabic script wins, else the settings language, else English. */
  function langOf(text, settingsLang) {
    if (text && /[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF]/.test(text)) return "ar";
    if (settingsLang && WORDS[settingsLang]) return settingsLang;
    return "en";
  }

  /** Label for an event. An explicit executor label (already in the user's words) wins verbatim. */
  function labelFor(event) {
    if (event.label) return { text: event.label, lang: event.lang || langOf(event.label), dir: (event.lang || langOf(event.label)) === "ar" ? "rtl" : "ltr" };
    const lang = WORDS[event.lang] ? event.lang : "en";
    const w = WORDS[lang];
    const name = event.name || "";
    const text = (w[event.kind] || w.guide)(name);
    return { text, lang, dir: lang === "ar" ? "rtl" : "ltr" };
  }

  // ---------- the cursor itself ----------

  /**
   * State machine. Feed executor events, call tick(nowMs) from rAF while
   * `awake` is true, render the snapshot. When settled + faded, awake=false
   * and the renderer stops its rAF loop entirely (0 CPU idle).
   *
   * Event: {kind, x, y, x2, y2, rect:{x,y,w,h}, name, label, lang,
   *         background:bool, ghostEnabled:bool, seq}
   * kind: move | click | double | right | dragStart | dragMove | dragEnd |
   *       type | key | scroll | open | menu | set | window |
   *       guide | highlight | circle | hide
   */
  function createCursor(opts = {}) {
    const reduced = !!opts.reducedMotion;
    let pos = null; // current global point, null = never shown
    let seg = null;
    let state = "hidden"; // hidden | moving | acting | guide | typing | dragging
    let label = null;
    let ripples = []; // {x, y, startMs, kind}
    let trail = []; // {x, y, t}
    let guide = null; // {shape:'point'|'circle'|'highlight', rect, untilMs}
    let lastEventMs = -Infinity;
    let ghost = false;
    let opacity = 0;
    let seq = -1;
    let kind = null;
    let dragEnd = null; // executor sends one Drag act: start here, end in rect
    let dragPhase = 0; // 1 = swooping to start, 2 = trailing to end

    function show(event, nowMs) {
      lastEventMs = nowMs;
      ghost = !!(event.background && event.ghostEnabled !== false);
      // Background work with the ghost switched off: stay invisible on the
      // desktop. (The phone still gets the event; that is the executor's call.)
      if (event.background && event.ghostEnabled === false) {
        state = "hidden";
        opacity = 0;
        return false;
      }
      if (event.label !== undefined || event.name !== undefined || event.kind !== "dragMove") {
        label = labelFor(event);
      }
      return true;
    }

    function goTo(x, y, nowMs) {
      const to = { x, y };
      if (!pos) { pos = to; seg = null; return; } // first appearance: no swoop from nowhere
      seg = segment(pos, to, nowMs, reduced);
      if (seg.ms === 0) { pos = to; seg = null; }
    }

    function event(e, nowMs) {
      if (e.seq !== undefined) {
        if (e.seq <= seq) return; // stale / out-of-order delivery
        seq = e.seq;
      }
      if (e.kind === "hide") {
        state = "hidden"; seg = null; guide = null; label = null;
        lastEventMs = nowMs - DESIGN.idleHideMs; // fade now
        return;
      }
      if (!show(e, nowMs)) return;
      kind = e.kind;
      const hasPoint = typeof e.x === "number" && typeof e.y === "number";
      switch (e.kind) {
        case "move":
        case "open":
        case "menu":
        case "set":
        case "window":
          if (hasPoint) { goTo(e.x, e.y, nowMs); state = seg ? "moving" : "acting"; }
          else state = "acting";
          break;
        case "guide":
        case "circle":
        case "highlight": {
          // Freefall-style: point / circle / highlight BEFORE acting (or as the guide itself).
          const r = e.rect || (hasPoint ? { x: e.x, y: e.y, w: 0, h: 0 } : null);
          if (r) {
            guide = { shape: e.kind === "highlight" ? "highlight" : e.kind === "circle" ? "circle" : "point", rect: r, untilMs: nowMs + DESIGN.guideHoldMs + 1400 };
            goTo(r.x + r.w / 2, r.y + r.h / 2, nowMs);
          }
          state = "guide";
          break;
        }
        case "click":
        case "double":
        case "right":
          if (hasPoint) goTo(e.x, e.y, nowMs);
          state = "acting";
          // Light the target first (when the host knows its rect), then the
          // ripple fires when the tile arrives, never at event time.
          if (e.rect && (e.rect.w > 0 || e.rect.h > 0)) {
            guide = { shape: "highlight", rect: e.rect, untilMs: nowMs + 700 };
          }
          ripples.push({ x: hasPoint ? e.x : pos && pos.x, y: hasPoint ? e.y : pos && pos.y, startMs: nowMs + (seg ? seg.ms : 0), kind: e.kind });
          if (e.kind === "double") {
            ripples.push({ x: hasPoint ? e.x : pos && pos.x, y: hasPoint ? e.y : pos && pos.y, startMs: nowMs + (seg ? seg.ms : 0) + 160, kind: e.kind });
          }
          break;
        case "dragStart":
          if (hasPoint) { goTo(e.x, e.y, nowMs); }
          trail = [];
          state = "dragging";
          dragEnd = e.rect ? { x: e.rect.x, y: e.rect.y } : null;
          dragPhase = dragEnd ? 1 : 0;
          if (dragEnd && !seg) { goTo(dragEnd.x, dragEnd.y, nowMs); dragPhase = 2; }
          break;
        case "dragMove":
          dragEnd = null; dragPhase = 0; // a host streaming points takes over
          if (hasPoint) { goTo(e.x, e.y, nowMs); }
          state = "dragging";
          break;
        case "dragEnd":
          if (hasPoint) goTo(e.x, e.y, nowMs);
          state = "acting";
          ripples.push({ x: hasPoint ? e.x : pos && pos.x, y: hasPoint ? e.y : pos && pos.y, startMs: nowMs + (seg ? seg.ms : 0), kind: "click" });
          break;
        case "type":
        case "key":
          if (hasPoint) goTo(e.x, e.y, nowMs);
          state = "typing";
          break;
        case "scroll":
          if (hasPoint) goTo(e.x, e.y, nowMs);
          state = "acting";
          break;
        default:
          state = "acting";
      }
      if (pos && opacity === 0 && state !== "hidden") opacity = ghost ? DESIGN.ghostOpacity : 1;
    }

    function tick(nowMs) {
      if (seg) {
        const p = seg.at(nowMs);
        pos = { x: p.x, y: p.y };
        if (p.done) {
          seg = null;
          if (state === "moving") state = "acting";
          if (state === "dragging" && dragEnd && dragPhase === 1) {
            goTo(dragEnd.x, dragEnd.y, nowMs);
            dragPhase = 2;
          } else if (state === "dragging" && dragEnd && dragPhase === 2) {
            ripples.push({ x: dragEnd.x, y: dragEnd.y, startMs: nowMs, kind: "click" });
            dragEnd = null; dragPhase = 0;
            state = "acting";
            lastEventMs = nowMs;
          }
        }
      }
      if (state === "dragging" && pos && !reduced) {
        const last = trail[trail.length - 1];
        if (!last || Math.hypot(pos.x - last.x, pos.y - last.y) > 6) {
          trail.push({ x: pos.x, y: pos.y, t: nowMs });
          if (trail.length > DESIGN.trailMax) trail.splice(0, trail.length - DESIGN.trailMax);
        }
      }
      trail = trail.filter((t) => nowMs - t.t < DESIGN.trailMs);
      ripples = ripples.filter((r) => nowMs - r.startMs < DESIGN.rippleMs);
      // One clean click feedback, never a stack of concentric rings from a
      // quick double-click or synthetic events.
      if (ripples.length > 1) ripples = ripples.slice(-1);
      if (guide && nowMs > guide.untilMs) guide = null;

      const idleFor = nowMs - lastEventMs;
      const target = state === "hidden" || idleFor > DESIGN.idleHideMs
        ? 0
        : ghost ? DESIGN.ghostOpacity : 1;
      // fade in fast, out over fadeMs; frame-rate independent enough at 60fps
      const step = target > opacity ? 0.35 : 1 / Math.max(1, DESIGN.fadeMs / 16.7);
      opacity = clamp(opacity + clamp(target - opacity, -step, step), 0, 1);
      if (opacity === 0 && target === 0 && !seg) {
        state = "hidden";
        label = null;
        guide = null;
      }
      const awake = opacity > 0 || !!seg || ripples.length > 0 || trail.length > 0 || !!guide;
      return {
        pos, state, label, ghost, opacity, kind,
        ripples: ripples.map((r) => {
          const t = clamp((nowMs - r.startMs) / DESIGN.rippleMs, 0, 1);
          return { x: r.x, y: r.y, kind: r.kind, t, radius: DESIGN.rippleFrom + (DESIGN.rippleTo - DESIGN.rippleFrom) * easeInOutCubic(t), alpha: (1 - t) * 0.55, started: nowMs >= r.startMs };
        }).filter((r) => r.started),
        trail: trail.map((t) => ({ x: t.x, y: t.y, alpha: 1 - (nowMs - t.t) / DESIGN.trailMs })),
        guide,
        awake,
      };
    }

    return { event, tick, get state() { return state; } };
  }

  return { DESIGN, clamp, easeInOutCubic, moveDuration, segment, displayForPoint, toLocal, visibleIn, normalizedForChosen, aspectFitRect, pointInAspectFit, labelPlacement, langOf, labelFor, createCursor, WORDS };
})();

if (typeof module !== "undefined" && module.exports) module.exports = CursorCore;
if (typeof window !== "undefined") window.CursorCore = CursorCore;
