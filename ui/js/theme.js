import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { esc } from "./util.js";

/* ═══════════════════════════ ПАЛІТРИ ═══════════════════════════ */

/** Акцентні палітри (id збігаються з `config::THEMES` у Rust). rgb — для напівпрозорих відтінків. */
export const THEMES = {
  emerald: { accent: "#3cc46f", hover: "#4ad27d", press: "#33ad61", ink: "#06170d", rgb: "60, 196, 111" },
  cobalt: { accent: "#4d8dff", hover: "#6a9fff", press: "#3f78e0", ink: "#04132e", rgb: "77, 141, 255" },
  amber: { accent: "#f0a73a", hover: "#f6b757", press: "#d6922c", ink: "#251602", rgb: "240, 167, 58" },
  ruby: { accent: "#e8457c", hover: "#ef6292", press: "#cc3a6b", ink: "#2b0613", rgb: "232, 69, 124" },
  amethyst: { accent: "#a47bff", hover: "#b593ff", press: "#8d63e6", ink: "#170834", rgb: "164, 123, 255" },
  graphite: { accent: "#cfd5dd", hover: "#e2e6eb", press: "#b6bdc7", ink: "#101317", rgb: "207, 213, 221" }
};
/** Миттєво перефарбовує весь інтерфейс: усі акцентні елементи беруть кольори з CSS-змінних. */
export function applyTheme(id) {
  const theme = THEMES[id] || THEMES.emerald;
  const style = document.documentElement.style;
  style.setProperty("--accent", theme.accent);
  style.setProperty("--accent-hover", theme.hover);
  style.setProperty("--accent-press", theme.press);
  style.setProperty("--accent-ink", theme.ink);
  style.setProperty("--accent-soft", `rgba(${theme.rgb}, 0.12)`);
  style.setProperty("--accent-line", `rgba(${theme.rgb}, 0.45)`);
  style.setProperty("--accent-faint", `rgba(${theme.rgb}, 0.04)`);
  document.documentElement.dataset.theme = THEMES[id] ? id : "emerald";
}
/** Сітка кольорових зразків (онбординг і Налаштування). */
export function renderThemeGrid(container, current) {
  if (!container) return;
  container.innerHTML = Object.entries(THEMES)
    .map(([id, theme]) => {
      const on = id === current;
      return `<button type="button" class="theme-swatch${on ? " on" : ""}" role="radio" aria-checked="${on}" data-theme="${id}" style="--sw:${theme.accent};--sw-ink:${theme.ink}"><i aria-hidden="true">${ICONS.check}</i><span>${esc(t("theme." + id))}</span></button>`;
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
