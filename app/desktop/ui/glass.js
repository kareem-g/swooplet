"use strict";
// Liquid glass for Windows and Linux: the picture behind the window, really blurred, with a tint and a lit rim.
// Drawn with a plain 2D canvas: WebGL2 in WebKitGTK on NVIDIA/Xwayland presents as fully transparent
// (the pill showed no background at all), while 2D canvas composites reliably in a transparent window.
// (On the Mac the window is Apple's own Liquid Glass, so this stays off.)
const Glass = (() => {
  let canvas, ctx, radius = 26, margin = 0, dark = 0, picture = null, filterOk = null;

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

  /** The behind-picture, blurred. ctx.filter where it works; a downscale/upscale blur where it does not. */
  function blurred(pic, x, y, w, h, blur) {
    if (filterOk === null) {
      ctx.filter = "blur(2px)";
      filterOk = ctx.filter !== "none" && ctx.filter !== "";
      ctx.filter = "none";
    }
    if (filterOk) {
      ctx.filter = `blur(${blur}px) saturate(1.45) brightness(${dark ? 0.94 : 1.03})`;
      ctx.drawImage(pic, x - blur * 2, y - blur * 2, w + blur * 4, h + blur * 4);
      ctx.filter = "none";
      return;
    }
    const small = document.createElement("canvas");
    small.width = Math.max(2, Math.round(w / 14));
    small.height = Math.max(2, Math.round(h / 14));
    const sx = small.getContext("2d");
    sx.imageSmoothingEnabled = true;
    sx.drawImage(pic, 0, 0, small.width, small.height);
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    for (let i = 0; i < 3; i++) ctx.drawImage(small, x - blur, y - blur, w + blur * 2, h + blur * 2);
  }

  function paint() {
    if (!ctx || !picture) return;
    const k = Math.min(devicePixelRatio || 1, 2), w = innerWidth, h = innerHeight;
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
      ctx.shadowColor = "rgba(0,0,0,0.38)";
      ctx.shadowBlur = margin * 1.1;
      ctx.shadowOffsetY = 6;
      rounded(x, y, gw, gh, radius);
      ctx.fillStyle = dark ? "rgba(16,17,22,0.9)" : "rgba(240,242,246,0.9)";
      ctx.fill();
      ctx.restore();
    }
    ctx.save();
    rounded(x, y, gw, gh, radius);
    ctx.clip();
    blurred(picture, x, y, gw, gh, 17);
    ctx.fillStyle = dark ? "rgba(17,18,24,0.44)" : "rgba(255,255,255,0.44)";
    ctx.fillRect(x, y, gw, gh);
    const sheen = ctx.createLinearGradient(0, y, 0, y + gh);
    sheen.addColorStop(0, dark ? "rgba(255,255,255,0.10)" : "rgba(255,255,255,0.28)");
    sheen.addColorStop(0.45, "rgba(255,255,255,0)");
    sheen.addColorStop(1, dark ? "rgba(0,0,0,0.16)" : "rgba(0,0,0,0.05)");
    ctx.fillStyle = sheen;
    ctx.fillRect(x, y, gw, gh);
    ctx.restore();
    rounded(x + 0.5, y + 0.5, gw - 1, gh - 1, radius);
    ctx.strokeStyle = dark ? "rgba(255,255,255,0.28)" : "rgba(255,255,255,0.75)";
    ctx.lineWidth = 1;
    ctx.stroke();
    rounded(x + 1.5, y + 1.5, gw - 3, gh - 3, Math.max(0, radius - 1));
    ctx.strokeStyle = dark ? "rgba(0,0,0,0.25)" : "rgba(0,0,0,0.08)";
    ctx.stroke();
  }

  /** picture: what is behind the whole window. The words turn light or dark to stay readable on it. */
  function behind(pic) {
    if (!ctx) return;
    const s = document.createElement("canvas");
    s.width = s.height = 8;
    const x = s.getContext("2d", { willReadFrequently: true });
    x.drawImage(pic, 0, 0, 8, 8);
    const d = x.getImageData(0, 0, 8, 8).data;
    let l = 0;
    for (let i = 0; i < d.length; i += 4) l += (0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2]) / 64;
    dark = l < (dark ? 155 : 138) ? 1 : 0;
    document.documentElement.style.colorScheme = dark ? "dark" : "light";
    picture = pic;
    paint();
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
      calm();
      requestAnimationFrame(paint);
    } else {
      canvas.remove();
    }
    return ok;
  }
  return { use, behind, paint };
})();
