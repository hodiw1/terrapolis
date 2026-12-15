import { syncSlideshow } from "./assets.js";
import { el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { MOTION, conceal, holdMotion, isShown, reveal } from "./motion.js";
import { hideTip } from "./tooltip.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ ЛЮДСЬКІ ПОМИЛКИ ═══════════════════════════ */

const ERROR_RULES = [
  [/os error 112|not enough space|no space left|недостатньо місця/i, "err.disk"],
  [/os error 5\b|os error 32\b|access is denied|permission denied|відмовлено в доступі|being used by another process/i, "err.access"],
  [/контрольна сума|checksum|hash mismatch/i, "err.corrupt"],
  [/\b451\b/, "err.blocked"],
  [/\b(403|429)\b|rate limit/i, "err.rateLimit"],
  [/\b404\b/, "err.notFound"],
  [/server error|\b50[0-9]\b/i, "err.server"],
  [/timed out|timeout/i, "err.timeout"],
  [/error sending request|dns error|failed to lookup|connection refused|connection reset|connect error|network is unreachable|os error 1100[1-4]|os error 1006[0-5]/i, "err.offline"]
];
/** Технічну помилку (Rust/HTTP) перекладаємо людською мовою; оригінал — у «подробицях». */
function humanError(error) {
  const raw = errText(error);
  for (const [pattern, key] of ERROR_RULES) {
    if (pattern.test(raw)) return { text: t(key), raw };
  }
  return { text: raw, raw: "" };
}
export function errHuman(error) {
  return humanError(error).text;
}
/* ═══════════════════════════ МОДАЛЬНЕ ВІКНО ═══════════════════════════ */

let modalResolve = null;
let modalReturnFocus = null;
/** Каталог готових збірок відкрито сторінкою під верхньою панеллю (макет «Переоформлений»). */
export const isCatalogPage = () => el.modal.hasAttribute("data-page") && isShown(el.modal);
export function closeModal(result) {
  if (!isShown(el.modal)) return;
  holdMotion(MOTION.out);
  const resolve = modalResolve;
  modalResolve = null;
  Dropdown.closeAll();
  hideTip();
  conceal(el.modal, () => {
    el.modal.classList.remove("xl");
    el.modal.dataset.kind = "";
    syncSlideshow();
    modalReturnFocus?.focus?.();
  });
  resolve?.(result);
}
/**
 * openModal({icon, tone, title, html, buttons:[{id,label,kind,left,onClick}]}) → Promise<id|null>
 * onClick може повернути false, щоб вікно лишилося відкритим. `page` — сторінка, а не вікно:
 * живе всередині .app, тож верхня панель, острів і меню лишаються над нею та доступними.
 */
export function openModal({ icon = "", tone = "", title, html, buttons, wide = false, xl = false, kind = "", page = false }) {
  if (modalResolve) closeModal(null);
  // Відповіді мережі для вмісту вікна почекають, доки воно з'явиться.
  holdMotion(MOTION.modal);
  if (el.modal.hidden) modalReturnFocus = document.activeElement;
  el.modalIcon.innerHTML = ICONS[icon] || "";
  el.modalIcon.className = "modal-icon" + (tone ? " " + tone : "");
  el.modalTitle.textContent = title;
  el.modalText.innerHTML = !html ? "" : html.trim().startsWith("<p") ? html : `<p>${html}</p>`;
  el.modalActions.innerHTML = "";
  let primary = null;
  for (const spec of buttons) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "btn " + ({ primary: "btn-primary", danger: "btn-danger-solid", ghost: "btn-ghost" }[spec.kind] || "btn-ghost") + (spec.left ? " left" : "") + (spec.wide ? " wide" : "");
    button.textContent = spec.label;
    let running = false;
    button.addEventListener("click", async () => {
      // Подвійний клік, доки дія ще триває, не запускає її вдруге.
      if (running) return;
      if (spec.onClick) {
        running = true;
        let keep = false;
        try {
          keep = (await spec.onClick(button)) === false;
        } finally {
          running = false;
        }
        if (keep) return;
      }
      // Поки дія тривала, це вікно могли закрити й відкрити інше — чуже не чіпаємо.
      if (button.isConnected) closeModal(spec.id);
    });
    el.modalActions.append(button);
    if (spec.kind === "primary" || spec.kind === "danger") primary = button;
  }
  el.modal.classList.toggle("wide", wide || xl);
  el.modal.classList.toggle("xl", xl);
  el.modal.dataset.kind = kind;
  el.modal.toggleAttribute("data-page", page);
  const home = page ? el.app : document.body;
  if (el.modal.parentNode !== home) home.append(el.modal);
  const card = el.modal.querySelector(".modal-card");
  card.setAttribute("aria-modal", String(!page));
  // Нове вікно під час закриття попереднього скасовує його приховування.
  reveal(el.modal);
  syncSlideshow();
  el.modalText.scrollTop = 0;
  card.scrollTop = 0;
  (primary || el.modalActions.lastElementChild)?.focus();
  return new Promise((resolve) => (modalResolve = resolve));
}
export function confirmDialog({ icon, tone, title, html, ok, danger }) {
  return openModal({
    icon,
    tone,
    title,
    html,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: ok, kind: danger ? "danger" : "primary" }
    ]
  }).then((id) => id === "ok");
}
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.append(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}
/** Структурована діагностика (diagnostics.js реєструє її з main.js — без циклу імпортів). */
let diagnoser = null;
export function setErrorDiagnoser(fn) {
  diagnoser = fn;
}
/** Вікно помилки: спершу діагноз бекенда (причина, винуватець, кроки), інакше — звичайне. */
export function showError(error, extra) {
  return diagnoser ? diagnoser(error, extra) : showPlainError(error, extra);
}
export function showPlainError(error, extra) {
  const { text, raw } = humanError(error);
  const details = raw ? `<details class="err-details"><summary>${esc(t("err.details"))}</summary><pre>${esc(raw)}</pre></details>` : "";
  return openModal({
    icon: "alert",
    tone: "danger",
    title: t("error.title"),
    html: `<p>${esc(text)}</p>${details}`,
    buttons: [
      {
        id: "copy",
        label: t("error.copy"),
        kind: "ghost",
        left: true,
        onClick: async (button) => {
          if (await copyText(raw || text)) button.textContent = t("crash.copied");
          return false;
        }
      },
      ...(extra || []),
      { id: "close", label: t("common.close"), kind: "primary" }
    ]
  });
}
el.modal.addEventListener("pointerdown", (event) => {
  if (event.target === el.modal && !isCatalogPage()) closeModal(null);
});
