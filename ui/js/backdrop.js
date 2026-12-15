import { closeAccountPop } from "./account.js";
import { invoke } from "./api.js";
import { BACKDROPS, backdropThumb, canPickBackdrop, paintHeroImage } from "./assets.js";
import { $, el } from "./dom.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { setIsland } from "./island.js";
import { showMenu } from "./menu.js";
import { S, current } from "./state.js";
import { isCatalogPage } from "./ui.js";
import { errText } from "./util.js";

/* ═══════════════════════════ СТАНДАРТНИЙ ФОН (ПКМ ПО ФОНУ) ═══════════════════════════ */

// Вибір спільний для всіх збірок без власного фону — як і «Затемнення банера»: лежить у config.json.

/** Слайд-шоу — прапорці (хто в циклі), один фон — перемикач. */
function paint() {
  const { mode, pool, active } = S.settings.hero_backdrop;
  const show = mode === "slideshow";
  for (const button of el.heroMenu.querySelectorAll("[data-mode]")) {
    const on = button.dataset.mode === mode;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", String(on));
  }
  for (const button of el.heroMenu.querySelectorAll("[data-bg]")) {
    const id = button.dataset.bg;
    const on = show ? pool.includes(id) : id === active;
    button.classList.toggle("on", on);
    button.setAttribute("role", show ? "menuitemcheckbox" : "menuitemradio");
    button.setAttribute("aria-checked", String(on));
    // Останній фон у циклі не знімається: слайд-шоу не може бути порожнім.
    button.setAttribute("aria-disabled", String(show && on && pool.length === 1));
  }
  const hint = $("bgHint");
  hint.dataset.i18n = show ? "bg.slideshowHint" : "bg.singleHint";
  hint.textContent = t(hint.dataset.i18n);
}

let stored = null;
let saveTurn = Promise.resolve();
function apply(next) {
  S.settings.hero_backdrop = next;
  paint();
  paintHeroImage(current());
}
/** Фон змінюється одразу; у файл іде останній вибір, навіть якщо клацали кілька разів поспіль. */
function choose(patch) {
  const next = { ...S.settings.hero_backdrop, ...patch };
  stored ??= S.settings.hero_backdrop;
  apply(next);
  saveTurn = saveTurn.then(async () => {
    if (S.settings.hero_backdrop !== next) return;
    try {
      await invoke("save_settings", { patch: { hero_backdrop: next } });
      stored = next;
    } catch (error) {
      if (S.settings.hero_backdrop === next) apply(stored);
      setIsland("error", errText(error));
    }
  });
}

function onPick(event) {
  const button = event.target.closest("button");
  if (!button || button.getAttribute("aria-disabled") === "true") return;
  const { mode, pool } = S.settings.hero_backdrop;
  const { mode: nextMode, bg } = button.dataset;
  if (nextMode) choose({ mode: nextMode });
  else if (mode === "single") choose({ active: bg });
  else choose({ pool: BACKDROPS.filter((id) => (id === bg ? !pool.includes(id) : pool.includes(id))) });
}

function onContextMenu(event) {
  // ПКМ по кнопках і панелі прогресу — не по фону; клавіша меню (button ≠ 2) працює з будь-якого місця.
  if (event.button === 2 && event.target.closest("button, a, input, .progress")) return;
  if (!S.settings || isCatalogPage() || !canPickBackdrop(current())) return;
  closeAccountPop();
  paint();
  showMenu(el.heroMenu, null, { x: event.clientX, y: event.clientY });
}

/** Підключається один раз (main.js), до applyI18n — підписи розставить вона. */
export function initBackdrop() {
  $("bgList").innerHTML = BACKDROPS.map(
    (id) => `<button type="button" data-bg="${id}"><img src="${backdropThumb(id)}" alt="" loading="lazy" draggable="false"><span data-i18n="bg.${id}"></span><i aria-hidden="true">${ICONS.check}</i></button>`
  ).join("");
  el.hero.addEventListener("contextmenu", onContextMenu);
  el.heroMenu.addEventListener("click", onPick);
}
