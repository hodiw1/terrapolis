import { el } from "./dom.js";
import { DICT, lang, locale, t } from "./i18n.js";
import { MOTION, SLIDE, SPRING, cascade, fadeIn, holdMotion, motion } from "./motion.js";
import { S, current, motionMode } from "./state.js";
import { loaderName } from "./util.js";

/* ═══════════════════════════ DYNAMIC ISLAND ═══════════════════════════ */

// Один вузол на два макети (див. [dockIsland]):
// «Класика» — капсула по центру верхньої панелі, клік відкриває під нею журнал;
// «Переоформлений» — плаває над фоном: шар .island-layer обрізає її по нижньому краю панелі, тож
// вона «випливає» саме з-під неї, а клік розгортає її в картку з етапами.

const HISTORY_LIMIT = 8;
const LOG_ROWS = 5;
const INFO_MS = 6000;
export const ERROR_MS = 12000;
/** Перша поява чекає, доки розтане екран завантаження. */
const BOOT_MS = 180;

/** Лише те, що острів сам показував у цьому сеансі; найновіше — перше. */
const history = [];
/** Плаває («Переоформлений») чи стоїть у верхній панелі («Класика»). */
let floating = false;
let recording = true;
let unrecorded = false;

/** Останнє повідомлення: { kind: "busy" | "ok" | "warn" | "error", text }. */
let message = { kind: "busy", text: "…" };
/** Поточна робота (див. [setIslandLive]) або null. */
let live = null;
/** Показуємо звичайний стан, а не подію: поза «Збірками» така капсула ховається під панель. */
let resting = false;
let timer = 0;
/** Час помилки вийшов, поки картку читали, — повернення до «Готово до гри» чекає її закриття. */
let overdue = false;

/** Повідомлення в острові. Разові через кілька секунд змінюються на поточний стан.
 *  `quiet` — не записувати в журнал: за мить той самий крок назве точніше повідомлення. */
export function setIsland(kind, text, { sticky = false, quiet = false, rest = false } = {}) {
  clearTimeout(timer);
  overdue = false;
  resting = rest;
  const changed = text !== message.text || kind !== message.kind;
  message = { kind, text };
  // Підсумок роботи прибирає її етапи; етап із помилкою лишається, доки видно саму помилку.
  if (live && (live.failed ? kind !== "error" : kind !== "busy" && !live.steps.length)) live = null;
  if (quiet) unrecorded = true;
  else if (recording) {
    if (changed || unrecorded) remember(kind, text);
    unrecorded = false;
  }
  paint();
  place();
  if (!sticky && kind !== "busy") timer = setTimeout(expire, kind === "error" ? ERROR_MS : INFO_MS);
}

function expire() {
  if (floating && open && message.kind === "error") {
    overdue = true;
    return;
  }
  // Під час роботи разове повідомлення поступається її поступу.
  if (live && !live.failed) {
    message = { kind: "busy", text: "" };
    return paint();
  }
  idleIsland();
}

/**
 * Поступ роботи або null:
 * { percent: 0…100 | null (без лічильника), label, title, file, amount, steps: [{ state, title }], index, failed }.
 */
export function setIslandLive(next) {
  if (!next && !live) return;
  const started = Boolean(next && !next.failed && (!live || live.failed));
  live = next;
  if (started) {
    clearTimeout(timer);
    overdue = false;
    resting = false;
    if (message.kind !== "busy") message = { kind: "busy", text: "" };
  }
  if (!live && !message.text) idleIsland();
  paint();
  place(started);
}

export function idleIsland() {
  if (S.busy || S.updating || el.app.hidden || S.view?.pending) return;
  const rest = { sticky: true, rest: true };
  if (S.running) setIsland("ok", t("status.gameRunning"), rest);
  else if (S.viewError) setIsland("error", t("list.error"), rest);
  else if (S.view?.local_only) setIsland("warn", t("status.localOnly"), rest);
  else if (S.view?.offline) setIsland("warn", t("status.offline"), rest);
  else if (S.view) setIsland("ok", t("status.ready"), rest);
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

/** Перехід на екран першого запуску: капсула зникає й з'явиться знову разом з інтерфейсом. */
export function holdIsland() {
  clearTimeout(timer);
  closeIsland();
  hideNow();
}

/* ─── вміст ─── */

/** Що показує капсула: робота — коротко, з відсотком і номером етапу; інакше — повідомлення. */
function headOf() {
  if (!floating) return { kind: message.kind, text: message.text || live?.label || t("progress.starting"), percent: "", step: "" };
  if (live && !live.failed && message.kind === "busy") {
    const { percent, label, steps, index } = live;
    return {
      kind: "busy",
      text: label,
      percent: percent === null ? "" : Math.floor(percent) + "%",
      step: steps.length > 1 ? `${index}/${steps.length}` : ""
    };
  }
  return { kind: message.kind, text: message.text || t("progress.starting"), percent: "", step: "" };
}

let shownShape = "";
let shownText = "";
/** Форма капсули змінюється лише від нового змісту, а не від кожного відсотка. */
const formOf = (head) => [shapeOf(head.text), Boolean(head.percent), head.step.length, open && bodyShape()].join("|");
function paint() {
  const head = headOf();
  if (!floating) return paintDocked(head);
  const textShape = shapeOf(head.text);
  const form = formOf(head);
  const fresh = form !== shownShape;
  const change = () => {
    paintHead(head);
    if (open) paintBody();
  };
  shownShape = form;
  if (fresh && visible) reshape(change);
  else change();
  if (textShape !== shownText && visible) fadeIn(el.status);
  shownText = textShape;
}

/** «Класика»: лише саме повідомлення; повний текст — у підказці. */
function paintDocked(head) {
  if (head.text === shownText && el.island.classList.contains("is-" + head.kind)) return;
  // «Стрибок» капсули — лише для нового повідомлення, а не для кожного відсотка прогресу.
  const fresh = shapeOf(head.text) !== shapeOf(shownText);
  const change = () => {
    paintHead(head);
    el.island.title = head.text;
  };
  shownText = head.text;
  if (fresh && !el.app.hidden) stretch(change);
  else change();
  if (open) paintHistory();
}

/** Капсула в панелі перетікає в нову ширину (поверхня — шар ::before), а статус проявляється на місці старого. */
function stretch(change) {
  const before = el.island.offsetWidth;
  change();
  const after = el.island.offsetWidth;
  const play = (node, from, options) => motion(node, [from, { opacity: 1, transform: "none" }], MOTION.spring, { easing: SPRING, ...options });
  play(el.status, { opacity: 0, transform: "scale(0.96)" });
  if (before === after || !before) return;
  play(el.island, { opacity: 1, transform: `scaleX(${before / after})` }, { pseudoElement: "::before" });
  play(el.island.firstElementChild, { opacity: 1, transform: `translate3d(${(after - before) / 2}px, 0, 0)` });
}

function put(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

function paintHead({ kind, text, percent, step }) {
  for (const name of ["busy", "ok", "warn", "error"]) el.island.classList.toggle("is-" + name, name === kind);
  put(el.status, text);
  put(el.islandPct, percent);
  put(el.islandStep, step);
}

const bodyShape = () => (live && !live.failed ? "run" + live.steps.length : [Boolean(live), message.text, history.length, S.activeId].join());

function paintBody() {
  el.islandRun.hidden = !live;
  el.islandSum.hidden = Boolean(live && !live.failed);
  if (live) paintRun();
  if (!el.islandSum.hidden) paintSummary();
}

function paintRun() {
  const { percent, title, file, amount, steps, failed } = live;
  el.islandRun.classList.toggle("failed", Boolean(failed));
  el.islandSteps.hidden = !steps.length;
  el.islandSteps.style.setProperty("--steps", steps.length || 1);
  if (el.islandSteps.children.length !== steps.length) {
    el.islandSteps.replaceChildren(...steps.map(() => document.createElement("li")));
  }
  steps.forEach((step, i) => {
    const node = el.islandSteps.children[i];
    if (node.className !== step.state) node.className = step.state;
    if (node.title !== step.title) node.title = step.title;
  });
  put(el.islandStage, title);
  put(el.islandPercent, percent === null || failed ? "" : Math.floor(percent) + "%");
  const running = percent === null;
  el.islandTrack.classList.toggle("indeterminate", running);
  el.islandTrack.firstElementChild.style.transform = running ? "" : `scaleX(${percent / 100})`;
  put(el.islandFile, file || "\u00a0");
  put(el.islandAmount, amount);
}

/** Активна збірка, її стан або останнє повідомлення повністю, і журнал. */
function paintSummary() {
  const inst = current();
  put(el.islandName, inst?.name || t("play.choose"));
  const loader = inst ? loaderName(inst.loader) : "";
  const meta = [inst?.minecraft_version && "Minecraft " + inst.minecraft_version, loader && [loader, inst.loader_version].filter(Boolean).join(" ")];
  put(el.islandMeta, meta.filter(Boolean).join(" · "));
  let note = message;
  if (resting && message.kind === "ok" && inst && !S.running) {
    if (!inst.installed) note = { kind: "", text: t("home.notInstalledMeta") };
    else if (inst.update_available) note = { kind: "warn", text: t("home.updateMeta", { from: inst.local_version || "?", to: inst.remote_version }) };
  }
  el.islandNote.className = "island-note is-" + (note.kind || "none");
  put(el.islandNote.lastElementChild, note.text);
  paintHistory();
}

/* ─── журнал ─── */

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
    format = new Intl.DateTimeFormat(locale(), { hour: "2-digit", minute: "2-digit", second: "2-digit" });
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
}

function paintHistory() {
  const time = clock();
  const rows = new DocumentFragment();
  for (const entry of history.slice(0, floating ? LOG_ROWS : HISTORY_LIMIT)) {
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

/** Після зміни мови: підписи відкритої картки. */
export function refreshIsland() {
  paint();
  if (open) paintHistory();
}

/* ─── рух ─── */

// Кожен рух має одну чинну анімацію: нова стартує з того вигляду, який на екрані зараз, а
// попередня скасовується. Кінцевий стан завжди задають класи, тож скасування нічого не ламає.

const HIDDEN = { opacity: 0, transform: "translate3d(-50%, -135%, 0) scale(0.88)" };
const SHOWN = { opacity: 1, transform: "translate3d(-50%, 0, 0) scale(1)" };
const DIVE = "cubic-bezier(0.4, 0, 1, 1)";

let open = false;
let visible = false;
let booted = false;
/** Чинна зміна форми: { lead, parts — анімації; from, to — розміри }. */
let shape = null;
let slide = null;
let veil = null;

// Зміна форми не чіпає макет: капсула одразу має новий розмір, а те, що видно, веде clip-path.
// Поверхня (::before) на цей час більша за обидві форми — із запасом на відскок пружини
// (--grow-x, --grow-y у style.css); тінь (::after) натомість щокадру має рівно видимий розмір.

/** Відскок SPRING — до 5 % шляху. */
const OVERSHOOT = 0.06;
const RADIUS = "22px";

/** Розмір, який видно зараз: посеред руху — проміжний. */
function seenBox() {
  const { offsetWidth: w, offsetHeight: h } = el.islandWrap;
  if (!shape) return { w, h };
  const { lead, from, to } = shape;
  const progress = lead.effect.getComputedTiming().progress ?? 1;
  return { w: from.w + (to.w - from.w) * progress, h: from.h + (to.h - from.h) * progress };
}

/** Видимі частини капсули → де вони зараз відносно її середини: від неї форма росте в обидва боки. */
function seenSpots() {
  const wrap = el.islandWrap.getBoundingClientRect();
  const middle = wrap.left + wrap.width / 2;
  const spots = new Map();
  for (const node of el.island.children) {
    const { left, width } = node.getBoundingClientRect();
    if (width) spots.set(node, left - middle);
  }
  return spots;
}

function stopShape() {
  for (const animation of shape?.parts ?? []) animation.cancel();
  shape = null;
  for (const name of ["--grow-x", "--grow-y"]) el.islandWrap.style.removeProperty(name);
}

/** Змінює вміст і пружно перетікає з форми, яку видно зараз, у нову. */
function reshape(change) {
  const { islandWrap: wrap, island: head, islandPanel: panel } = el;
  const from = seenBox();
  const before = seenSpots();
  stopShape();
  change();
  const to = seenBox();
  const still = Math.abs(from.w - to.w) < 1 && Math.abs(from.h - to.h) < 1;
  if (still || motionMode() !== "full" || document.hidden) return endShape();

  // Спершу всі виміри, далі — зміни: один перерахунок макета на весь рух.
  const after = seenSpots();
  const full = {
    w: Math.max(from.w, to.w) + Math.abs(to.w - from.w) * OVERSHOOT,
    h: Math.max(from.h, to.h) + Math.abs(to.h - from.h) * OVERSHOOT
  };
  const headWidth = head.offsetWidth;
  const panelWidth = panel.offsetWidth;
  const panelBottom = wrap.clientTop + panel.offsetTop + panel.offsetHeight;

  const parts = [];
  // Згортання — без відскоку: менша за капсулу поверхня відкрила б її напис.
  const easing = to.h < from.h ? SLIDE : SPRING;
  const play = (node, look, pseudoElement) => parts.push(motion(node, [look(from), look(to)], MOTION.morph, { easing, pseudoElement }));
  const side = (width, box) => (width - box.w) / 2 + "px";
  play(wrap, (box) => ({ clipPath: `inset(0px ${side(full.w, box)} ${full.h - box.h}px round ${RADIUS})` }), "::before");
  // Тінь clip-path не ріже, а scale сплющив би її заокруглення в прямокутник (артефакт у WebView2):
  // шар тіні веде inset, тож box-shadow завжди йде за формою капсули. В кінці inset = -1px, як у style.css.
  play(wrap, (box) => ({ inset: `-1px ${(to.w - box.w) / 2 - 1}px ${to.h - box.h - 1}px` }), "::after");
  // Напис ріжеться лише з боків: по висоті він уміщується завжди.
  play(head, (box) => ({ clipPath: `inset(0px ${side(headWidth, box)})` }));
  if (panelWidth) play(panel, (box) => ({ clipPath: `inset(0px ${side(panelWidth, box)} ${panelBottom - box.h}px round 0px 0px ${RADIUS} ${RADIUS})` }));
  for (const [node, x] of after) {
    const dx = before.has(node) ? before.get(node) - x : 0;
    if (Math.abs(dx) >= 0.5) play(node, (box) => ({ translate: (box === from ? dx : 0) + "px 0px" }));
  }
  wrap.style.setProperty("--grow-x", (full.w - to.w) / 2 + "px");
  wrap.style.setProperty("--grow-y", full.h - to.h + "px");
  const next = { lead: parts[0], parts, from, to };
  shape = next;
  next.lead.onfinish = () => shape === next && endShape();
}
function endShape() {
  stopShape();
  if (open) return;
  el.islandWrap.classList.remove("closing");
  veil?.cancel();
  veil = null;
}

const onHome = () => Boolean(el.nav.querySelector('.nav-item.on[data-tab="home"]'));

function hideNow() {
  if (!floating) return;
  slide?.cancel();
  slide = null;
  visible = false;
  booted = false;
  el.islandWrap.classList.add("out");
}

/** Капсула на місці чи під верхньою панеллю. `again` — почалася нова робота: капсула, що вже
 *  на екрані, пірнає під панель і випливає з новим змістом. */
function place(again = false) {
  if (!floating) return;
  if (el.app.hidden) return hideNow();
  const want = onHome() || open || Boolean(live) || !resting;
  const dive = again && want && visible && !open && motionMode() === "full";
  if (want === visible && !dive) return;
  const node = el.islandWrap;
  let from = visible ? SHOWN : HIDDEN;
  if (slide) {
    const { opacity, transform } = getComputedStyle(node);
    from = { opacity: Number(opacity), transform };
    slide.cancel();
    slide = null;
  }
  visible = want;
  node.classList.remove("out");
  // Пірнає прискорюючись, випливає пружиною; просто ховається — рівно й швидше.
  const frames = dive ? [{ ...from, easing: DIVE }, { ...HIDDEN, offset: 0.28, easing: SPRING }, SHOWN] : [from, want ? SHOWN : HIDDEN];
  const easing = dive ? "linear" : want ? SPRING : SLIDE;
  const next = motion(node, frames, want ? MOTION.emerge : MOTION.tuck, { easing, delay: booted ? 0 : BOOT_MS, fill: "backwards" });
  booted = true;
  if (!next) return endSlide();
  slide = next;
  next.onfinish = () => slide === next && endSlide();
}
function endSlide() {
  slide = null;
  el.islandWrap.classList.toggle("out", !visible);
}
/** Змінилася вкладка або інтерфейс щойно відкрився. */
export function placeIsland() {
  place();
}

/** У прихованому вікні кадрів немає: рух завершуємо одразу. */
document.addEventListener("visibilitychange", () => {
  if (!document.hidden || !floating) return;
  slide?.cancel();
  endShape();
  endSlide();
});

/* ─── розкриття ─── */

export const isIslandOpen = () => open;

function markOpen(next) {
  open = next;
  el.island.setAttribute("aria-expanded", String(next));
  // Закрита панель «Класики» лише прозора, тож з фокуса її прибирає inert; картка має display: none.
  el.islandPanel.inert = !floating && !next;
  if (!floating) return;
  el.island.dataset.i18nTitle = next ? "island.collapse" : "island.expand";
  el.island.title = t(el.island.dataset.i18nTitle);
}

/** Зміна макета: капсула згортається без анімації, лишає старе місце чистою і стає на нове —
 *  у верхню панель або (з випливанням) у плаваючий шар. */
export function dockIsland(float) {
  if (float === floating) {
    closeIsland();
    return;
  }
  const { islandWrap: wrap } = el;
  stopShape();
  for (const animation of wrap.getAnimations({ subtree: true })) animation.cancel();
  slide = veil = null;
  wrap.classList.remove("open", "closing", "out");
  wrap.removeAttribute("style");
  floating = float;
  delete el.island.dataset.i18nTitle;
  markOpen(false);
  if (float) el.islandLayer.append(wrap);
  else document.querySelector(".top-right").before(wrap);
  // Спершу зміст нового вигляду — без руху, далі поява.
  visible = false;
  shownShape = shownText = "";
  const head = headOf();
  paintHead(head);
  if (float) {
    [shownShape, shownText] = [formOf(head), shapeOf(head.text)];
    wrap.classList.add("out");
    booted = !el.app.hidden;
    place();
  } else {
    shownText = head.text;
    el.island.title = head.text;
  }
  if (overdue) {
    overdue = false;
    idleIsland();
  }
}

/** Журнал під капсулою в панелі: рух — CSS-переходи. */
function setDockedOpen(next) {
  holdMotion(MOTION.modal);
  if (next) paintHistory();
  markOpen(next);
  el.islandRun.hidden = true;
  el.islandSum.hidden = false;
  el.islandWrap.classList.toggle("open", next);
  return true;
}

function setOpen(next) {
  if (open === next) return false;
  if (!floating) return setDockedOpen(next);
  holdMotion(MOTION.morph);
  const { islandWrap: wrap, islandPanel: panel } = el;
  const seen = open || wrap.classList.contains("closing") ? Number(getComputedStyle(panel).opacity) : 0;
  veil?.cancel();
  veil = null;
  markOpen(next);
  reshape(() => {
    wrap.classList.toggle("open", next);
    wrap.classList.toggle("closing", !next);
    if (next) paintBody();
  });
  // Ця форма вже показана: наступний відсоток не почне рух спочатку.
  shownShape = formOf(headOf());
  if (next) {
    veil = fadeIn(panel, seen);
    // Рядки — хвилею; картку, що ще не встигла згорнутися, вдруге не розсипаємо.
    if (!seen) cascade(cardRows());
  } else if (shape) veil = motion(panel, [{ opacity: seen }, { opacity: 0 }], MOTION.out, { fill: "forwards" });
  // «Скорочені»: розмір міняється одразу, картка лише проявляється.
  if (motionMode() === "reduced") motion(wrap, [{ opacity: 0 }, { opacity: 1 }], MOTION.out);
  if (!next && overdue) {
    overdue = false;
    idleIsland();
  }
  place();
  return true;
}

/** Видимі рядки картки згори вниз. */
function cardRows() {
  const { islandRun: run, islandSum: sum, islandLog: log } = el;
  const rows = run.hidden ? [] : [...run.children];
  if (!sum.hidden) rows.push(...[...sum.children].filter((node) => node !== log), ...log.children);
  return rows;
}

/** Повертає true, якщо картка була відкрита (для обробки Escape). */
export function closeIsland() {
  return setOpen(false);
}

export function toggleIsland() {
  setOpen(!open);
}
