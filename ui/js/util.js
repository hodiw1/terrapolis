import { lang, t } from "./i18n.js";
import { MB } from "./state.js";

export function esc(value) {
  return String(value ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}
export function errText(error) {
  return String(error?.message ?? error ?? "").trim() || "Error";
}
export function formatSize(bytes) {
  if (!bytes && bytes !== 0) return "";
  const mb = bytes / MB;
  if (mb >= 1024) return (mb / 1024).toFixed(mb >= 10240 ? 0 : 1).replace(".", lang === "en" ? "." : ",") + " " + t("unit.gb");
  return Math.max(1, Math.round(mb)) + " " + t("unit.mb");
}
export function formatRam(mb) {
  const gb = Math.round((mb / 1024) * 10) / 10;
  const text = String(gb);
  return (lang === "en" ? text : text.replace(".", ",")) + " " + t("unit.gb");
}
export function loaderName(loader) {
  const names = { vanilla: "Vanilla", fabric: "Fabric", forge: "Forge", neoforge: "NeoForge", quilt: "Quilt", horizon: "Horizon (Rust)" };
  return names[String(loader || "").toLowerCase()] || loader || "";
}
/** Єдина версія Minecraft для Horizon (та сама — `HORIZON_MINECRAFT_VERSION` у `constants.rs`). */
export const HORIZON_MC = "26.3";
export const isHorizon = (loader) => String(loader || "").toLowerCase() === "horizon";
/** Чи запускає збірка .jar-моди: Vanilla і нативний Horizon — ні. */
export const runsJavaMods = (loader) => Boolean(loader) && loader !== "vanilla" && !isHorizon(loader);
/* Кольорові іконки завантажувачів (власні спрощені малюнки, не логотипи). */
const LOADER_ICONS = {
  vanilla:
    '<svg viewBox="0 0 24 24"><path fill="#6e4529" d="M21 7v10l-9 5V12z"/><path fill="#8a5a35" d="M3 7v10l9 5V12z"/><path fill="#5fb547" d="M12 2l9 5-9 5-9-5z"/><path fill="#4c9a38" d="M3 7l9 5v2.6L3 9.6z"/><path fill="#3f8530" d="M21 7l-9 5v2.6l9-5z"/></svg>',
  fabric:
    '<svg viewBox="0 0 24 24"><rect x="4.5" y="4.5" width="15" height="15" rx="2.5" transform="rotate(45 12 12)" fill="#dbd0b4" stroke="#38342a" stroke-width="1.4"/><rect x="7.3" y="7.3" width="9.4" height="9.4" rx="1.2" transform="rotate(45 12 12)" fill="none" stroke="#38342a" stroke-width="1.1" stroke-dasharray="1.6 1.4"/></svg>',
  forge:
    '<svg viewBox="0 0 24 24"><path fill="#8d99aa" d="M2 6h14c0 2.6 2.1 3.9 6 3.9v1.7c-3.6 0-6.4.9-8 2.4H9.2C7.6 12.4 5.2 11.2 2 10.8z"/><path fill="#6c7787" d="M9.2 14H14v3H9.2z"/><path fill="#4e5866" d="M6 17h11.2l1.6 3.2H4.4z"/></svg>',
  neoforge:
    '<svg viewBox="0 0 24 24"><path fill="#f0953f" d="M2 6h14c0 2.6 2.1 3.9 6 3.9v1.7c-3.6 0-6.4.9-8 2.4H9.2C7.6 12.4 5.2 11.2 2 10.8z"/><path fill="#cf6f26" d="M9.2 14H14v3H9.2z"/><path fill="#9c4f1b" d="M6 17h11.2l1.6 3.2H4.4z"/><path fill="#ffd27a" d="M19 1.5l.8 1.7 1.7.8-1.7.8-.8 1.7-.8-1.7-1.7-.8 1.7-.8z"/></svg>',
  quilt:
    '<svg viewBox="0 0 24 24"><rect x="3" y="3" width="8" height="8" rx="2" fill="#9b6fe0"/><rect x="13" y="3" width="8" height="8" rx="2" fill="#7a52c9"/><rect x="3" y="13" width="8" height="8" rx="2" fill="#7a52c9"/><rect x="13" y="13" width="8" height="8" rx="4" fill="#c4a8f3"/></svg>',
  horizon:
    '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#2b2f45"/><path fill="#f2a65a" d="M5.5 14a6.5 6.5 0 0 1 13 0z"/><path fill="#d1602f" d="M2.2 14h19.6a10 10 0 0 1-19.6 0z"/><path fill="#8f3b1d" d="M4 18h16a10 10 0 0 1-16 0z"/></svg>'
};
export function loaderIcon(loader, cls = "") {
  const key = String(loader || "vanilla").toLowerCase();
  return `<span class="ldr${cls ? " " + cls : ""}" title="${esc(loaderName(key))}">${LOADER_ICONS[key] || LOADER_ICONS.vanilla}</span>`;
}
export function formatCount(n) {
  if (n >= 1e6) return (Math.round(n / 1e5) / 10).toString().replace(".", lang === "en" ? "." : ",") + "M";
  if (n >= 1e3) return Math.round(n / 1e3) + "K";
  return String(n || 0);
}
