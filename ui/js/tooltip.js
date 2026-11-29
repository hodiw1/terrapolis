import { el } from "./dom.js";
import { leave } from "./ui.js";

/* ═══════════════════════════ ПІДКАЗКИ ═══════════════════════════ */

// Системні title-підказки не анімуються, тож замінюємо їх власними: затримка, плавна поява.
let tipTarget = null;
let tipTimer = 0;
export function hideTip() {
  clearTimeout(tipTimer);
  tipTarget = null;
  if (el.tip.hidden || el.tip.classList.contains("leaving")) return;
  leave(el.tip, "leaving", 120, () => {
    if (!tipTarget) el.tip.hidden = true;
    el.tip.classList.remove("leaving");
  });
}
function showTip(target) {
  const text = target.dataset.tip;
  if (!text || !target.isConnected) return;
  el.tip.textContent = text;
  el.tip.classList.remove("leaving", "below");
  el.tip.hidden = false;
  const rect = target.getBoundingClientRect();
  const width = el.tip.offsetWidth;
  const height = el.tip.offsetHeight;
  let top = rect.top - height - 8;
  if (top < 6) {
    top = rect.bottom + 8;
    el.tip.classList.add("below");
  }
  const left = Math.min(Math.max(6, rect.left + rect.width / 2 - width / 2), window.innerWidth - width - 6);
  el.tip.style.transform = `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`;
  el.tip.classList.remove("show");
  void el.tip.offsetWidth;
  el.tip.classList.add("show");
}
document.addEventListener("pointerover", (event) => {
  const target = event.target.closest?.("[title], [data-tip]");
  if (!target || target === tipTarget || target.closest(".dd-panel")) return;
  if (target.hasAttribute("title")) {
    const text = target.getAttribute("title");
    target.removeAttribute("title");
    if (!text) return;
    target.dataset.tip = text;
    if (!target.hasAttribute("aria-label") && !target.textContent.trim()) target.setAttribute("aria-label", text);
  }
  clearTimeout(tipTimer);
  if (!el.tip.hidden) el.tip.hidden = true;
  tipTarget = target;
  tipTimer = setTimeout(() => tipTarget === target && showTip(target), 420);
});
document.addEventListener("pointerout", (event) => {
  if (tipTarget && !tipTarget.contains(event.relatedTarget)) hideTip();
});
document.addEventListener("pointerdown", hideTip, true);
document.addEventListener("keydown", hideTip, true);
document.addEventListener("wheel", hideTip, { passive: true, capture: true });
