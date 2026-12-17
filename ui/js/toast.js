import { playNotify } from "./audio.js";
import { $, el } from "./dom.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { dismiss, flip, siblings } from "./motion.js";
import { esc } from "./util.js";

/* ═══════════════════════════ СПОВІЩЕННЯ ═══════════════════════════ */

/**
 * toast({ id, icon, tone, title, text, html, actions:[{label, kind, onClick}], timeout })
 * onClick може повернути false, щоб сповіщення лишилось.
 */
export function toast({ id = "", icon = "", tone = "", title = "", text = "", html = "", actions = [], timeout = 0, silent = false }) {
  if (id) dismissToast($("toast-" + id), true);
  const node = document.createElement("div");
  node.className = "toast" + (tone ? " " + tone : "");
  if (id) node.id = "toast-" + id;
  node.setAttribute("role", "status");
  node.innerHTML = `${icon ? `<span class="toast-icon">${ICONS[icon] || ""}</span>` : ""}
    <div class="toast-body">${title ? `<b class="toast-title">${esc(title)}</b>` : ""}${text ? `<p class="toast-text">${esc(text)}</p>` : ""}${html}
      ${actions.length ? '<div class="toast-actions"></div>' : ""}</div>
    <button class="toast-x" type="button" aria-label="${esc(t("common.close"))}">${ICONS.close}</button>`;
  const row = node.querySelector(".toast-actions");
  for (const spec of actions) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "btn btn-sm " + ({ primary: "btn-primary", ghost: "btn-ghost", plain: "btn-plain" }[spec.kind] || "btn-ghost");
    button.textContent = spec.label;
    if (spec.id) button.dataset.id = spec.id;
    button.addEventListener("click", async () => {
      const keep = (await spec.onClick?.(button, node)) === false;
      if (!keep) dismissToast(node);
    });
    row.append(button);
  }
  node.querySelector(".toast-x").addEventListener("click", () => dismissToast(node));
  // Сусідні сповіщення не стрибають, а поступаються місцем.
  flip([...el.toasts.children], () => el.toasts.append(node));
  if (!silent) playNotify();
  if (timeout) node.dataset.timer = String(setTimeout(() => dismissToast(node), timeout));
  return node;
}
export function dismissToast(node, instant = false) {
  if (!node || node.classList.contains("leaving")) return;
  clearTimeout(Number(node.dataset.timer || 0));
  node.dataset.dismissed = "1";
  if (instant) {
    node.remove();
    return;
  }
  dismiss(node, () => {
    if (node.isConnected) flip(siblings(node), () => node.remove());
  });
}
