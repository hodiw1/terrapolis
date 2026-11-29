import { S } from "./state.js";

/* ═══════════════════════════ ЗВУК СПОВІЩЕНЬ ═══════════════════════════ */

/** Кілька тостів поспіль — один звук, а не «каша». */
const THROTTLE_MS = 150;

let clip = null;
let lastPlayed = -THROTTLE_MS;

/** Файл вантажиться в пам'ять у вільну хвилинку після старту (або з першим сповіщенням).
 *  Якщо його немає чи WebView заборонив автовідтворення — play() відхиляється, і це тихо
 *  ігнорується. */
export function preloadSound() {
  if (!clip && typeof Audio === "function") {
    clip = new Audio("notif.mp3");
    clip.preload = "auto";
  }
  return clip;
}

function start() {
  try {
    clip.currentTime = 0;
    clip.play()?.catch(() => {});
  } catch {
    /* немає файлу чи аудіопристрою */
  }
}

/** Звук разом зі спливаючим сповіщенням (якщо увімкнений у налаштуваннях). */
export function playNotify() {
  if (S.settings?.notification_sounds === false || !preloadSound()) return;
  const now = performance.now();
  if (now - lastPlayed < THROTTLE_MS) return;
  lastPlayed = now;
  start();
}

/** «Програти звук»: перевірка гучності, незалежно від перемикача. */
export function testSound() {
  if (preloadSound()) start();
}
