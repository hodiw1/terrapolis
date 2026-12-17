import { openContentDialog } from "./catalog.js";
import { closeAccountPop } from "./account.js";
import { invoke } from "./api.js";
import { storageGet, storageSet } from "./assets.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderHero } from "./hero.js";
import { t } from "./i18n.js";
import { availablePacks, kindOf, projectName } from "./instances.js";
import { dockIsland, setIsland } from "./island.js";
import { closeMenu } from "./menu.js";
import { MOTION, cascade, flip, glide, holdMotion, motion, siblings } from "./motion.js";
import { markTab, moveNavIndicator, switchTab } from "./render.js";
import { S, motionMode, reduceMotion } from "./state.js";
import { isRedesigned, setLayoutMode } from "./theme.js";
import { hideTip } from "./tooltip.js";
import { closeModal, isCatalogPage } from "./ui.js";
import { errText } from "./util.js";

/* ═══════════════════════════ МАКЕТ: «КЛАСИКА» / «ПЕРЕОФОРМЛЕНИЙ» ═══════════════════════════ */

// DOM, рендер і обробники — спільні для обох макетів: різницю малює блок [data-layout="redesigned"]
// у style.css. Тут — лише перемикання, рейка збірок унизу та сторінка «Каталог».

const LAYOUTS = ["classic", "redesigned"];

/* ─── перемикання ─── */

/** Знімок старого екрана тане поверх нового (View Transitions): без блимання й стрибків. */
function crossfade(change) {
  if (motionMode() === "none" || document.hidden || !document.startViewTransition) return change();
  holdMotion(MOTION.layout);
  const { ready, finished } = document.startViewTransition(change);
  // Швидкий другий клік пропускає першу анімацію — це не помилка.
  for (const step of [ready, finished]) step.catch(() => {});
}

function adopt(mode) {
  setLayoutMode(mode);
  dockIsland(mode === "redesigned");
  paintSwitch();
  // Не-passive слухач потрібен лише рейці: у класичному списку прокрутку веде сам браузер.
  el.instList[mode === "redesigned" ? "addEventListener" : "removeEventListener"]("wheel", onRailWheel, { passive: false });
  for (const close of [closeMenu, closeAccountPop, hideTip]) close();
  Dropdown.closeAll();
  if (isCatalogPage()) closeModal(null);
  syncNavTips();
  if (el.app.hidden) return;
  renderHero();
  moveNavIndicator(el.nav.querySelector(".nav-item.on"), false);
  revealActiveCard(false);
}

let saveTurn = Promise.resolve();
/** Макет змінюється одразу; у файл іде останній вибір, навіть якщо клацали кілька разів поспіль. */
function setLayout(mode) {
  const before = S.settings.layout_mode;
  if (!LAYOUTS.includes(mode) || mode === before) return;
  S.settings.layout_mode = mode;
  crossfade(() => adopt(mode));
  saveTurn = saveTurn.then(async () => {
    if (S.settings.layout_mode !== mode) return;
    try {
      await invoke("save_settings", { patch: { layout_mode: mode } });
    } catch (error) {
      if (S.settings.layout_mode === mode) {
        S.settings.layout_mode = before;
        crossfade(() => adopt(before));
      }
      setIsland("error", errText(error));
    }
  });
}
/** Макет із config.json: старт і повне скидання налаштувань. */
export function loadLayout() {
  if (!LAYOUTS.includes(S.settings.layout_mode)) S.settings.layout_mode = LAYOUTS[0];
  adopt(S.settings.layout_mode);
}
/** Обидва перемикачі: у верхній панелі та в налаштуваннях. */
function paintSwitch() {
  for (const button of document.querySelectorAll('[data-look="layout_mode"] [data-v]')) {
    const on = button.dataset.v === S.settings.layout_mode;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", String(on));
  }
}

/* ─── верхня панель ─── */

/** Ширина вікна в одиницях інтерфейсу: s — вкладки згортаються в іконки, l / xl — є місце на підписи перемикача. */
function fitBar() {
  const width = innerWidth / (Number(document.documentElement.style.getPropertyValue("--ui-scale")) || 1);
  const size = width < 1160 ? "s" : width < 1440 ? "m" : width < 1800 ? "l" : "xl";
  if (el.app.dataset.bar === size) return;
  el.app.dataset.bar = size;
  syncNavTips();
}
const changelogLabel = el.nav.querySelector('[data-tab="changelog"] [data-i18n]');
/** Підписи вкладок, згорнуті в іконки, показує підказка. */
export function syncNavTips() {
  // Для «Змін» у верхній панелі є місце на повну назву.
  changelogLabel.dataset.i18n = isRedesigned() ? "nav.changelogFull" : "nav.changelog";
  changelogLabel.textContent = t(changelogLabel.dataset.i18n);
  const folded = isRedesigned() && el.app.dataset.bar === "s";
  for (const item of el.nav.querySelectorAll(".nav-item")) {
    if (folded && !/^(home|catalog)$/.test(item.dataset.tab)) item.dataset.tip = item.querySelector("[data-i18n]").textContent;
    else delete item.dataset.tip;
  }
}

let catalogKnown = false;
/** «Каталог» наповнює власні збірки: зі збіркою проєкту вкладка згортається, а сусідні під'їжджають. */
export function syncCatalogTab(inst) {
  // Список ще вантажиться — яка збірка активна, невідомо.
  if (!S.view && !S.viewError) return;
  const tab = el.nav.querySelector('[data-tab="catalog"]');
  const folded = Boolean(inst && !inst.custom);
  if (tab.inert !== folded) {
    const fold = () => {
      // Згорнута вкладка тане на своєму місці, вже не займаючи його в рядку.
      tab.style.left = folded ? tab.offsetLeft + "px" : "";
      tab.classList.toggle("folded", folded);
      tab.inert = folded;
    };
    // Перший стан після запуску — без анімації.
    if (!catalogKnown) fold();
    else {
      flip(siblings(tab), fold);
      const [shown, gone] = [{ opacity: 1, transform: "none" }, { opacity: 0, transform: "scale(0.95)" }];
      motion(tab, folded ? [shown, gone] : [gone, shown], MOTION.layout);
    }
  }
  catalogKnown = true;
  if (folded && isCatalogPage()) switchTab("home");
}

/** «Каталог» — каталог готових збірок як сторінка під верхньою панеллю (та сама розмітка, що й вікно). */
export async function openCatalogPage() {
  if (isCatalogPage()) return;
  const page = openContentDialog("", "modpack", { page: true });
  markTab("catalog");
  await page;
  if (!isCatalogPage()) markTab(S.tab);
}

/* ─── рейка збірок ─── */

const FILTER_KEY = "tp.packFilter";
/** Вибір гравця; «Усі» — коли нічого не вибрано або вибрана категорія спорожніла. */
let wanted = storageGet(FILTER_KEY) || "all";
function setFilter(value) {
  if (el.instList.dataset.filter === value) return;
  el.instList.dataset.filter = value;
  for (const button of filterTabs()) {
    const on = button.dataset.filter === value;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", String(on));
  }
  el.instList.scrollLeft = 0;
}
const filterTabs = () => $("packFilter").querySelectorAll("[data-filter]");
/** Категорії, у яких є хоча б одна збірка (викликає renderList). */
export function syncFilters() {
  if (!S.view && !S.viewError) return;
  const filled = new Set((S.view?.instances || []).map(kindOf)).add("all");
  if (availablePacks().length) filled.add("friends");
  for (const button of filterTabs()) {
    const { filter } = button.dataset;
    button.hidden = !filled.has(filter);
    if (filter === "project") button.textContent = projectName();
  }
  // Список із диска ще неповний: вибір гравця не забуваємо, доки не прийде справжній.
  if (!filled.has(wanted) && S.view && !S.view.pending) {
    wanted = "all";
    storageSet(FILTER_KEY, wanted);
  }
  setFilter(filled.has(wanted) ? wanted : "all");
}

/** Куди їде рейка: кілька поштовхів коліщатка складаються в одну плавну прокрутку. */
let railTarget = 0;
let railMoving = false;
function scrollRail(left, smooth = true) {
  const rail = el.instList;
  const limit = rail.scrollWidth - rail.clientWidth;
  const next = Math.max(0, Math.min(limit, left));
  railTarget = next;
  if (Math.abs(next - rail.scrollLeft) < 1) return false;
  railMoving = true;
  rail.scrollTo({ left: next, behavior: smooth && !reduceMotion.matches ? "smooth" : "instant" });
  return true;
}
function onRailWheel(event) {
  // Горизонтальний жест тачпада й масштабування (Ctrl) браузер обробляє сам.
  if (event.ctrlKey || Math.abs(event.deltaX) >= Math.abs(event.deltaY)) return;
  const step = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? event.deltaY : event.deltaY * 40;
  if (scrollRail((railMoving ? railTarget : el.instList.scrollLeft) + step)) event.preventDefault();
}
/** Активна картка — у видимій частині рейки. */
export function revealActiveCard(smooth = true) {
  revealCard(el.instList.querySelector(".inst-card.on"), smooth);
}
function revealCard(card, smooth) {
  if (!card || !isRedesigned()) return;
  const rail = el.instList;
  const gap = 40;
  const left = card.offsetLeft - rail.offsetLeft;
  if (left - gap < rail.scrollLeft) scrollRail(left - gap, smooth);
  else if (left + card.offsetWidth + gap > rail.scrollLeft + rail.clientWidth) scrollRail(left + card.offsetWidth + gap - rail.clientWidth, smooth);
}

/** Категорію змінили: картки, що лишилися в рейці, з'являються хвилею. */
function waveRail() {
  // Поява першого списку вже позаду: інакше її анімація ожила б на картках, які щойно показали.
  el.instList.classList.remove("intro");
  cascade([...el.instList.querySelectorAll(".inst-card, .inst-cta, .inst-avail")].filter((node) => node.offsetWidth));
}

/** Підключається один раз (main.js). */
export function initLayout() {
  // Сегменти, вкладки вікон і фільтри: підкладка вибраного переїжджає з попереднього. Класи міняє обробник самого
  // перемикача, тож порівнюємо «до» (фаза захоплення) і «після» (найближчий кадр).
  document.addEventListener(
    "click",
    (event) => {
      const group = event.target.closest?.(".seg, .kind-tabs, .dock-tabs");
      const before = group?.querySelector("button.on");
      if (before) requestAnimationFrame(() => glide(before, group.querySelector("button.on")));
    },
    true
  );
  document.addEventListener("click", (event) => {
    const button = event.target.closest('[data-look="layout_mode"] [data-v]');
    if (button && S.settings) setLayout(button.dataset.v);
  });
  // Аватарка проєкту росте з масштабом інтерфейсу, тож спостерігач бачить і вікно, і масштаб.
  const sizes = new ResizeObserver(fitBar);
  for (const node of [el.app, $("topAvatar")]) sizes.observe(node);
  fitBar();
  el.instList.addEventListener("scrollend", () => (railMoving = false));
  // Tab і стрілки: браузер не докручує картку, видиму частково, і кільце фокуса обрізав би край рейки.
  el.instList.addEventListener("focusin", (event) => {
    if (event.target.matches(":focus-visible")) revealCard(event.target.closest("#instList > *, .inst-avail"), true);
  });
  setFilter("all");
  $("packFilter").addEventListener("click", (event) => {
    const button = event.target.closest("[data-filter]");
    if (!button) return;
    wanted = button.dataset.filter;
    const changed = wanted !== el.instList.dataset.filter;
    setFilter(wanted);
    storageSet(FILTER_KEY, wanted);
    revealActiveCard(false);
    if (changed) waveRail();
  });
}
