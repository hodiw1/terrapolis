import { closeAccountPop } from "./account.js";
import { renderAdmin } from "./admin.js";
import { invoke } from "./api.js";
import { syncSlideshow } from "./assets.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderHero } from "./hero.js";
import { DICT, applyI18n, lang, setCurrentLang } from "./i18n.js";
import { renderList, renderTop, scheduleServerPing, stopServerPing } from "./instances.js";
import { closeIsland, idleIsland, placeIsland, refreshIsland, silently } from "./island.js";
import { syncNavTips } from "./layout.js";
import { closeMenu } from "./menu.js";
import { MOTION, cascade, dismiss, fadeIn, glide, holdMotion, reveal, settled } from "./motion.js";
import { OB, paintMigration, paintRecoveryChoice, renderProjectList } from "./onboarding.js";
import { renderRamNote } from "./play.js";
import { renderProfiles } from "./profiles.js";
import { renderSteps } from "./progress.js";
import { loadChangelog, paintChangelog, renderProject } from "./project.js";
import { renderNickNote } from "./quick.js";
import { refreshSettings } from "./settings.js";
import { setSkinViewActive } from "./skin3d.js";
import { renderHeads } from "./skins.js";
import { loadSocial, markRequestsSeen, renderFriends, resetFriendsSig, syncFriendTicker } from "./social.js";
import { S, dormant } from "./state.js";
import { isRedesigned, onboardingThemes, renderThemeGrid } from "./theme.js";
import { dismissToast } from "./toast.js";
import { hideTip } from "./tooltip.js";
import { closeModal, isCatalogPage } from "./ui.js";
import { showUpdateToast } from "./updates.js";

export function updateCalm() {
  document.body.classList.toggle("calm", Boolean(S.running) || dormant());
  // Слайд-шоу фону: пауза у згорнутому вікні та під час гри, відновлення після повернення.
  syncSlideshow();
}
/* ═══════════════════════════ ВКЛАДКИ ═══════════════════════════ */

/** `spot` — пункт меню або вже прочитані його { offsetTop, offsetHeight }. */
export function moveNavIndicator(spot, smooth) {
  if (!spot) return;
  const { offsetTop, offsetHeight } = spot;
  el.navInd.style.transition = smooth ? "" : "none";
  el.navInd.style.height = offsetHeight + "px";
  el.navInd.style.transform = `translate3d(0, ${offsetTop}px, 0)`;
  // Перехід повертається після кадру з новою позицією — без примусового перерахунку.
  if (!smooth) requestAnimationFrame(() => requestAnimationFrame(() => (el.navInd.style.transition = "")));
}
/** Списки, які щоразу відкриваються хвилею (своя в кожному контейнері: видно той розділ, де зупинилася прокрутка). */
const WAVES = { settings: ".cards", friends: "#friendList", profiles: "#profileList" };
/** Прихована вкладка має display: none, тож після показу CSS-анімації всього її вмісту почалися б спочатку.
 *  Рухаються лише сама вкладка й хвиля карток, решта — вже на місці. */
function openContent(view) {
  const lists = WAVES[view.dataset.view];
  if (lists) for (const list of view.querySelectorAll(lists)) cascade(list.children);
  requestAnimationFrame(() => {
    for (const animation of view.getAnimations({ subtree: true })) {
      const { animationName, effect } = animation;
      // Список, який щойно побудовано, веде свою хвилю сам (клас появи й --stagger-i).
      const keep = animationName === "view-in" || (lists && animationName === "wave-in");
      if (animationName && !keep && Number.isFinite(effect.getComputedTiming().endTime)) animation.finish();
    }
  });
}
/** Куди їхати новій вкладці: 1 — її пункт у меню далі (нижче або праворуч), -1 — раніше. */
const directionTo = (from, to) => (from && to && (to.offsetLeft - from.offsetLeft || to.offsetTop - from.offsetTop) < 0 ? -1 : 1);
/** Підсвічує пункт меню; «Каталог» — сторінка, а не вкладка, тож S.tab він не змінює. */
export function markTab(name) {
  const before = el.nav.querySelector(".nav-item.on");
  for (const button of el.nav.querySelectorAll(".nav-item")) {
    const on = button.dataset.tab === name;
    button.classList.toggle("on", on);
    if (on) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
  // «Переоформлений»: підкладка — шар самого пункту, тож переїжджає з попереднього (у «Класиці» є .nav-ind).
  if (isRedesigned()) requestAnimationFrame(() => glide(before, el.nav.querySelector(".nav-item.on")));
  // Поза «Збірками» острів видно лише тоді, коли йому є що сказати.
  placeIsland();
}
export function switchTab(name, smooth = true) {
  // Геометрію пункту меню читаємо, поки DOM ще не чіпали: інакше посеред кадру — перерахунок.
  const target = el.nav.querySelector(`.nav-item[data-tab="${name}"]`);
  const spot = target ? { offsetTop: target.offsetTop, offsetHeight: target.offsetHeight } : null;
  const direction = directionTo(el.nav.querySelector(".nav-item.on"), target);
  const moved = S.tab !== name;
  holdMotion(MOTION.view);
  closeMenu();
  closeAccountPop();
  Dropdown.closeAll();
  hideTip();
  closeIsland();
  if (isCatalogPage()) closeModal(null);
  // Пішли з «Друзів» — показані там заявки вважаються переглянутими.
  if (S.tab === "friends" && name !== "friends") markRequestsSeen();
  S.tab = name;
  // Відновлення WebGL забирає кілька кадрів — лише після переходу; вихід звільняє контекст одразу.
  if (name === "profiles") settled().then(() => S.tab === "profiles" && setSkinViewActive(true));
  else setSkinViewActive(false);
  syncSlideshow();
  for (const view of document.querySelectorAll(".view")) {
    const on = view.dataset.view === name;
    const was = view.classList.contains("on");
    if (on) reveal(view);
    view.classList.toggle("on", on);
    view.inert = !on;
    if (on && moved) {
      view.parentElement.style.setProperty("--dir", direction);
      openContent(view);
    }
    // Попередня вкладка тане, доки нова проявляється.
    if (was && !on && smooth) dismiss(view, () => view.classList.remove("leaving"));
  }
  markTab(name);
  moveNavIndicator(spot, smooth);
  // Дешевий вміст малюється одразу; мережа, диск і 3D всередині цих функцій чекають кінця переходу.
  if (name === "settings") refreshSettings();
  if (name === "profiles") renderProfiles();
  if (name === "project") renderProject();
  if (name === "admin") renderAdmin();
  if (name === "changelog") loadChangelog();
  if (name === "home") settled().then(() => S.tab === "home" && scheduleServerPing(true));
  else stopServerPing();
  if (name === "friends") {
    renderFriends();
    loadSocial({ quiet: Boolean(S.social) });
  }
  syncFriendTicker();
}
/* ═══════════════════════════ МОВА ═══════════════════════════ */

export function setLang(next) {
  if (!DICT[next] || next === lang) return;
  setCurrentLang(next);
  if (S.settings) S.settings.ui_lang = next;
  Dropdown.closeAll();
  hideTip();
  applyI18n();
  // Сповіщення про оновлення — новою мовою (якщо зараз нічого не завантажується).
  const updateToast = $("toast-update");
  if (updateToast && S.update?.release && S.busy !== "update") {
    dismissToast(updateToast, true);
    showUpdateToast(S.update, { silent: true });
  }
  if (!el.onboarding.hidden) {
    renderProjectList();
    renderThemeGrid(el.obThemes, OB.theme, onboardingThemes(OB.theme));
    if (OB.step === 3) paintMigration();
    else if (OB.step === 1 && OB.recovery) paintRecoveryChoice();
  }
  silently(renderAll);
  // М'яка поява після заміни текстів: кліки не блокуються.
  fadeIn(el.app.hidden ? el.onboarding : el.app, 0.3);
  if (!el.modal.hidden) fadeIn(el.modalText, 0.3);
  invoke("save_settings", { patch: { ui_lang: next } }).catch(() => {});
}

function renderAll() {
  if (el.app.hidden) return;
  renderTop();
  syncNavTips();
  renderNickNote();
  renderList();
  renderHero();
  if (S.tab === "settings") refreshSettings();
  if (S.tab === "profiles") renderProfiles();
  if (S.tab === "project") renderProject();
  if (S.tab === "admin") renderAdmin();
  if (S.tab === "changelog") paintChangelog();
  if (S.tab === "friends") {
    resetFriendsSig();
    renderFriends();
  }
  renderHeads();
  renderSteps();
  renderRamNote();
  idleIsland();
  refreshIsland();
  const active = el.nav.querySelector(".nav-item.on");
  requestAnimationFrame(() => moveNavIndicator(active, false));
}
