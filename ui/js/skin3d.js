import { drawBody, isSlim } from "./skins.js";
import { dormant } from "./state.js";

/* ═══════════════════════════ 3D-СКІН (чистий WebGL) ═══════════════════════════ */

// Персонаж — 6 паралелепіпедів і 6 «надутих» поверх них (капелюх, куртка, рукави, штани).
// Кадри малюються лише коли щось змінилося: у спокої requestAnimationFrame не працює.
// Поза вкладкою «Акаунт» і в прихованому вікні WebGL-контекст звільняється повністю
// (текстура, буфер, шейдери, програма + WEBGL_lose_context) і відновлюється при поверненні.

const VERTEX = `
attribute vec3 aPos;
attribute vec2 aUv;
attribute float aShade;
uniform vec2 uTurn;
uniform vec2 uHalf;
varying vec2 vUv;
varying float vShade;
void main() {
  vec3 p = aPos - vec3(0.0, 16.0, 0.0);
  float cy = cos(uTurn.x), sy = sin(uTurn.x), cx = cos(uTurn.y), sx = sin(uTurn.y);
  p = vec3(cy * p.x + sy * p.z, p.y, -sy * p.x + cy * p.z);
  p = vec3(p.x, cx * p.y - sx * p.z, sx * p.y + cx * p.z);
  gl_Position = vec4(p.x / uHalf.x, p.y / uHalf.y, -p.z / 64.0, 1.0);
  vUv = aUv;
  vShade = aShade;
}`;

const FRAGMENT = `
precision mediump float;
uniform sampler2D uSkin;
uniform bool uOpaque;
varying vec2 vUv;
varying float vShade;
void main() {
  vec4 color = texture2D(uSkin, vUv);
  if (uOpaque) color.a = 1.0;
  else if (color.a < 0.01) discard;
  gl_FragColor = vec4(color.rgb * vShade, color.a);
}`;

const HALF_HEIGHT = 18.5;
const START = { yaw: -0.45, pitch: 0.12 };

const view = {
  canvas: null,
  gl: null,
  fallback: false,
  program: null,
  shaders: [],
  buffer: null,
  texture: null,
  uniforms: null,
  skin: undefined,
  baseCount: 0,
  count: 0,
  yaw: START.yaw,
  pitch: START.pitch,
  toYaw: START.yaw,
  toPitch: START.pitch,
  frame: 0,
  active: false,
  /** Контекст свідомо звільнено (або втрачено) — чекаємо webglcontextrestored. */
  lost: false,
  /** Розширення WEBGL_lose_context (береться, поки контекст живий). */
  loser: null,
  drag: null,
  /** Розмір полотна в CSS-пікселях — від ResizeObserver, а не з clientWidth у кадрі. */
  cssWidth: 0,
  cssHeight: 0
};

/** Розгортка паралелепіпеда w×h×d з лівим верхнім кутом (u, v) — стандартна для скінів Minecraft. */
function faceRects(u, v, w, h, d) {
  return {
    top: [u + d, v, w, d],
    bottom: [u + d + w, v, w, d],
    right: [u, v + d, d, h], // права рука персонажа дивиться в −x
    front: [u + d, v + d, w, h],
    left: [u + d + w, v + d, d, h],
    back: [u + d + w + d, v + d, w, h]
  };
}

/** Кути грані як її видно ззовні: верх-ліво, верх-право, низ-право, низ-ліво. */
const FACES = {
  front: { shade: 1, corners: [[0, 1, 1], [1, 1, 1], [1, 0, 1], [0, 0, 1]] },
  back: { shade: 0.86, corners: [[1, 1, 0], [0, 1, 0], [0, 0, 0], [1, 0, 0]] },
  right: { shade: 0.78, corners: [[0, 1, 0], [0, 1, 1], [0, 0, 1], [0, 0, 0]] },
  left: { shade: 0.78, corners: [[1, 1, 1], [1, 1, 0], [1, 0, 0], [1, 0, 1]] },
  top: { shade: 1.05, corners: [[0, 1, 0], [1, 1, 0], [1, 1, 1], [0, 1, 1]] },
  bottom: { shade: 0.62, corners: [[0, 0, 1], [1, 0, 1], [1, 0, 0], [0, 0, 0]] }
};

function pushBox(out, box, uv, texH, inflate, mirror) {
  const [x, y, z, w, h, d] = box;
  const rects = faceRects(uv[0], uv[1], w, h, d);
  // Старі скіни 64×32: ліві кінцівки — дзеркало правих.
  if (mirror) [rects.left, rects.right] = [rects.right, rects.left];
  for (const [name, face] of Object.entries(FACES)) {
    const [u, v, uw, vh] = rects[name];
    let u0 = u / 64;
    let u1 = (u + uw) / 64;
    if (mirror) [u0, u1] = [u1, u0];
    const v0 = v / texH;
    const v1 = (v + vh) / texH;
    const uvs = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
    for (const i of [0, 3, 2, 0, 2, 1]) {
      const [cx, cy, cz] = face.corners[i];
      out.push(
        x + (cx ? w + inflate : -inflate),
        y + (cy ? h + inflate : -inflate),
        z + (cz ? d + inflate : -inflate),
        uvs[i][0],
        uvs[i][1],
        face.shade
      );
    }
  }
}

/** Вершини моделі: спершу базовий шар (baseCount), далі зовнішній. */
function buildModel(slim, modern, hat) {
  const arm = slim ? 3 : 4;
  const texH = modern ? 64 : 32;
  // [мінімальний кут x,y,z, ширина, висота, глибина], uv базового шару, uv зовнішнього, дзеркало
  const parts = [
    { box: [-4, 24, -4, 8, 8, 8], base: [0, 0], over: hat ? [32, 0] : null, inflate: 0.5 },
    { box: [-4, 12, -2, 8, 12, 4], base: [16, 16], over: modern ? [16, 32] : null },
    { box: [-4 - arm, 12, -2, arm, 12, 4], base: [40, 16], over: modern ? [40, 32] : null },
    { box: [4, 12, -2, arm, 12, 4], base: modern ? [32, 48] : [40, 16], over: modern ? [48, 48] : null, mirror: !modern },
    { box: [-4, 0, -2, 4, 12, 4], base: [0, 16], over: modern ? [0, 32] : null },
    { box: [0, 0, -2, 4, 12, 4], base: modern ? [16, 48] : [0, 16], over: modern ? [0, 48] : null, mirror: !modern }
  ];
  const data = [];
  for (const part of parts) pushBox(data, part.box, part.base, texH, 0, part.mirror);
  const baseCount = data.length / 6;
  for (const part of parts) if (part.over) pushBox(data, part.box, part.over, texH, part.inflate || 0.25, false);
  return { data: new Float32Array(data), baseCount, count: data.length / 6 };
}

/** Стандартний персонаж (без власного скіна) — ті самі кольори, що й раніше у 2D. */
function placeholderSkin() {
  const canvas = new OffscreenCanvas(64, 64);
  const ctx = canvas.getContext("2d");
  const paint = (color, u, v, w, h, d) => {
    ctx.fillStyle = color;
    for (const [x, y, rw, rh] of Object.values(faceRects(u, v, w, h, d))) ctx.fillRect(x, y, rw, rh);
  };
  paint("#2dd4bf", 0, 0, 8, 8, 8);
  paint("#155e75", 16, 16, 8, 12, 4);
  paint("#0f766e", 40, 16, 4, 12, 4);
  paint("#0f766e", 32, 48, 4, 12, 4);
  paint("#1e3a5f", 0, 16, 4, 12, 4);
  paint("#1e3a5f", 16, 48, 4, 12, 4);
  return canvas;
}

/** Копія скіна на canvas (без premultiplied alpha) і чи є сенс малювати капелюх. */
function prepare(skin) {
  if (!skin) return { image: placeholderSkin(), slim: false, modern: true, hat: false };
  const image = new OffscreenCanvas(skin.width, skin.height);
  const ctx = image.getContext("2d", { willReadFrequently: true });
  ctx.drawImage(skin, 0, 0);
  const modern = skin.height === skin.width;
  let hat = true;
  if (!modern) {
    // У старих скінах повністю непрозора область капелюха — це фон, а не капелюх.
    const k = skin.width / 64;
    const data = ctx.getImageData(32 * k, 0, 32 * k, 16 * k).data;
    hat = false;
    for (let i = 3; i < data.length; i += 4) {
      if (data[i] < 255) {
        hat = true;
        break;
      }
    }
  }
  return { image, slim: modern && isSlim(skin), modern, hat };
}

function initGl() {
  const gl = view.gl;
  const compile = (type, source) => {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    view.shaders.push(shader);
    return shader;
  };
  const program = gl.createProgram();
  gl.attachShader(program, compile(gl.VERTEX_SHADER, VERTEX));
  gl.attachShader(program, compile(gl.FRAGMENT_SHADER, FRAGMENT));
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return false;
  gl.useProgram(program);
  view.program = program;
  view.buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, view.buffer);
  for (const [name, size, offset] of [["aPos", 3, 0], ["aUv", 2, 12], ["aShade", 1, 20]]) {
    const location = gl.getAttribLocation(program, name);
    gl.enableVertexAttribArray(location);
    gl.vertexAttribPointer(location, size, gl.FLOAT, false, 24, offset);
  }
  view.texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, view.texture);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  view.uniforms = {
    turn: gl.getUniformLocation(program, "uTurn"),
    half: gl.getUniformLocation(program, "uHalf"),
    opaque: gl.getUniformLocation(program, "uOpaque")
  };
  gl.enable(gl.DEPTH_TEST);
  gl.depthFunc(gl.LEQUAL);
  gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  return true;
}

function upload() {
  const gl = view.gl;
  const { image, slim, modern, hat } = prepare(view.skin);
  const model = buildModel(slim, modern, hat);
  gl.bufferData(gl.ARRAY_BUFFER, model.data, gl.STATIC_DRAW);
  view.baseCount = model.baseCount;
  view.count = model.count;
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, image);
}

function draw() {
  const { gl, canvas } = view;
  const ratio = window.devicePixelRatio || 1;
  const width = Math.round(view.cssWidth * ratio);
  const height = Math.round(view.cssHeight * ratio);
  if (!width || !height) return;
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  gl.viewport(0, 0, width, height);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  gl.uniform2f(view.uniforms.turn, view.yaw, view.pitch);
  gl.uniform2f(view.uniforms.half, (HALF_HEIGHT * width) / height, HALF_HEIGHT);
  gl.disable(gl.BLEND);
  gl.uniform1i(view.uniforms.opaque, 1);
  gl.drawArrays(gl.TRIANGLES, 0, view.baseCount);
  gl.enable(gl.BLEND);
  gl.uniform1i(view.uniforms.opaque, 0);
  gl.drawArrays(gl.TRIANGLES, view.baseCount, view.count - view.baseCount);
  canvas.classList.add("ready");
}

function tick() {
  view.frame = 0;
  const dy = view.toYaw - view.yaw;
  const dp = view.toPitch - view.pitch;
  const settled = Math.abs(dy) < 0.002 && Math.abs(dp) < 0.002;
  view.yaw += settled ? dy : dy * 0.28;
  view.pitch += settled ? dp : dp * 0.28;
  draw();
  if (!settled) schedule();
}

function schedule() {
  if (view.frame || !view.active || view.fallback || !view.gl || view.lost || dormant()) return;
  view.frame = requestAnimationFrame(tick);
}

function stop() {
  cancelAnimationFrame(view.frame);
  view.frame = 0;
}

/** Звільняє всі GPU-ресурси персонажа і сам контекст (а не лише ховає <canvas>). */
function release() {
  stop();
  const { gl, canvas } = view;
  if (!gl || view.fallback || view.lost) return;
  view.loser ||= gl.getExtension("WEBGL_lose_context");
  gl.deleteTexture(view.texture);
  gl.deleteBuffer(view.buffer);
  for (const shader of view.shaders) {
    gl.detachShader(view.program, shader);
    gl.deleteShader(shader);
  }
  gl.deleteProgram(view.program);
  view.texture = view.buffer = view.program = view.uniforms = null;
  view.shaders = [];
  view.lost = true;
  view.loser?.loseContext();
  // Буфер кадру полотна — теж геть (draw() відновить розмір після повернення).
  canvas.width = canvas.height = 1;
  canvas.classList.remove("ready");
}

/** Повернення на «Акаунт»: новий контекст (через restoreContext), шейдери й текстура скіна. */
function acquire() {
  if (!view.gl || view.fallback || !view.lost) return;
  if (view.loser) view.loser.restoreContext();
  else restore();
}

function restore() {
  view.lost = false;
  if (!initGl()) return;
  upload();
  schedule();
}

/** Персонаж потрібен лише на видимій вкладці «Акаунт» у видимому вікні. */
export function syncSkinView() {
  if (view.active && !dormant()) {
    acquire();
    schedule();
  } else release();
}

function onPointerDown(event) {
  if (event.button !== 0) return;
  view.drag = { id: event.pointerId, x: event.clientX, y: event.clientY };
  view.canvas.setPointerCapture(event.pointerId);
  view.canvas.classList.add("dragging");
}

function onPointerMove(event) {
  const drag = view.drag;
  if (!drag || drag.id !== event.pointerId) return;
  view.toYaw += (event.clientX - drag.x) * 0.012;
  view.toPitch = Math.max(-0.5, Math.min(0.5, view.toPitch + (event.clientY - drag.y) * 0.008));
  drag.x = event.clientX;
  drag.y = event.clientY;
  schedule();
}

function onPointerEnd(event) {
  if (view.drag?.id !== event.pointerId) return;
  view.drag = null;
  view.canvas.classList.remove("dragging");
}

function attach(canvas) {
  view.canvas = canvas;
  view.gl = canvas.getContext("webgl", { alpha: true, premultipliedAlpha: false, antialias: true, powerPreference: "low-power" });
  view.fallback = !view.gl || !initGl();
  if (view.fallback) return;
  new ResizeObserver(([entry]) => {
    view.cssWidth = entry.contentRect.width;
    view.cssHeight = entry.contentRect.height;
    schedule();
  }).observe(canvas);
  canvas.addEventListener("pointerdown", onPointerDown);
  canvas.addEventListener("pointermove", onPointerMove);
  canvas.addEventListener("pointerup", onPointerEnd);
  canvas.addEventListener("pointercancel", onPointerEnd);
  canvas.addEventListener("dblclick", () => {
    view.toYaw = START.yaw;
    view.toPitch = START.pitch;
    schedule();
  });
  canvas.addEventListener("webglcontextlost", (event) => {
    event.preventDefault();
    stop();
    view.lost = true;
  });
  canvas.addEventListener("webglcontextrestored", () => {
    restore();
    // Поки контекст відновлювався, гравець уже пішов з «Акаунта» — звільняємо знову.
    if (!view.active || dormant()) release();
  });
  document.addEventListener("visibilitychange", syncSkinView);
}

/** Показати скін (ImageBitmap або null — стандартний персонаж). */
export function showSkin(canvas, skin) {
  if (view.canvas !== canvas) attach(canvas);
  if (view.fallback) {
    // WebGL недоступний — плоский вигляд спереду.
    canvas.width = 128;
    canvas.height = 256;
    if (canvas.getContext("2d")) drawBody(canvas, skin);
    canvas.classList.add("ready");
    return;
  }
  if (view.skin !== skin) {
    view.skin = skin;
    // Звільнений контекст завантажить скін сам у restore().
    if (!view.lost) upload();
  }
  schedule();
}

/** Вкладка «Акаунт» видима чи ні: невидимий персонаж не малюється. */
export function setSkinViewActive(active) {
  view.active = active;
  syncSkinView();
}
