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
  const padCanvas = document.createElement("canvas"), smallCanvas = document.createElement("canvas"), shadowCanvas = document.createElement("canvas");
  const avgCanvas = document.createElement("canvas"); avgCanvas.width = avgCanvas.height = 8;
  const avgCtx = avgCanvas.getContext("2d", { willReadFrequently: true });
  const smallCtx = smallCanvas.getContext("2d", { willReadFrequently: true });
  const shadowCtx = shadowCanvas.getContext("2d", { willReadFrequently: true });
  let shadowKey = "";
  const mix = (a, b, t) => a.map((v, i) => Math.round(v + (b[i] - v) * t));

  function rounded(g, x, y, w, h, r) {
    r = Math.min(r, w / 2, h / 2);
    g.beginPath();
    g.moveTo(x + r, y);
    g.arcTo(x + w, y, x + w, y + h, r);
    g.arcTo(x + w, y + h, x, y + h, r);
    g.arcTo(x, y + h, x, y, r);
    g.arcTo(x, y, x + w, y, r);
    g.closePath();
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

  /** Separable box blur (3 passes approximate a Gaussian) over RGBA floats; edges clamp, so no dark fringe. */
  function blurPixels(d, w, h, r, passes, tmp) {
    if (r < 1 || w < 2 || h < 2) return;
    const n = r * 2 + 1;
    for (let p = 0; p < passes; p++) {
      for (let y = 0; y < h; y++) {
        const row = y * w * 4;
        let sr = 0, sg = 0, sb = 0, sa = 0;
        for (let i = -r; i <= r; i++) {
          const o = row + Math.max(0, Math.min(w - 1, i)) * 4;
          sr += d[o]; sg += d[o + 1]; sb += d[o + 2]; sa += d[o + 3];
        }
        for (let x = 0; x < w; x++) {
          const o = row + x * 4;
          tmp[o] = sr / n; tmp[o + 1] = sg / n; tmp[o + 2] = sb / n; tmp[o + 3] = sa / n;
          const out = row + Math.max(0, x - r) * 4, inn = row + Math.min(w - 1, x + r + 1) * 4;
          sr += d[inn] - d[out]; sg += d[inn + 1] - d[out + 1]; sb += d[inn + 2] - d[out + 2]; sa += d[inn + 3] - d[out + 3];
        }
      }
      for (let x = 0; x < w; x++) {
        let sr = 0, sg = 0, sb = 0, sa = 0;
        for (let i = -r; i <= r; i++) {
          const o = (Math.max(0, Math.min(h - 1, i)) * w + x) * 4;
          sr += tmp[o]; sg += tmp[o + 1]; sb += tmp[o + 2]; sa += tmp[o + 3];
        }
        for (let y = 0; y < h; y++) {
          const o = (y * w + x) * 4;
          d[o] = sr / n; d[o + 1] = sg / n; d[o + 2] = sb / n; d[o + 3] = sa / n;
          const out = (Math.max(0, y - r) * w + x) * 4, inn = (Math.min(h - 1, y + r + 1) * w + x) * 4;
          sr += tmp[inn] - tmp[out]; sg += tmp[inn + 1] - tmp[out + 1]; sb += tmp[inn + 2] - tmp[out + 2]; sa += tmp[inn + 3] - tmp[out + 3];
        }
      }
    }
  }
  /** Saturation and brightness in one pass, like the canvas filter on the fast path. */
  function tone(d, n, sat, bright) {
    for (let i = 0; i < n; i += 4) {
      const r = d[i], g = d[i + 1], b = d[i + 2], l = 0.213 * r + 0.715 * g + 0.072 * b;
      d[i] = (l + (r - l) * sat) * bright;
      d[i + 1] = (l + (g - l) * sat) * bright;
      d[i + 2] = (l + (b - l) * sat) * bright;
    }
  }
  // Reusable float buffers so live glass (up to 30 pictures a second) does not allocate every frame.
  let work = new Float32Array(0), scratch = new Float32Array(0);
  function buffers(n) {
    if (work.length < n) { work = new Float32Array(n); scratch = new Float32Array(n); }
    return n;
  }

  /** The part of the picture behind the glass, padded with its own edge pixels.
      The picture covers the whole window, so the glass rect maps into it proportionally;
      drawing it stretched over a bigger rect (the old way) zoomed it, ~36% vertically on the pill. */
  function padded(pic, x, y, w, h, pad) {
    const pw = pic.width || innerWidth, ph = pic.height || innerHeight;
    const sx = x / innerWidth * pw, sy = y / innerHeight * ph, sw = w / innerWidth * pw, sh = h / innerHeight * ph;
    const c = padCanvas, cw = Math.max(2, Math.round(w + pad * 2)), ch = Math.max(2, Math.round(h + pad * 2));
    if (c.width !== cw || c.height !== ch) { c.width = cw; c.height = ch; }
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

  /** The behind-picture, blurred. ctx.filter where it works; otherwise a downsampled 3-pass box blur,
      which is smooth like a Gaussian instead of the blocky low-res upscale this used to draw. */
  function blurred(pic, x, y, w, h, blur) {
    if (filterOk === null) filterOk = probeFilter();
    const pad = blur * 2, full = padded(pic, x, y, w, h, pad), bright = dark ? 0.94 : 1.04;
    // Refraction: the picture is drawn a touch magnified about the
    // centre, like a lens, so edges bend instead of ending flat.
    const mag = 1.035, mx = (w + pad * 2) * (mag - 1) / 2, my = (h + pad * 2) * (mag - 1) / 2;
    const dx = x - pad - mx, dy = y - pad - my, dw = (w + pad * 2) * mag, dh = (h + pad * 2) * mag;
    if (filterOk) {
      ctx.filter = `blur(${blur}px) saturate(1.35) brightness(${bright})`;
      ctx.drawImage(full, dx, dy, dw, dh);
      ctx.filter = "none";
      return;
    }
    const down = 3, sw = Math.max(2, Math.round(full.width / down)), sh = Math.max(2, Math.round(full.height / down));
    if (smallCanvas.width !== sw || smallCanvas.height !== sh) { smallCanvas.width = sw; smallCanvas.height = sh; }
    smallCtx.imageSmoothingEnabled = true; smallCtx.imageSmoothingQuality = "high";
    smallCtx.drawImage(full, 0, 0, sw, sh);
    const img = smallCtx.getImageData(0, 0, sw, sh), n = buffers(img.data.length);
    for (let i = 0; i < n; i++) work[i] = img.data[i];
    blurPixels(work, sw, sh, Math.max(1, Math.round(blur / down)), 3, scratch);
    tone(work, n, 1.35, bright);
    for (let i = 0; i < n; i++) img.data[i] = work[i];
    smallCtx.putImageData(img, 0, 0);
    ctx.imageSmoothingEnabled = true; ctx.imageSmoothingQuality = "high";
    ctx.drawImage(smallCanvas, dx, dy, dw, dh);
  }

  /** A smooth drop shadow, blurred once and cached; it reaches zero inside the window margin,
      so the window edge can never clip it into a hard grey band. */
  function shadow(w, h, x, y, gw, gh) {
    const key = `${w}x${h}:${x},${y},${gw},${gh}:${radius}:${dark}`;
    if (key === shadowKey) return shadowCanvas;
    shadowCanvas.width = w; shadowCanvas.height = h;
    shadowCtx.clearRect(0, 0, w, h);
    shadowCtx.fillStyle = dark ? "rgba(0,0,0,0.55)" : "rgba(15,18,26,0.34)";
    rounded(shadowCtx, x, y + 3, gw, gh, radius);
    shadowCtx.fill();
    const img = shadowCtx.getImageData(0, 0, w, h), n = buffers(img.data.length);
    for (let i = 0; i < n; i++) work[i] = img.data[i];
    blurPixels(work, w, h, 4, 3, scratch); // support 12px, plus the 3px drop, stays inside the 18px margin
    for (let i = 0; i < n; i++) img.data[i] = work[i];
    shadowCtx.putImageData(img, 0, 0);
    shadowKey = key;
    return shadowCanvas;
  }

  function paint() {
    if (!ctx || !picture) return;
    const k = Math.min(devicePixelRatio || 1, 3), w = innerWidth, h = innerHeight;
    if (canvas.width !== Math.round(w * k) || canvas.height !== Math.round(h * k)) {
      canvas.width = Math.round(w * k);
      canvas.height = Math.round(h * k);
    }
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, canvas.width, canvas.height); // whole backing store, even at fractional scale factors
    ctx.restore();
    ctx.setTransform(k, 0, 0, k, 0, 0);
    if (w - margin * 2 <= 0 || h - margin * 2 <= 0) return;
    // Snap the glass shape to the device pixel grid so its straight edges and rim stay crisp at 1.25x/1.5x too.
    const snap = (v) => Math.round(v * k) / k;
    const x = snap(margin), y = snap(margin), gw = snap(w - margin) - x, gh = snap(h - margin) - y;
    if (margin > 0) ctx.drawImage(shadow(w, h, x, y, gw, gh), 0, 0, w, h);
    ctx.save();
    rounded(ctx, x, y, gw, gh, radius);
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
    // lit rim: bright where light catches (top-left), fading round; one whole
    // number of device pixels and clipped to the shape so corners never bleed
    const rim = ctx.createLinearGradient(x, y, x + gw, y + gh);
    rim.addColorStop(0, dark ? "rgba(255,255,255,0.55)" : "rgba(255,255,255,0.95)");
    rim.addColorStop(0.45, dark ? "rgba(255,255,255,0.16)" : "rgba(255,255,255,0.45)");
    rim.addColorStop(1, dark ? "rgba(255,255,255,0.30)" : "rgba(255,255,255,0.65)");
    const lw = Math.max(1, Math.round(k)) / k, half = lw / 2;
    ctx.save();
    rounded(ctx, x, y, gw, gh, radius);
    ctx.clip();
    rounded(ctx, x + half, y + half, gw - lw, gh - lw, Math.max(0, radius - half));
    ctx.strokeStyle = rim;
    ctx.lineWidth = lw;
    ctx.stroke();
    ctx.restore();
  }

  /** picture: what is behind the whole window. The words turn light or dark to stay readable on it.
      Live pictures arrive up to 30x a second: tint/luminance are smoothed
      and paints coalesced, so video behind reads as moving glass, not flicker. */
  function behind(pic) {
    if (!ctx) { pending = pic; return; } // Rust can send a picture before ready() resolves; keep it, do not drop it
    avgCtx.drawImage(pic, 0, 0, 8, 8);
    const d = avgCtx.getImageData(0, 0, 8, 8).data;
    let l = 0, r = 0, g = 0, b = 0;
    const ls = [];
    for (let i = 0; i < d.length; i += 4) {
      const v = 0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2];
      ls.push(v); l += v / 64; r += d[i] / 64; g += d[i + 1] / 64; b += d[i + 2] / 64;
    }
    const sd = Math.sqrt(ls.reduce((a, v) => a + (v - l) * (v - l), 0) / 64);
    // The first real picture decides the tint outright; later ones glide so video does not flicker.
    const a = avg === null ? 1 : 0.35;
    avg = avg === null ? [r, g, b] : avg.map((v, i) => v + ([r, g, b][i] - v) * a);
    lum = lum === null ? l : lum + (l - lum) * a;
    spread += (sd - spread) * a;
    const next = lum < (dark ? 155 : 138) ? 1 : 0;
    if (next !== dark) { dark = next; shadowKey = ""; }
    document.documentElement.style.colorScheme = dark ? "dark" : "light";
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
