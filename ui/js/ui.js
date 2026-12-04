import { el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { MOTION, holdMotion } from "./motion.js";
import { reduceMotion } from "./state.js";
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
let modalCloseTimer = 0;
export function closeModal(result) {
  if (el.modal.hidden || el.modal.classList.contains("closing")) return;
  holdMotion(180);
  const resolve = modalResolve;
  modalResolve = null;
  Dropdown.closeAll();
  hideTip();
  const finish = () => {
    modalCloseTimer = 0;
    el.modal.hidden = true;
    el.modal.classList.remove("closing", "xl");
    el.modal.dataset.kind = "";
    modalReturnFocus?.focus?.();
  };
  // Таймер, а не animationend: у згорнутому вікні кадри не малюються, і подія може не прийти.
  if (reduceMotion.matches || document.hidden) finish();
  else {
    el.modal.classList.add("closing");
    modalCloseTimer = setTimeout(finish, 180);
  }
  resolve?.(result);
}
/**
 * openModal({icon, tone, title, html, buttons:[{id,label,kind,left,onClick}]}) → Promise<id|null>
 * onClick може повернути false, щоб вікно лишилося відкритим.
 */
export function openModal({ icon = "", tone = "", title, html, buttons, wide = false, xl = false, kind = "" }) {
  if (modalResolve) closeModal(null);
  // Відповіді мережі для вмісту вікна почекають, доки воно з'явиться.
  holdMotion(MOTION.modal);
  // Нове вікно під час анімації закриття попереднього: скасовуємо приховування.
  clearTimeout(modalCloseTimer);
  modalCloseTimer = 0;
  el.modal.classList.remove("closing");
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
  el.modal.hidden = false;
  el.modalText.scrollTop = 0;
  el.modal.querySelector(".modal-card").scrollTop = 0;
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
  if (event.target === el.modal) closeModal(null);
});
/* ═══════════════════════════ АНІМАЦІЇ: ДОПОМІЖНЕ ═══════════════════════════ */

/** Плавне зникнення через CSS-клас; завершення — за таймером, тож у згорнутому
 *  вікні (де кадри не малюються й animationend не приходить) нічого не «зависає». */
export function leave(node, className, ms, done) {
  if (!node) return;
  if (reduceMotion.matches || document.hidden) {
    done?.();
    return;
  }
  node.classList.add(className);
  setTimeout(() => done?.(), ms);
}
