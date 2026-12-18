"use strict";
// Liquid glass for Windows and Linux: the picture behind the window, really blurred, with a tint and a lit rim.
// Drawn with a plain 2D canvas: WebGL2 in WebKitGTK on NVIDIA/Xwayland presents as fully transparent
// (the pill showed no background at all), while 2D canvas composites reliably in a transparent window.
// (On the Mac the window is Apple's own Liquid Glass, so this stays off.)
const Glass = (() => {
  let canvas, ctx, radius = 26, margin = 0, dark = 0, picture = null, filterOk = null, pending = null;
  // Live glass: pictures now arrive up to 30x a second while content
  // moves behind the window. Paints are coalesced to animation frames,
  // canvases are reused, and tint/luminance are smoothed (EMA) so a
  // video behind does not make the words flicker light/dark.
  let avg = null, lum = null, spread = 0, queued = false;
  const padCanvas = document.createElement("canvas"), smallCanvas = document.createElement("canvas");
  const mix = (a, b, t) => a.map((v, i) => Math.round(v + (b[i] - v) * t));

  function rounded(x, y, w, h, r) {
    r = Math.min(r, w / 2, h / 2);
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }

  /** Does ctx.filter really blur here? Some WebKitGTK builds accept the string and paint unfiltered,
      so probe with pixels: a black/white edge must come back grey in the middle. */
  function probeFilter() {
    try {
      const src = document.createElement("canvas"); src.width = 32; src.height = 8;
      const a = src.getContext("2d"); a.fillStyle = "#000"; a.fillRect(0, 0, 16, 8); a.fillStyle = "#fff"; a.fillRect(16, 0, 16, 8);
      const dst = document.createElement("canvas"); dst.width = 32; dst.height = 8;
      const b = dst.getContext("2d", { willReadFrequently: true });
      b.filter = "blur(3px)";
      if (b.filter === "none" || b.filter === "") return false;
      b.drawImage(src, 0, 0);
      const mid = b.getImageData(15, 4, 2, 1).data; // the two pixels straddling the edge
      return mid[0] > 24 && mid[4] < 231; // both pulled towards grey only if the blur ran
    } catch { return false; }
  }

  /** The part of the picture behind the glass, padded with its own edge pixels.
      The picture covers the whole window, so the glass rect maps into it proportionally;
      drawing it stretched over a bigger rect (the old way) zoomed it, ~36% vertically on the pill. */
  function padded(pic, x, y, w, h, pad) {
    const pw = pic.width || innerWidth, ph = pic.height || innerHeight;
    const sx = x / innerWidth * pw, sy = y / innerHeight * ph, sw = w / innerWidth * pw, sh = h / innerHeight * ph;
    const c = padCanvas;
    c.width = Math.max(2, Math.round(w + pad * 2)); c.height = Math.max(2, Math.round(h + pad * 2));
    const a = c.getContext("2d");
    a.imageSmoothingEnabled = true; a.imageSmoothingQuality = "high";
    const edge = (dx, dy, dw, dh, ex, ey, ew, eh) => a.drawImage(pic, ex, ey, Math.max(ew, 0.01), Math.max(eh, 0.01), dx, dy, dw, dh);
    edge(pad, pad, w, h, sx, sy, sw, sh);                                   // the glass area itself, unzoomed
    edge(0, pad, pad, h, sx, sy, 1, sh); edge(pad + w, pad, pad, h, sx + sw - 1, sy, 1, sh); // left / right smear
    edge(pad, 0, w, pad, sx, sy, sw, 1); edge(pad, pad + h, w, pad, sx, sy + sh - 1, sw, 1); // top / bottom smear
    edge(0, 0, pad, pad, sx, sy, 1, 1); edge(pad + w, 0, pad, pad, sx + sw - 1, sy, 1, 1);
    edge(0, pad + h, pad, pad, sx, sy + sh - 1, 1, 1); edge(pad + w, pad + h, pad, pad, sx + sw - 1, sy + sh - 1, 1, 1);
    return c;
  }

  /** The behind-picture, blurred. ctx.filter where it works; a downscale/upscale blur where it does not. */
  function blurred(pic, x, y, w, h, blur) {
    if (filterOk === null) filterOk = probeFilter();
    const pad = blur * 2, full = padded(pic, x, y, w, h, pad);
    // Refraction: the picture is drawn a touch magnified about the
    // centre, like a lens, so edges bend instead of ending flat.
    const mag = 1.035, mx = (w + pad * 2) * (mag - 1) / 2, my = (h + pad * 2) * (mag - 1) / 2;
    if (filterOk) {
      const bright = lum === null ? (dark ? 0.94 : 1.03) : Math.min(1.06, Math.max(0.9, 1.1 - lum / 900));
      ctx.filter = `blur(${blur}px) saturate(1.35) brightness(${bright.toFixed(3)})`;
      ctx.drawImage(full, x - pad - mx, y - pad - my, (w + pad * 2) * mag, (h + pad * 2) * mag);
      ctx.filter = "none";
      return;
    }
    const small = smallCanvas;
    small.width = Math.max(2, Math.round(full.width / 14));
    small.height = Math.max(2, Math.round(full.height / 14));
    const sx = small.getContext("2d");
    sx.imageSmoothingEnabled = true;
    sx.drawImage(full, 0, 0, small.width, small.height);
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    for (let i = 0; i < 3; i++) ctx.drawImage(small, x - pad - mx, y - pad - my, (w + pad * 2) * mag, (h + pad * 2) * mag);
  }

  function paint() {
    if (!ctx || !picture) return;
    const k = Math.min(devicePixelRatio || 1, 3), w = innerWidth, h = innerHeight;
    if (canvas.width !== Math.round(w * k) || canvas.height !== Math.round(h * k)) {
      canvas.width = Math.round(w * k);
      canvas.height = Math.round(h * k);
    }
    ctx.setTransform(k, 0, 0, k, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const x = margin, y = margin, gw = w - margin * 2, gh = h - margin * 2;
    if (gw <= 0 || gh <= 0) return;
    if (margin > 0) {
      ctx.save();
      ctx.shadowColor = "rgba(0,0,0,0.14)";
      ctx.shadowBlur = margin * 1.5;
      ctx.shadowOffsetY = 4;
      rounded(x, y, gw, gh, radius);
      ctx.fillStyle = dark ? "rgba(16,17,22,0.24)" : "rgba(240,242,246,0.24)";
      ctx.fill();
      ctx.restore();
    }
    ctx.save();
    rounded(x, y, gw, gh, radius);
    ctx.clip();
    blurred(picture, x, y, gw, gh, 21);
    // Tint adapts to what is behind: its own average colour, pulled
    // towards white/black for contrast, frostier when the picture
    // behind is busy (high spread) so words stay readable on video.
    const tint = avg ? mix(avg, dark ? [17, 18, 24] : [255, 255, 255], 0.58) : (dark ? [17, 18, 24] : [255, 255, 255]);
    // Real see-through liquid glass: the blurred desktop shows through;
    // only a light adaptive tint keeps the words readable (a little more
    // frost only when the content behind is busy/high contrast).
    const alpha = Math.min(0.52, Math.max(0.30, 0.34 + spread / 480));
    ctx.fillStyle = `rgba(${tint[0]},${tint[1]},${tint[2]},${alpha.toFixed(3)})`;
    ctx.fillRect(x, y, gw, gh);
    const sheen = ctx.createLinearGradient(0, y, 0, y + gh);
    sheen.addColorStop(0, dark ? "rgba(255,255,255,0.08)" : "rgba(255,255,255,0.20)");
    sheen.addColorStop(0.45, "rgba(255,255,255,0)");
    sheen.addColorStop(1, dark ? "rgba(0,0,0,0.16)" : "rgba(0,0,0,0.05)");
    ctx.fillStyle = sheen;
    ctx.fillRect(x, y, gw, gh);
    // specular streak along the top edge, like light on a droplet
    const streak = ctx.createRadialGradient(x + gw * 0.28, y - gh * 0.25, 0, x + gw * 0.28, y - gh * 0.25, gw * 0.55);
    streak.addColorStop(0, dark ? "rgba(255,255,255,0.16)" : "rgba(255,255,255,0.34)");
    streak.addColorStop(1, "rgba(255,255,255,0)");
    ctx.fillStyle = streak;
    ctx.fillRect(x, y, gw, gh);
    ctx.restore();
    // lit rim: bright where light catches (top-left), fading round
    const rim = ctx.createLinearGradient(x, y, x + gw, y + gh);
    rim.addColorStop(0, dark ? "rgba(255,255,255,0.55)" : "rgba(255,255,255,0.95)");
    rim.addColorStop(0.45, dark ? "rgba(255,255,255,0.16)" : "rgba(255,255,255,0.45)");
    rim.addColorStop(1, dark ? "rgba(255,255,255,0.30)" : "rgba(255,255,255,0.65)");
    rounded(x + 0.5, y + 0.5, gw - 1, gh - 1, radius);
    ctx.strokeStyle = rim;
    ctx.lineWidth = 1;
    ctx.stroke();
  }

  /** picture: what is behind the whole window. The words turn light or dark to stay readable on it.
      Live pictures arrive up to 30x a second: tint/luminance are smoothed
      and paints coalesced, so video behind reads as moving glass, not flicker. */
  function behind(pic) {
    if (!ctx) { pending = pic; return; } // Rust can send a picture before ready() resolves; keep it, do not drop it
    const s = document.createElement("canvas");
    s.width = s.height = 8;
    const x = s.getContext("2d", { willReadFrequently: true });
    x.drawImage(pic, 0, 0, 8, 8);
    const d = x.getImageData(0, 0, 8, 8).data;
    let l = 0, r = 0, g = 0, b = 0;
    const ls = [];
    for (let i = 0; i < d.length; i += 4) {
      const v = 0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2];
      ls.push(v); l += v / 64; r += d[i] / 64; g += d[i + 1] / 64; b += d[i + 2] / 64;
    }
    const sd = Math.sqrt(ls.reduce((a, v) => a + (v - l) * (v - l), 0) / 64);
    const a = avg === null ? 1 : 0.35;
    avg = avg === null ? [r, g, b] : avg.map((v, i) => v + ([r, g, b][i] - v) * a);
    lum = lum === null ? l : lum + (l - lum) * a;
    spread = spread + (sd - spread) * a;
    const next = lum < (dark ? 155 : 138) ? 1 : 0;
    if (next !== dark) {
      dark = next;
      document.documentElement.style.colorScheme = dark ? "dark" : "light";
    }
    picture = pic;
    if (!queued) {
      queued = true;
      requestAnimationFrame(() => { queued = false; paint(); });
    }
  }

  /** Until a picture comes: frosted glass over soft light. */
  function calm() {
    const c = document.createElement("canvas");
    c.width = 96; c.height = 32;
    const x = c.getContext("2d"), night = matchMedia("(prefers-color-scheme: dark)").matches, g = x.createLinearGradient(0, 0, 96, 32);
    (night ? ["#39435c", "#22262f", "#3f3a55"] : ["#cfe0f7", "#f4f6fa", "#e3dcf3"]).forEach((col, i) => g.addColorStop(i / 2, col));
    x.fillStyle = g;
    x.fillRect(0, 0, 96, 32);
    behind(c);
  }

  /** Turns the page into liquid glass. Afterwards Rust (or the demo page) sends pictures. */
  function use(opts = {}) {
    if (ctx) return true;
    ({ radius = 26, margin = 0 } = opts);
    canvas = document.createElement("canvas");
    canvas.id = "glass";
    canvas.setAttribute("aria-hidden", "true");
    document.body.prepend(canvas);
    ctx = canvas.getContext("2d");
    const ok = !!ctx;
    document.documentElement.classList.add(ok ? "liquid" : "flat");
    if (ok) {
      addEventListener("resize", paint);
      if (pending) { const pic = pending; pending = null; behind(pic); } else calm();
      requestAnimationFrame(paint);
    } else {
      canvas.remove();
    }
    return ok;
  }
  return { use, behind, paint };
})();
