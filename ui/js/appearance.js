import { invoke } from "./api.js";
import { $, el } from "./dom.js";
import { lang, t } from "./i18n.js";
import { setIsland } from "./island.js";
import { loadLayout } from "./layout.js";
import { S } from "./state.js";
import { CUSTOM_THEME, DEFAULT_THEME, LOOK_DEFAULT, THEMES, accentTokens, applyLook, currentScheme, markTheme, normalizeHex, onSchemeChange, renderThemeGrid, setMaterial } from "./theme.js";
import { errText } from "./util.js";

/* ═══════════════════════════ ЗОВНІШНІЙ ВИГЛЯД ═══════════════════════════ */

// Зміна видна одразу: спершу CSS-змінні, далі вікно (Rust) і збереження. `S.settings.theme` та
// `S.settings.appearance` міняє лише цей модуль, тож запізніла відповідь бекенда їх не відкотить.

/** Стилі в один клік. Щільність, масштаб, анімації та власний колір вони не чіпають. */
const STYLES = {
  graphite: { theme: "emerald" },
  mica: { theme: "cobalt", theme_mode: "system", backdrop_material: "mica" },
  frosted: { theme: "ocean", theme_mode: "light", glass_mode: "medium", corner_radius: "soft", hero_dim: "light", card_style: "glass" },
  midnight: { theme: "indigo", backdrop_material: "acrylic", glass_mode: "subtle", hero_dim: "deep", card_style: "glass" },
  alabaster: { theme: "mono", theme_mode: "light", hero_dim: "light", hero_accent: false, card_style: "outlined" }
};
const STYLE_FIELDS = ["theme_mode", "backdrop_material", "glass_mode", "corner_radius", "hero_dim", "hero_accent", "card_style"];
/** Перша збірка Windows, де матеріал працює (збігається з `appearance.rs`). */
const MATERIAL_BUILD = { mica: 22000, mica_alt: 22621, acrylic: 22621 };

const look = () => ({ ...LOOK_DEFAULT, ...S.settings?.appearance });
let materials = null;
/** Недоступний матеріал, який щойно намагалися ввімкнути: підказка пояснює чому. */
let refused = "";

const supports = (material) => material === "solid" || !materials || materials.supported.includes(material);

/* ─── вікно ─── */

let windowTurn = Promise.resolve();
let windowJob = 0;
/** Тема рамки й матеріал. Прозорим корінь сторінки стає лише після того, як Windows увімкнула
 *  матеріал, а суцільним — ще до його вимкнення: порожнього чорного тла не видно ніколи. */
function syncWindow() {
  const job = ++windowJob;
  if (look().backdrop_material === "solid") setMaterial("solid");
  windowTurn = windowTurn.then(async () => {
    if (job !== windowJob) return;
    const { theme_mode, backdrop_material } = look();
    let material = "solid";
    try {
      material = (await invoke("apply_window_appearance", { themeMode: theme_mode, backdropMaterial: backdrop_material })).material;
    } catch (error) {
      console.error(error);
    }
    if (job === windowJob) setMaterial(material);
  });
}

/* ─── збереження ─── */

const SAVE_DELAY = 350;
/** Останній вигляд, який точно у файлі: до нього повертаємося, якщо запис не вдався. */
let saved = null;
let saveTimer = 0;
let saving = false;
let dirty = false;

async function flush() {
  clearTimeout(saveTimer);
  if (saving || !dirty) return;
  saving = true;
  dirty = false;
  const sent = { theme: S.settings.theme, appearance: S.settings.appearance };
  try {
    await invoke("save_settings", { patch: sent });
    saved = sent;
  } catch (error) {
    if (!dirty) {
      adopt(saved.theme, saved.appearance);
      syncWindow();
    }
    setIsland("error", errText(error));
  }
  saving = false;
  if (dirty) flush();
}

/* ─── зміна ─── */

function adopt(theme, appearance) {
  S.settings.theme = theme;
  S.settings.appearance = appearance;
  applyLook(theme, appearance);
  paint();
}
/** `lazy` — поки колір тягнуть у палітрі: екран оновлюється одразу, а файл — після паузи. */
function change(patch, { theme = S.settings.theme, lazy = false } = {}) {
  const before = look();
  if (!dirty && !saving) saved = { theme: S.settings.theme, appearance: before };
  adopt(theme, { ...before, ...patch });
  if (before.theme_mode !== S.settings.appearance.theme_mode || before.backdrop_material !== S.settings.appearance.backdrop_material) syncWindow();
  dirty = true;
  clearTimeout(saveTimer);
  if (lazy) saveTimer = setTimeout(flush, SAVE_DELAY);
  else flush();
}
/** Набір полів стилю; недоступний на цій Windows матеріал замінює суцільний фон. */
function styleLook(id) {
  const { theme, ...fields } = STYLES[id];
  const patch = Object.fromEntries(STYLE_FIELDS.map((field) => [field, fields[field] ?? LOOK_DEFAULT[field]]));
  if (!supports(patch.backdrop_material)) patch.backdrop_material = "solid";
  return { theme, patch };
}

/* ─── малювання розділу ─── */

let gridSig = "";
function paintPalette(current) {
  const { custom_accent } = current;
  const theme = S.settings.theme;
  const sig = [lang, currentScheme(), custom_accent].join();
  if (sig !== gridSig || !el.themeGrid.firstChild) {
    gridSig = sig;
    renderThemeGrid(el.themeGrid, theme, [...Object.keys(THEMES), ...(custom_accent ? [CUSTOM_THEME] : [])]);
  } else markTheme(el.themeGrid, theme);

  const custom = theme === CUSTOM_THEME;
  const accent = accentTokens(theme, custom_accent, currentScheme());
  $("accentCustom").classList.toggle("on", custom);
  const shown = custom_accent || accent.vars["--accent"];
  if ($("accentColor").value !== shown) $("accentColor").value = shown;
  const hex = $("accentHex");
  if (document.activeElement !== hex) hex.value = custom_accent;
  const parts = custom ? [t(accent.inkTone === "light" ? "look.inkLight" : "look.inkDark", { ratio: accent.ratio.toFixed(1) })] : [t("theme.hint")];
  if (custom && accent.adjusted) parts.push(t("look.adjusted"));
  paintAccentHint(parts.join(" "));
}
function paintAccentHint(text, warn = false) {
  const hint = $("accentHint");
  hint.textContent = text;
  hint.classList.toggle("warn", warn);
}
function paintMaterial(current) {
  const hint = $("materialHint");
  const wanted = refused || current.backdrop_material;
  const blocked = !supports(wanted);
  for (const button of document.querySelectorAll('[data-look="backdrop_material"] [data-v]')) {
    const off = !supports(button.dataset.v);
    button.classList.toggle("off", off);
    button.setAttribute("aria-disabled", String(off));
  }
  hint.textContent = blocked ? t("look.material.unsupported", { name: t("look.material." + wanted + "Name"), need: MATERIAL_BUILD[wanted], build: materials.build || "—" }) : t("look.material." + wanted + "Hint");
  hint.classList.toggle("warn", blocked);
}
function paint() {
  const current = look();
  for (const group of document.querySelectorAll('#settings-appearance [data-look]:not([data-look="layout_mode"])')) {
    const value = String(current[group.dataset.look]);
    for (const button of group.querySelectorAll("[data-v]")) {
      const on = button.dataset.v === value;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", String(on));
    }
  }
  $("heroAccent").checked = current.hero_accent;
  for (const button of document.querySelectorAll("#lookPresets [data-style]")) {
    const { theme, patch } = styleLook(button.dataset.style);
    const on = S.settings.theme === theme && STYLE_FIELDS.every((field) => patch[field] === current[field]);
    button.classList.toggle("on", on);
    button.setAttribute("aria-pressed", String(on));
  }
  paintMaterial(current);
  paintPalette(current);
}

/* ─── точки входу ─── */

/** Вигляд із config.json: старт і повне скидання технічних налаштувань. */
export function loadAppearance() {
  dirty = false;
  clearTimeout(saveTimer);
  S.settings.appearance = look();
  applyLook(S.settings.theme, S.settings.appearance);
  loadLayout();
  syncWindow();
}
/** Вкладку «Налаштування» відкрито або змінилася мова. */
export async function refreshAppearance() {
  refused = "";
  paint();
  if (materials) return;
  try {
    materials = await invoke("get_supported_window_materials");
    paint();
  } catch (error) {
    console.error(error);
  }
}
function onHex({ commit }) {
  const input = $("accentHex");
  const raw = input.value.trim();
  const hex = normalizeHex(raw);
  // Під час набору приймаємо лише повний код: «#12a» ще може бути початком «#12ab34».
  if (hex && (commit || raw.replace(/^#/, "").length === 6)) {
    if (hex !== look().custom_accent || S.settings.theme !== CUSTOM_THEME) change({ custom_accent: hex }, { theme: CUSTOM_THEME });
    if (commit) input.value = hex;
  } else if (commit && raw) paintAccentHint(t("look.hexBad"), true);
  else if (commit) input.value = look().custom_accent;
}
/** Підключається один раз (main.js). */
export function initAppearance() {
  const section = $("settings-appearance");
  section.addEventListener("click", (event) => {
    if (!S.settings) return;
    const style = event.target.closest("[data-style]");
    if (style) {
      const { theme, patch } = styleLook(style.dataset.style);
      refused = "";
      return change(patch, { theme });
    }
    const swatch = event.target.closest("[data-theme]");
    if (swatch) {
      if (swatch.dataset.theme !== S.settings.theme) change({}, { theme: swatch.dataset.theme });
      return;
    }
    const button = event.target.closest("[data-look] [data-v]");
    if (!button) return;
    const field = button.closest("[data-look]").dataset.look;
    // Макет перемикає layout.js — і тут, і у верхній панелі.
    if (field === "layout_mode") return;
    const value = field === "ui_scale" ? Number(button.dataset.v) : button.dataset.v;
    if (field === "backdrop_material") {
      refused = supports(value) ? "" : value;
      if (refused) return paintMaterial(look());
    }
    if (look()[field] !== value) change({ [field]: value });
    else paintMaterial(look());
  });
  $("heroAccent").addEventListener("change", (event) => change({ hero_accent: event.target.checked }));
  $("accentColor").addEventListener("input", (event) => {
    const hex = normalizeHex(event.target.value);
    if (hex) change({ custom_accent: hex }, { theme: CUSTOM_THEME, lazy: true });
  });
  $("accentColor").addEventListener("change", flush);
  $("accentHex").addEventListener("input", () => onHex({ commit: false }));
  $("accentHex").addEventListener("change", () => onHex({ commit: true }));
  $("accentHex").addEventListener("keydown", (event) => {
    if (event.key === "Enter") onHex({ commit: true });
  });
  $("lookReset").addEventListener("click", () => {
    refused = "";
    change({ ...LOOK_DEFAULT }, { theme: DEFAULT_THEME });
    setIsland("ok", t("look.resetDone"));
  });
  // Windows змінила тему: рамка, матеріал і зразки палітри — слідом за сторінкою.
  onSchemeChange(() => {
    syncWindow();
    if (S.settings && S.tab === "settings") paint();
  });
}
