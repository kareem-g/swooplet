"use strict";
// Liquid glass for Windows and Linux, drawn on the graphics chip: bends, splits and blurs what is behind the window.
// (On the Mac the window is Apple's own Liquid Glass, so this stays off.)
const Glass = (() => {
  const VERT = `#version 300 es
in vec2 at; void main() { gl_Position = vec4(at, 0., 1.); }`;
  const FRAG = `#version 300 es
precision highp float;
uniform sampler2D back; uniform vec2 size; uniform float radius, margin, dpr, dark; out vec4 o;
float box(vec2 p, vec2 b, float r) { vec2 q = abs(p) - b + r; return length(max(q, 0.)) + min(max(q.x, q.y), 0.) - r; }
vec3 soft(vec2 p, float wide) {                    // a smooth blur: rings of samples on a smaller copy of the picture
  float lod = log2(max(1., wide * dpr * .30)); vec3 c = textureLod(back, p / size, lod).rgb; float n = 1.;
  for (int i = 0; i < 40; i++) { float q = (float(i) + .5) / 40., a = float(i) * 2.399963, r = wide * 1.5 * sqrt(q), g = exp(-2. * q); c += g * textureLod(back, (p + r * vec2(cos(a), sin(a))) / size, lod).rgb; n += g; }
  return c / n;
}
void main() {
  vec2 px = gl_FragCoord.xy / dpr; px.y = size.y - px.y;
  vec2 mid = size * .5, half_ = mid - margin, p = px - mid, e = vec2(.5, 0.);
  float d = box(p, half_, radius);
  float shade = .30 * exp(-pow(max(box(p - vec2(0., 5.), half_, radius), 0.) / 9., 2.));
  if (d > 1.) { o = vec4(0., 0., 0., shade * smoothstep(0., 8., margin)); return; }
  vec2 n = normalize(vec2(box(p + e.xy, half_, radius) - box(p - e.xy, half_, radius), box(p + e.yx, half_, radius) - box(p - e.yx, half_, radius)) + 1e-5);
  float bevel = min(17., half_.y * .72), t = clamp(1. + d / bevel, 0., 1.), lens = 1. - sqrt(max(0., 1. - t * t));
  vec2 bend = -n * lens * 34.; float wide = mix(7., 1.2, smoothstep(.15, .95, t));
  vec3 c = vec3(soft(px + bend * .90, wide).r, soft(px + bend, wide).g, soft(px + bend * 1.10, wide).b);    // colours split at the rim
  c = mix(vec3(dot(c, vec3(.299, .587, .114))), c, 1.35);
  c = mix(c, dark > .5 ? vec3(.07, .075, .09) : vec3(1.), dark > .5 ? mix(.46, .16, t * t) : mix(.50, .14, t * t));      // keeps words readable, clear at the rim
  float rim = smoothstep(1.7, .2, -d), lit = pow(abs(dot(n, normalize(vec2(-.55, -.84)))), 3.);
  c += rim * (.16 + .80 * lit) + .10 * lens * lit; c -= .10 * smoothstep(.55, 1., t) * (1. - lit) * (1. - rim);
  float a = smoothstep(.6, -.6, d);
  o = vec4(clamp(c, 0., 1.) * a, a + (1. - a) * shade);
}`;
  let gl, canvas, uni = {}, radius = 26, margin = 0, dark = 0, has = false;
  function start(c, opts = {}) {
    canvas = c; ({ radius = 26, margin = 0 } = opts);
    gl = canvas.getContext("webgl2", { premultipliedAlpha: true, alpha: true, antialias: false, powerPreference: "low-power" }); if (!gl) return false;
    const prog = gl.createProgram();
    for (const [kind, text] of [[gl.VERTEX_SHADER, VERT], [gl.FRAGMENT_SHADER, FRAG]]) { const s = gl.createShader(kind); gl.shaderSource(s, text); gl.compileShader(s); if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) { console.error(gl.getShaderInfoLog(s)); return false; } gl.attachShader(prog, s); }
    gl.linkProgram(prog); gl.useProgram(prog);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer()); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const at = gl.getAttribLocation(prog, "at"); gl.enableVertexAttribArray(at); gl.vertexAttribPointer(at, 2, gl.FLOAT, false, 0, 0);
    for (const u of ["size", "radius", "margin", "dpr", "dark"]) uni[u] = gl.getUniformLocation(prog, u);
    gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
    for (const [k, v] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.MIRRORED_REPEAT], [gl.TEXTURE_WRAP_T, gl.MIRRORED_REPEAT]]) gl.texParameteri(gl.TEXTURE_2D, k, v);
    addEventListener("resize", paint); return true;
  }
  /** picture: what is behind the whole window. The words turn light or dark to stay readable on it. */
  function behind(picture) {
    if (!gl) return;
    const s = document.createElement("canvas"); s.width = s.height = 8; const x = s.getContext("2d", { willReadFrequently: true }); x.drawImage(picture, 0, 0, 8, 8);
    const d = x.getImageData(0, 0, 8, 8).data; let l = 0; for (let i = 0; i < d.length; i += 4) l += (0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2]) / 64;
    dark = l < (dark ? 155 : 138) ? 1 : 0; document.documentElement.style.colorScheme = dark ? "dark" : "light";
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, picture); gl.generateMipmap(gl.TEXTURE_2D); has = true; paint();
  }
  function paint() {
    if (!has) return; const k = devicePixelRatio || 1, w = innerWidth, h = innerHeight; canvas.width = w * k; canvas.height = h * k; gl.viewport(0, 0, w * k, h * k);
    gl.uniform2f(uni.size, w, h); gl.uniform1f(uni.radius, Math.min(radius, (h - 2 * margin) / 2)); gl.uniform1f(uni.margin, margin); gl.uniform1f(uni.dpr, k); gl.uniform1f(uni.dark, dark); gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
  /** Until a picture comes (Wayland never gives one): frosted glass over soft light. */
  function calm() {
    const c = document.createElement("canvas"); c.width = 96; c.height = 32; const x = c.getContext("2d"), night = matchMedia("(prefers-color-scheme: dark)").matches, g = x.createLinearGradient(0, 0, 96, 32);
    (night ? ["#39435c", "#22262f", "#3f3a55"] : ["#cfe0f7", "#f4f6fa", "#e3dcf3"]).forEach((k, i) => g.addColorStop(i / 2, k)); x.fillStyle = g; x.fillRect(0, 0, 96, 32); behind(c);
  }
  /** Turns the page into liquid glass. Afterwards Rust (or the demo page) sends pictures. */
  function use(opts) { const c = document.createElement("canvas"); c.id = "glass"; c.setAttribute("aria-hidden", "true"); document.body.prepend(c); const ok = start(c, opts); document.documentElement.classList.add(ok ? "liquid" : "flat"); if (ok) calm(); else c.remove(); return ok; }
  return { use, behind };
})();
