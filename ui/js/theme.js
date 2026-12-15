import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { motionMode, setMotionMode } from "./state.js";
import { esc } from "./util.js";

/* ═══════════════════════════ КОЛІР ═══════════════════════════ */

const WHITE = [255, 255, 255];
const BLACK = [0, 0, 0];

/** `#rgb` / `#rrggbb` (з `#` чи без) → `#rrggbb`, інакше "" (як `appearance::normalize_hex` у Rust). */
export function normalizeHex(raw) {
  const digits = String(raw ?? "").trim().replace(/^#/, "");
  if (!/^([0-9a-f]{3}|[0-9a-f]{6})$/i.test(digits)) return "";
  const full = digits.length === 3 ? [...digits].map((c) => c + c).join("") : digits;
  return "#" + full.toLowerCase();
}
const toRgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
const toHex = (rgb) => "#" + rgb.map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");
const mix = (from, to, share) => from.map((v, i) => v + (to[i] - v) * share);

/** Відносна яскравість за WCAG 2.x. */
function luminance(rgb) {
  const [r, g, b] = rgb.map((v) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
export function contrast(a, b) {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
/** Найменший зсув кольору до `toward`, за якого контраст до кожного тла не нижчий за `min`. */
function fit(rgb, grounds, min, toward) {
  for (let share = 0; share < 1; share += 0.02) {
    const next = mix(rgb, toward, share).map(Math.round);
    if (grounds.every((ground) => contrast(next, ground) >= min)) return next;
  }
  return toward;
}

/* ═══════════════════════════ ПАЛІТРИ ═══════════════════════════ */

/** Акцентні палітри (id і порядок збігаються з `config::THEMES` у Rust). `accent` — для темної теми,
 *  `light` — для світлої; решту відтінків (наведення, текст, рамки) обчислює `accentTokens`. */
export const THEMES = {
  emerald: { accent: "#3cc46f", hover: "#4ad27d", press: "#33ad61", ink: "#06170d", light: "#16a34a" },
  cobalt: { accent: "#4d8dff", hover: "#6a9fff", press: "#3f78e0", ink: "#04132e", light: "#2563eb" },
  amber: { accent: "#f0a73a", hover: "#f6b757", press: "#d6922c", ink: "#251602", light: "#c77a0a" },
  ruby: { accent: "#f43f5e", light: "#e11d48" },
  amethyst: { accent: "#a47bff", hover: "#b593ff", press: "#8d63e6", ink: "#170834", light: "#7c3aed" },
  graphite: { accent: "#cfd5dd", hover: "#e2e6eb", press: "#b6bdc7", ink: "#101317", light: "#475569" },
  ocean: { accent: "#22b8cf", light: "#0891b2" },
  sakura: { accent: "#f78fb3", light: "#d6437a" },
  mint: { accent: "#7ce0c3", light: "#0f9b7a" },
  indigo: { accent: "#7c83ff", light: "#4f46e5" },
  terracotta: { accent: "#e07a5f", light: "#b5502f" },
  mono: { accent: "#f4f4f5", light: "#27272a" }
};
export const DEFAULT_THEME = "emerald";
export const CUSTOM_THEME = "custom";
/** Скільки палітр показує майстер першого запуску: решта — у налаштуваннях. */
const ONBOARDING_THEMES = 6;

/** Поверхні, на яких акцент має бути видимим (збігаються зі `style.css`). */
const GROUND = {
  dark: { panel: toRgb("#14171c"), raised: toRgb("#1a1e24"), toward: WHITE },
  light: { panel: toRgb("#ffffff"), raised: toRgb("#e8ecf2"), toward: BLACK }
};
const SOFT = 0.12;

/** Усі похідні одного акценту. Заливка — контраст від 3 : 1 до панелі (вимога WCAG до елементів
 *  керування), текст — від 4.5 : 1, зокрема й на м'якому акцентному тлі; `ink` — темний або білий,
 *  залежно від того, що читається краще. */
export function accentTokens(id, customAccent, scheme) {
  const palette = THEMES[id];
  const base = toRgb(palette ? (scheme === "light" ? palette.light : palette.accent) : normalizeHex(customAccent) || THEMES[DEFAULT_THEME].accent);
  const { panel, raised, toward } = GROUND[scheme];
  // Готові відтінки темної теми лишаються точно такими, як були.
  const exact = scheme === "dark" ? palette || {} : {};
  const accent = fit(base, [panel], 3, toward);
  const deepInk = mix(accent, BLACK, 0.9).map(Math.round);
  const best = contrast(deepInk, accent) >= contrast(WHITE, accent) ? deepInk : WHITE;
  const ink = exact.ink ? toRgb(exact.ink) : contrast(best, accent) >= 4.5 ? best : BLACK;
  // Наведення відводить заливку від кольору напису: контраст тільки зростає.
  const away = luminance(ink) > 0.5 ? BLACK : WHITE;
  const text = fit(accent, [panel, raised, mix(raised, accent, SOFT)], 4.5, toward);
  const alpha = (a) => `rgba(${accent.join(", ")}, ${a})`;
  return {
    adjusted: toHex(accent) !== toHex(base),
    inkTone: luminance(ink) > 0.5 ? "light" : "dark",
    ratio: contrast(ink, accent),
    vars: {
      "--accent": toHex(accent),
      "--accent-hover": exact.hover || toHex(mix(accent, away, 0.12)),
      "--accent-press": exact.press || toHex(mix(accent, BLACK, 0.1)),
      "--accent-ink": toHex(ink),
      "--accent-text": toHex(text),
      "--accent-soft": alpha(SOFT),
      "--accent-line": alpha(scheme === "light" ? 0.5 : 0.45),
      "--accent-faint": alpha(scheme === "light" ? 0.06 : 0.04)
    }
  };
}

/* ═══════════════════════════ ЗАСТОСУВАННЯ ═══════════════════════════ */

/** Стандартний вигляд (збігається з `Appearance::default` у Rust). */
export const LOOK_DEFAULT = Object.freeze({
  theme_mode: "dark",
  backdrop_material: "solid",
  glass_mode: "off",
  custom_accent: "",
  corner_radius: "default",
  ui_density: "comfortable",
  ui_scale: 100,
  hero_dim: "medium",
  hero_accent: true,
  card_style: "filled",
  motion_mode: "full"
});

const MIRROR_KEY = "terrapolis.look";
const systemDark = matchMedia("(prefers-color-scheme: dark)");
const now = {
  theme: DEFAULT_THEME,
  // Макет — окреме поле config.json: ні палітра, ні стилі в один клік його не змінюють.
  layout: document.documentElement.dataset.layout || "classic",
  look: { ...LOOK_DEFAULT },
  // Матеріал, який справді показує Windows (до відповіді Rust — з минулого запуску).
  material: document.documentElement.dataset.material || "solid"
};
const schemeWatchers = new Set();

/** Тема, що діє зараз: `dark` або `light`. */
export function currentScheme() {
  if (now.look.theme_mode === "system") return systemDark.matches ? "dark" : "light";
  return now.look.theme_mode === "light" ? "light" : "dark";
}
/** Викликається, коли Windows змінила тему, а лаунчер за нею стежить. */
export function onSchemeChange(watcher) {
  schemeWatchers.add(watcher);
}
systemDark.addEventListener("change", () => {
  if (now.look.theme_mode !== "system") return;
  paint();
  for (const watcher of schemeWatchers) watcher();
});

function paint() {
  const root = document.documentElement;
  const { theme, look, material, layout } = now;
  const scheme = currentScheme();
  setMotionMode(look.motion_mode);
  const attrs = {
    layout,
    material,
    glass: look.glass_mode,
    corners: look.corner_radius,
    density: look.ui_density,
    cards: look.card_style,
    "hero-dim": look.hero_dim,
    "hero-accent": look.hero_accent ? "on" : "off",
    motion: motionMode()
  };
  const shared = { "--ui-scale": String(look.ui_scale / 100) };
  const vars = {
    dark: { ...shared, ...accentTokens(theme, look.custom_accent, "dark").vars },
    light: { ...shared, ...accentTokens(theme, look.custom_accent, "light").vars }
  };
  root.setAttribute("data-scheme", scheme);
  for (const [name, value] of Object.entries(attrs)) root.setAttribute("data-" + name, value);
  for (const [name, value] of Object.entries(vars[scheme])) root.style.setProperty(name, value);
  try {
    // Копія для prepaint.js: наступний запуск починається одразу з цього вигляду.
    localStorage.setItem(MIRROR_KEY, JSON.stringify({ v: 1, mode: look.theme_mode, attrs, vars }));
  } catch {
    /* сховище недоступне — вигляд з'явиться після відповіді Rust */
  }
}
/** Миттєво перефарбовує весь інтерфейс: усі акцентні елементи беруть кольори з CSS-змінних. */
export function applyTheme(id) {
  now.theme = isKnownTheme(id) ? id : DEFAULT_THEME;
  paint();
}
/** Палітра разом з усім виглядом (`Appearance` із config.json). */
export function applyLook(id, look) {
  now.look = { ...LOOK_DEFAULT, ...look };
  applyTheme(id);
}
/** Матеріал, який застосувала Windows: лише за ним корінь сторінки стає напівпрозорим. */
export function setMaterial(material) {
  if (now.material === material) return;
  now.material = material;
  paint();
}
export function setLayoutMode(mode) {
  now.layout = mode;
  paint();
}
export const isRedesigned = () => now.layout === "redesigned";
export function isKnownTheme(id) {
  return Object.hasOwn(THEMES, id) || (id === CUSTOM_THEME && Boolean(normalizeHex(now.look.custom_accent)));
}

/* ═══════════════════════════ ЗРАЗКИ ПАЛІТР ═══════════════════════════ */

/** Палітри для майстра першого запуску; обрана раніше завжди серед них. */
export function onboardingThemes(current) {
  const ids = Object.keys(THEMES).slice(0, ONBOARDING_THEMES);
  if (isKnownTheme(current) && !ids.includes(current)) ids[ids.length - 1] = current;
  return ids;
}
/** Сітка кольорових зразків (онбординг і Налаштування). */
export function renderThemeGrid(container, current, ids = Object.keys(THEMES)) {
  if (!container) return;
  const scheme = currentScheme();
  container.innerHTML = ids
    .map((id) => {
      const on = id === current;
      const { vars } = accentTokens(id, now.look.custom_accent, scheme);
      return `<button type="button" class="theme-swatch${on ? " on" : ""}" role="radio" aria-checked="${on}" data-theme="${id}" style="--sw:${vars["--accent"]};--sw-ink:${vars["--accent-ink"]}"><i aria-hidden="true">${ICONS.check}</i><span>${esc(t("theme." + id))}</span></button>`;
    })
    .join("");
}
export function markTheme(container, current) {
  for (const button of container?.querySelectorAll("[data-theme]") || []) {
    const on = button.dataset.theme === current;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", String(on));
  }
}
