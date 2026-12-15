import { motionMode } from "./state.js";

/* ═══════════════════════════ ПЛАВНІСТЬ ═══════════════════════════ */

// Доки грає вхідна анімація (вкладка, модальне вікно, панель острова), важкий DOM, запуск
// фонових опитувань і застосування їхніх відповідей чекають: у цих кадрах працює лише композитор.

/** Тривалості, мс. `view`, `modal`, `out` та `island` збігаються з --t-view, --t-win, --t-out і --t-island у style.css.
 *  `emerge`, `tuck` і `morph` — острів: поява з-під панелі, повернення під неї та розкриття в картку. */
export const MOTION = { view: 210, modal: 220, out: 150, island: 280, layout: 260, swap: 220, hero: 340, emerge: 560, tuck: 260, morph: 420 };
/** «Скорочені»: лише такий прояв, без зсувів. */
const FADE = 90;
const EASE = "cubic-bezier(0.22, 1, 0.36, 1)";
export const SPRING = "cubic-bezier(0.32, 0.72, 0, 1)";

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

/** Вузол → таймер його згортання. */
const leaving = new WeakMap();

/** Вузол на екрані й не згортається. */
export const isShown = (node) => !node.hidden && !leaving.has(node);

/** Показує вузол; незавершене згортання скасовується, і анімація появи йде спочатку. */
export function reveal(node) {
  clearTimeout(leaving.get(node));
  leaving.delete(node);
  node.classList.remove("leaving");
  node.hidden = false;
}

/** Згортає вузол; `done` викликається рівно один раз. Повторний виклик під час згортання нічого не робить. */
export function dismiss(node, done, ms = MOTION.out) {
  if (!node || leaving.has(node)) return;
  const finish = () => {
    leaving.delete(node);
    done?.();
    if (node.hidden) node.classList.remove("leaving");
  };
  const mode = motionMode();
  if (mode === "none" || document.hidden) return finish();
  node.classList.add("leaving");
  leaving.set(node, setTimeout(finish, mode === "reduced" ? FADE : ms));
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

/* ─── разові анімації: лише transform / opacity ─── */

/** `options` — поля Element.animate (easing, pseudoElement, id). Повертає анімацію, якщо вона є. */
export function motion(node, keyframes, duration, options) {
  const mode = motionMode();
  if (!node || mode === "none" || document.hidden) return;
  if (mode === "reduced") {
    if (keyframes[0].opacity === undefined) return;
    keyframes = keyframes.map(({ opacity }) => ({ opacity }));
    duration = FADE;
  }
  return node.animate(keyframes, { duration, easing: EASE, ...options });
}
/** Новий вміст на старому місці: прояв із легким підйомом. */
export function liftIn(node) {
  motion(node, [{ opacity: 0, transform: "translate3d(0, 6px, 0)" }, { opacity: 1, transform: "none" }], MOTION.swap);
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
    motion(node, [{ transform: `translate3d(${dx}px, ${dy}px, 0)` }, { transform: "none" }], MOTION.layout, { id: "flip" });
  }
}
