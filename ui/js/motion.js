/* ═══════════════════════════ ПЛАВНІСТЬ ═══════════════════════════ */

// Доки грає вхідна анімація (вкладка, модальне вікно, панель острова), важкий DOM, запуск
// фонових опитувань і застосування їхніх відповідей чекають: у цих кадрах працює лише композитор.

export const MOTION = { view: 150, modal: 380, island: 260 };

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
