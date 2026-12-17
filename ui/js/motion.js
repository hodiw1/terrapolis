import { motionMode } from "./state.js";

/* ═══════════════════════════ ПЛАВНІСТЬ ═══════════════════════════ */

// П'ять патернів на весь лаунчер: Fade (fadeIn), Slide (slideIn, swapPane), Scale (popIn і pop-in у style.css),
// Spring (SPRING, GLIDE, glide) та Stagger (cascade і --stagger-i). Доки грає вхідна анімація, важкий DOM,
// фонові опитування й застосування їхніх відповідей чекають: у цих кадрах працює лише композитор.

/** Тривалості, мс. `out`, `view`, `modal`, `wave` і `spring` збігаються з --t-out, --t-view, --t-win, --t-wave і --t-spring
 *  у style.css. `emerge`, `tuck` і `morph` — острів: поява з-під панелі, повернення під неї та зміна форми. */
export const MOTION = { fade: 180, out: 130, view: 220, modal: 180, swap: 200, wave: 240, layout: 260, hero: 340, spring: 420, emerge: 560, tuck: 200, morph: 480 };
/** «Скорочені»: лише такий прояв, без зсувів. */
const FADE = 140;

/** Криві — ті самі, що в style.css: джерело одне. */
const tokens = getComputedStyle(document.documentElement);
const curve = (name, fallback) => tokens.getPropertyValue(name).trim() || fallback;
const EASE = curve("--ease", "cubic-bezier(0.22, 1, 0.36, 1)");
/** Ковзання без відскоку. */
export const SLIDE = curve("--ease-slide", "cubic-bezier(0.16, 1, 0.3, 1)");
/** Пружина з м'яким відскоком (~5 %). */
export const SPRING = curve("--ease-spring", "cubic-bezier(0.34, 1.36, 0.64, 1)");
/** Пружина для довгих пробігів: відскок ~1 %, тож індикатор не вилітає за межі перемикача. */
const GLIDE = curve("--ease-glide", "cubic-bezier(0.34, 1.1, 0.64, 1)");

let busyUntil = 0;

/** Почалася анімація тривалістю `ms`. */
export function holdMotion(ms) {
  busyUntil = Math.max(busyUntil, performance.now() + ms);
}

export function isMoving() {
  return !document.hidden && performance.now() < busyUntil;
}

/** Виконується одразу, якщо нічого не рухається (або вікно приховане), інакше — після анімації. */
export function settled() {
  if (!isMoving()) return Promise.resolve();
  return new Promise((resolve) => setTimeout(resolve, busyUntil - performance.now())).then(settled);
}

/** Робота «коли буде вільна хвилинка»: не відбирає кадри в запуску та анімацій. */
export function whenIdle(work, timeout = 3000) {
  const run = () => settled().then(work);
  if (typeof requestIdleCallback === "function") requestIdleCallback(run, { timeout });
  else setTimeout(run, 300);
}

/* ─── життєвий цикл вікон, меню, списків і сповіщень ─── */

// Поява — CSS-анімація, що стартує сама, щойно вузол отримує display. Зникнення — клас .leaving
// на час згортання, далі `done` (сховати чи прибрати вузол). Завершення веде таймер, а не
// animationend: у згорнутому вікні кадри не малюються, і подія може не прийти.

/** Вузол → { timer, finish } його згортання. */
const leaving = new Map();

/** Вузол на екрані й не згортається. */
export const isShown = (node) => !node.hidden && !leaving.has(node);

/** Показує вузол; незавершене згортання скасовується, і анімація появи йде спочатку. */
export function reveal(node) {
  clearTimeout(leaving.get(node)?.timer);
  leaving.delete(node);
  node.classList.remove("leaving");
  node.hidden = false;
}

/** Згортає вузол; `done` викликається рівно один раз. Повторний виклик під час згортання нічого не робить. */
export function dismiss(node, done) {
  if (!node || leaving.has(node)) return;
  const finish = () => {
    clearTimeout(leaving.get(node)?.timer);
    leaving.delete(node);
    done?.();
    if (node.hidden) node.classList.remove("leaving");
  };
  const mode = motionMode();
  if (mode === "none" || document.hidden) return finish();
  node.classList.add("leaving");
  leaving.set(node, { finish, timer: setTimeout(finish, mode === "reduced" ? FADE : MOTION.out) });
}

/** Те саме для меню й вікон, які лишаються в DOM: після згортання вузол отримує `hidden`. */
export function conceal(node, done) {
  if (!isShown(node)) return false;
  dismiss(node, () => {
    node.hidden = true;
    done?.();
  });
  return true;
}

/* ─── разові анімації: opacity, transform, translate, scale ─── */

/** Анімації, що грають зараз. */
const running = new Set();
/** Вузол → { анімація → її властивості }: will-change живе рівно стільки, скільки триває рух. */
const layers = new WeakMap();
const COMPOSITED = ["opacity", "transform", "translate", "scale"];

function track(animation, node, keyframes, pseudo) {
  running.add(animation);
  const own = layers.get(node) ?? new Map();
  // Лише справді анімовані властивості: зайвий opacity забрав би тло у скляних панелей.
  if (!pseudo) layers.set(node, own.set(animation, COMPOSITED.filter((name) => name in keyframes[0])));
  const sync = () => (node.style.willChange = [...new Set([...own.values()].flat())].join(", "));
  const drop = () => {
    running.delete(animation);
    if (own.delete(animation)) sync();
  };
  if (!pseudo) sync();
  animation.finished.then(drop, drop);
}

/** `options` — поля Element.animate (easing, delay, pseudoElement, id). Повертає анімацію, якщо вона є. */
export function motion(node, keyframes, duration, options) {
  const mode = motionMode();
  if (!node || mode === "none" || document.hidden) return;
  if (mode === "reduced") {
    if (keyframes[0].opacity === undefined) return;
    keyframes = keyframes.map(({ opacity }) => ({ opacity }));
    duration = FADE;
    options = { ...options, easing: EASE, delay: 0 };
  }
  const animation = node.animate(keyframes, { duration, easing: EASE, ...options });
  track(animation, node, keyframes, options?.pseudoElement);
  return animation;
}

/** Вікно згорнули: усе, що рухалося, одразу набуває кінцевого стану — без черги таймерів і кадрів. */
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) return;
  busyUntil = 0;
  for (const animation of [...running]) animation.finish();
  for (const { finish } of [...leaving.values()]) finish();
});

/** Fade: лише прояв. */
export function fadeIn(node, from = 0) {
  return motion(node, [{ opacity: from }, { opacity: 1 }], MOTION.fade);
}

/** Fade + Slide: новий вміст під'їжджає на своє місце зі зсуву (x, y) у px. */
export function slideIn(node, x, y) {
  return motion(node, [{ opacity: 0, translate: `${x}px ${y}px` }, { opacity: 1, translate: "0px 0px" }], MOTION.swap, { easing: SLIDE });
}

/** Fade + Scale + Spring: дрібний знак (іконка стану) «сідає» на місце. */
export function popIn(node) {
  return motion(node, [{ opacity: 0, scale: 0.9 }, { opacity: 1, scale: 1 }], MOTION.spring, { easing: SPRING });
}

/* ─── Stagger: каскадна хвиля ─── */

// Нова розмітка несе клас появи та --stagger-i, і хвилю веде CSS (wave-in); для вузлів, які вже є в DOM, — cascade().

const STAGGER_MS = 45;
const STAGGER_LAST = 6;
/** Скільки триває вся хвиля: остання картка стартує через 270 мс. */
export const WAVE_MS = STAGGER_LAST * STAGGER_MS + MOTION.wave;
/** Номер картки у хвилі для --stagger-i: від сьомої всі з'являються разом. */
export const waveIndex = (index) => Math.min(index, STAGGER_LAST);

export function cascade(nodes) {
  [...nodes].forEach((node, index) =>
    motion(node, [{ opacity: 0, translate: "0px 12px" }, { opacity: 1, translate: "0px 0px" }], MOTION.wave, {
      easing: SLIDE,
      delay: waveIndex(index) * STAGGER_MS,
      fill: "backwards"
    })
  );
}

/* ─── переходи між станами розмітки ─── */

/** Синхронний кросфейд сусідніх панелей одного місця: стара тане поверх (у стилях — .leaving) і вже не займає
 *  місця, нова виїжджає на 10px з боку `dir` (1 — вперед, -1 — назад). */
export function swapPane(old, next, dir) {
  holdMotion(MOTION.swap);
  if (isShown(old)) {
    const { offsetLeft, offsetTop, offsetWidth } = old;
    for (const [name, value] of [["--out-x", offsetLeft], ["--out-y", offsetTop], ["--out-w", offsetWidth]]) old.style.setProperty(name, value + "px");
    conceal(old);
  }
  reveal(next);
  slideIn(next, dir * 10, 0);
}

/** Підкладка активного пункту (::before) пружно переїжджає зі старого на новий. Викликати в кадрі після зміни класів. */
export function glide(old, now) {
  if (!old || !now || old === now || motionMode() !== "full") return;
  const [from, to] = [old, now].map(({ offsetLeft: x, offsetTop: y, offsetWidth: w, offsetHeight: h }) => ({ x, y, w, h }));
  if (!from.w || !to.w) return;
  const origin = { opacity: 1, transformOrigin: "0 0" };
  motion(
    now,
    [
      { ...origin, transform: `translate3d(${from.x - to.x}px, ${from.y - to.y}px, 0) scale(${from.w / to.w}, ${from.h / to.h})` },
      { ...origin, transform: "none" }
    ],
    MOTION.spring,
    { easing: GLIDE, pseudoElement: "::before" }
  );
}

export const siblings = (node) => [...node.parentElement.children].filter((other) => other !== node);
/** FLIP: вузли, які зсунула зміна розмітки, не стрибають, а доїжджають на нові місця. */
export function flip(nodes, change) {
  const moved = nodes.filter((node) => !node.hidden).map((node) => [node, node.getBoundingClientRect()]);
  change();
  for (const [node, before] of moved) {
    // Попередній доїзд ще триває: стартуємо з того місця, де вузол видно зараз.
    for (const animation of node.getAnimations()) if (animation.id === "flip") animation.cancel();
    const after = node.getBoundingClientRect();
    const [dx, dy] = [before.left - after.left, before.top - after.top];
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;
    motion(node, [{ transform: `translate3d(${dx}px, ${dy}px, 0)` }, { transform: "none" }], MOTION.layout, { easing: SLIDE, id: "flip" });
  }
}
