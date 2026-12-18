"use strict";
// Draws on top of the screen: arrows, circles, boxes, words, and the person's own pen. Clicks go through this window, except while the pen is on.
const T = window.__TAURI__, svg = document.getElementById("draw"), NS = "http://www.w3.org/2000/svg";
const COLORS = { blue: "#0a84ff", red: "#ff3b30", green: "#30d158", yellow: "#ffd60a", orange: "#ff9f0a", pink: "#ff375f", purple: "#bf5af2", white: "#ffffff", black: "#1c1c1e", gray: "#98989d" };
const layer = () => svg.appendChild(document.createElementNS(NS, "g")), shapes = layer(), ink = layer();
const add = (to, name, at) => { const e = document.createElementNS(NS, name); for (const k in at) e.setAttribute(k, at[k]); to.append(e); return e; };
let old = new Set();

/** marks: [{x, y, w, h, label, shape, color}] in points of this screen. An empty list clears everything. */
function draw(marks) {
  shapes.replaceChildren(); document.querySelectorAll(".tag, .words").forEach((t) => t.remove()); if (!marks.length) { ink.replaceChildren(); old = new Set(); return; }
  const seen = new Set();
  for (const m of marks) {
    const key = JSON.stringify(m), fresh = !old.has(key), g = add(shapes, "g", { class: fresh ? "new" : "", style: `--c:${COLORS[m.color] || COLORS.blue}` }); seen.add(key);
    const line = (d, late = 0) => add(g, "path", { class: "line", d, pathLength: 1, style: `--late:${late}s` });
    const small = m.w < 1, pad = 8, w = small ? 64 : Math.max(44, m.w + 2 * pad), h = small ? 64 : Math.max(44, m.h + 2 * pad), cx = m.x + m.w / 2, cy = m.y + m.h / 2, x = cx - w / 2, y = cy - h / 2;
    // the arrow comes from the side with the most room
    const dx = cx > innerWidth / 2 ? -1 : 1, dy = cy > innerHeight / 2 ? -1 : 1;
    const arrow = (gap, long) => { const tx = cx + dx * Math.min(m.w / 2, 60) * 0.7, ty = cy + dy * (m.h / 2 + gap), fx = tx + dx * long, fy = ty + dy * long; line(`M${fx} ${fy}Q${tx + dx * long * 0.12} ${fy} ${tx} ${ty}`); line(`M${tx - 15} ${ty + dy * 17}L${tx} ${ty}L${tx + 17} ${ty + dy * 14}`, 0.3); return [fx, fy]; };
    let end = [cx, y - 14];
    if (m.shape === "point") { add(g, "rect", { class: "line ring", x, y, width: w, height: h, rx: Math.min(22, h / 2), pathLength: 1 }); end = arrow(18, 90); }
    else if (m.shape === "arrow") end = arrow(small ? 6 : 10, 120);
    else if (m.shape === "circle") { const a = w * 0.6, b = h * 0.64; line(`M${cx - a * 0.5} ${cy - b * 0.92}C${cx + a * 0.75} ${cy - b * 1.35} ${cx + a * 1.3} ${cy + b * 0.7} ${cx + a * 0.1} ${cy + b}C${cx - a * 1.2} ${cy + b * 1.15} ${cx - a * 1.25} ${cy - b * 0.75} ${cx + a * 0.15} ${cy - b * 1.05}`); }
    else if (m.shape === "box") add(g, "rect", { class: "line", x, y, width: w, height: h, rx: 10, pathLength: 1 });
    else if (m.shape === "underline") line(`M${x + 4} ${y + h - 2}Q${cx} ${y + h + 5} ${x + w - 4} ${y + h - 3}`);
    else if (m.shape === "cross") { line(`M${x} ${y}L${x + w} ${y + h}`); line(`M${x + w} ${y}L${x} ${y + h}`, 0.2); }
    else if (m.shape === "check") line(`M${cx - 24} ${cy + 2}L${cx - 7} ${cy + 20}L${cx + 27} ${cy - 22}`);
    else if (m.shape === "star") line(Array.from({ length: 11 }, (_, i) => { const a = (i * Math.PI) / 5 - Math.PI / 2, r = i % 2 ? 14 : 34; return `${i ? "L" : "M"}${(cx + r * Math.cos(a)).toFixed(1)} ${(cy + r * Math.sin(a)).toFixed(1)}`; }).join("") + "Z");
    else if (m.shape === "triangle") { const r = small ? 34 : Math.max(26, Math.min(w, h) * 0.52); line(`M${cx} ${cy - r}L${cx + r * 0.92} ${cy + r * 0.72}L${cx - r * 0.92} ${cy + r * 0.72}Z`); }
    else if (m.shape === "diamond") { const r = small ? 34 : Math.max(26, Math.min(w, h) * 0.55); line(`M${cx} ${cy - r}L${cx + r} ${cy}L${cx} ${cy + r}L${cx - r} ${cy}Z`); }
    else if (m.shape === "heart") { const r = small ? 30 : Math.max(24, Math.min(w, h) * 0.48); line(`M${cx} ${cy + r * 0.85}C${cx - r * 1.55} ${cy - r * 0.35} ${cx - r * 0.55} ${cy - r * 1.35} ${cx} ${cy - r * 0.42}C${cx + r * 0.55} ${cy - r * 1.35} ${cx + r * 1.55} ${cy - r * 0.35} ${cx} ${cy + r * 0.85}Z`); }
    else if (m.shape === "smile") { const r = small ? 32 : Math.max(24, Math.min(w, h) * 0.50); line(`M${cx - r} ${cy}A${r} ${r} 0 1 0 ${cx + r} ${cy}A${r} ${r} 0 1 0 ${cx - r} ${cy}Z`); line(`M${cx - r * 0.34} ${cy - r * 0.2}L${cx - r * 0.34} ${cy - r * 0.08}M${cx + r * 0.34} ${cy - r * 0.2}L${cx + r * 0.34} ${cy - r * 0.08}`, 0.25); line(`M${cx - r * 0.52} ${cy + r * 0.22}Q${cx} ${cy + r * 0.72} ${cx + r * 0.52} ${cy + r * 0.22}`, 0.35); }
    else if (m.shape === "plus") { const r = small ? 32 : Math.max(22, Math.min(w, h) * 0.46); line(`M${cx} ${cy - r}L${cx} ${cy + r}`); line(`M${cx - r} ${cy}L${cx + r} ${cy}`, 0.2); }
    if (!m.label) continue;
    const t = Object.assign(document.createElement("div"), { className: (m.shape === "text" ? "words" : "tag") + (fresh ? " new" : ""), textContent: m.label }); t.style.setProperty("--c", COLORS[m.color] || COLORS.blue); document.body.append(t);
    const [ax, ay] = m.shape === "text" ? [cx, small ? cy : cy + dy * (m.h / 2 + 30)] : [end[0], end[1] + dy * 18];
    t.style.left = `${Math.max(8, Math.min(innerWidth - t.offsetWidth - 8, ax - t.offsetWidth / 2))}px`; t.style.top = `${Math.max(8, Math.min(innerHeight - t.offsetHeight - 8, ay - t.offsetHeight / 2))}px`;
  }
  old = seen;
}

// ---------- the person's own pen ----------
let pen = false, path = null, points = [];
function penOn(on) { pen = on; document.documentElement.classList.toggle("pen", on); if (!on && T) T.core.invoke("pen_done", { drawn: ink.childElementCount > 0 }); }
const smooth = (p) => p.length < 3 ? `M${p[0]}L${p.at(-1)}` : `M${p[0]}` + p.slice(1, -1).map((q, i) => `Q${q} ${(q[0] + p[i + 2][0]) / 2} ${(q[1] + p[i + 2][1]) / 2}`).join("");
addEventListener("pointerdown", (e) => { if (!pen || e.button) return; document.body.setPointerCapture(e.pointerId); points = [[e.clientX, e.clientY]]; path = add(ink, "path", { class: "ink", d: `M${points[0]}L${points[0]}`, style: `--c:${COLORS.red}` }); });
addEventListener("pointermove", (e) => { if (!path) return; for (const q of e.getCoalescedEvents?.() || [e]) points.push([q.clientX, q.clientY]); path.setAttribute("d", smooth(points)); });
addEventListener("pointerup", () => (path = null));
addEventListener("keydown", (e) => { if (!pen) return; if (e.key === "Escape" || e.key === "Enter") penOn(false); else if (e.key === "z" && (e.metaKey || e.ctrlKey)) ink.lastChild?.remove(); });

if (T) { 
  // a window that is still hidden paints nothing, and the first time macOS then shows it empty: draw again as soon as it can be seen
  let last = [], unseen = false;
  const seen = () => requestAnimationFrame(() => requestAnimationFrame(() => T.core.invoke("drawn", { count: last.length })));
  const now = (marks) => { last = marks; unseen = document.hidden && marks.length > 0; draw(marks); if (!unseen) seen(); };
  addEventListener("visibilitychange", () => { if (document.hidden || !unseen) return; old = new Set(); now(last); });
  T.event.listen("draw", (e) => now(e.payload)); T.event.listen("pen", () => penOn(true)); T.core.invoke("ready"); }
else {
  const w = innerWidth, h = innerHeight;
  draw([{ shape: "arrow", x: 120, y: 80, w: 90, h: 30, label: "", color: "red" }, { shape: "circle", x: 420, y: 80, w: 120, h: 32, label: "", color: "blue" }, { shape: "box", x: 700, y: 80, w: 160, h: 40, label: "", color: "green" }, { shape: "point", x: 160, y: 330, w: 110, h: 32, label: "Save", color: "blue" }, { shape: "text", x: w / 2, y: h * 0.5, w: 0, h: 0, label: "Click here first", color: "orange" },
    { shape: "star", x: 700, y: 330, w: 0, h: 0, label: "", color: "yellow" }, { shape: "check", x: 800, y: 330, w: 0, h: 0, label: "", color: "green" }, { shape: "cross", x: 880, y: 310, w: 40, h: 40, label: "", color: "red" }, { shape: "underline", x: 420, y: 560, w: 200, h: 24, label: "", color: "pink" }, { shape: "arrow", x: w - 120, y: h - 90, w: 0, h: 0, label: "", color: "purple" },
    { shape: "heart", x: 220, y: 330, w: 0, h: 0, label: "", color: "pink" }, { shape: "triangle", x: 300, y: 330, w: 0, h: 0, label: "", color: "orange" }, { shape: "diamond", x: 380, y: 330, w: 0, h: 0, label: "", color: "purple" }, { shape: "smile", x: 460, y: 330, w: 0, h: 0, label: "", color: "yellow" }, { shape: "plus", x: 540, y: 330, w: 0, h: 0, label: "", color: "green" }]); penOn(true);
}
