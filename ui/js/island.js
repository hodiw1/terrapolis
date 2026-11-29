import { el } from "./dom.js";
import { DICT, lang, t } from "./i18n.js";
import { MOTION, holdMotion } from "./motion.js";
import { S, reduceMotion } from "./state.js";

/* ═══════════════════════════ DYNAMIC ISLAND ═══════════════════════════ */

const HISTORY_LIMIT = 8;
/** Лише те, що острів сам показував у цьому сеансі; найновіше — перше. */
const history = [];
let recording = true;
let shownText = "";
let islandTimer = 0;

/** Повідомлення в "острові" зверху. Разові повідомлення через кілька секунд змінюються на поточний стан. */
export function setIsland(kind, text, { sticky = false } = {}) {
  clearTimeout(islandTimer);
  const changed = text !== shownText || !el.island.classList.contains("is-" + kind);
  if (changed) {
    // «Стрибок» капсули — лише для нового повідомлення, а не для кожного відсотка прогресу.
    // Web Animations замість зняти/додати клас: без примусового перерахунку макета (offsetWidth).
    const fresh = shapeOf(text) !== shapeOf(shownText);
    shownText = text;
    el.island.classList.remove("is-busy", "is-ok", "is-warn", "is-error");
    el.island.classList.add("is-" + kind);
    el.status.textContent = text;
    el.island.title = text;
    if (fresh && !el.app.hidden && !document.hidden && !reduceMotion.matches) {
      el.island.animate([{ opacity: 0.6, transform: "translate3d(0, -3px, 0)" }, { opacity: 1, transform: "none" }], { duration: 240, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
    }
    if (recording) remember(kind, text);
  }
  if (!sticky && kind !== "busy") islandTimer = setTimeout(idleIsland, kind === "error" ? 12000 : 6000);
}

export function idleIsland() {
  if (S.busy || S.updating || el.app.hidden || S.view?.pending) return;
  if (S.running) setIsland("ok", t("status.gameRunning"), { sticky: true });
  else if (S.viewError) setIsland("error", t("list.error"), { sticky: true });
  else if (S.view?.local_only) setIsland("warn", t("status.localOnly"), { sticky: true });
  else if (S.view?.offline) setIsland("warn", t("status.offline"), { sticky: true });
  else if (S.view) setIsland("ok", t("status.ready"), { sticky: true });
}

/** Перемальовування (зміна мови) не є новою дією — в історію воно не потрапляє. */
export function silently(change) {
  recording = false;
  try {
    change();
  } finally {
    recording = true;
  }
}

/** Скасовує відкладене повернення до «Готово до гри» (перехід на екран першого запуску). */
export function holdIsland() {
  clearTimeout(islandTimer);
  closeIsland();
}

export function clearIslandHistory() {
  history.length = 0;
}

/** Текст без чисел: «… 41%» і «… 42%» — те саме повідомлення. */
function shapeOf(text) {
  return String(text).replace(/\d+([.,]\d+)?/g, "#");
}

/** Зворотний словник мови (текст → ключ) будується один раз, а не перебирається щоразу. */
const reverse = new Map();

function keyOf(text) {
  let index = reverse.get(lang);
  if (!index) {
    index = new Map();
    for (const [name, value] of Object.entries(DICT[lang])) if (!index.has(value)) index.set(value, name);
    reverse.set(lang, index);
  }
  return index.get(text) || "";
}

const clocks = new Map();

function clock() {
  let format = clocks.get(lang);
  if (!format) {
    format = new Intl.DateTimeFormat(lang === "en" ? "en-GB" : "uk-UA", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
    clocks.set(lang, format);
  }
  return format;
}

function remember(kind, text) {
  if (!text || text === "…") return;
  // Прогрес («… 41%», «3 / 10») — один рядок, що оновлюється, а не десятки записів.
  const shape = shapeOf(text);
  // Тексти зі словника показуються поточною мовою і після її зміни.
  const key = keyOf(text);
  const entry = { kind, text, key, shape, at: new Date() };
  if (history[0]?.shape === shape) history[0] = entry;
  else history.unshift(entry);
  history.length = Math.min(history.length, HISTORY_LIMIT);
  if (isOpen()) paintHistory();
}

export function paintHistory() {
  const time = clock();
  const rows = new DocumentFragment();
  for (const entry of history) {
    const row = document.createElement("li");
    row.className = "is-" + entry.kind;
    const dot = document.createElement("i");
    const text = document.createElement("span");
    text.textContent = entry.key ? t(entry.key) : entry.text;
    const stamp = document.createElement("time");
    stamp.textContent = time.format(entry.at);
    row.append(dot, text, stamp);
    rows.append(row);
  }
  if (!history.length) {
    const empty = document.createElement("li");
    empty.className = "island-empty";
    empty.textContent = t("island.empty");
    rows.append(empty);
  }
  el.islandLog.replaceChildren(rows);
}

function isOpen() {
  return el.islandWrap.classList.contains("open");
}

function openIsland() {
  // Вміст готується до старту анімації; далі в її кадрах працює лише композитор.
  holdMotion(MOTION.island);
  paintHistory();
  el.islandWrap.classList.add("open");
  el.islandPanel.inert = false;
  el.island.setAttribute("aria-expanded", "true");
}

/** Повертає true, якщо панель була відкрита (для обробки Escape). */
export function closeIsland() {
  if (!isOpen()) return false;
  holdMotion(MOTION.island);
  el.islandWrap.classList.remove("open");
  el.islandPanel.inert = true;
  el.island.setAttribute("aria-expanded", "false");
  return true;
}

export function toggleIsland() {
  if (!closeIsland()) openIsland();
}
