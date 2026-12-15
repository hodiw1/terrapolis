import { el } from "./dom.js";
import { conceal, reveal } from "./motion.js";
import { S } from "./state.js";
import { hideTip } from "./tooltip.js";

/* ═══════════════════════════ КОНТЕКСТНІ МЕНЮ ═══════════════════════════ */

// Меню картки збірки й меню фону: відкрито завжди не більше одного.
const MENUS = [el.instMenu, el.heroMenu];

export function closeMenu() {
  for (const menu of MENUS) if (conceal(menu)) S.menuFor = null;
}
/** Вміст меню вже готовий; `at` — точка правого кліку, без неї меню стає біля `button`. */
export function showMenu(menu, button, at = null) {
  for (const other of MENUS) if (other !== menu) conceal(other);
  hideTip();
  reveal(menu);
  const rect = at ? new DOMRect(at.x, at.y, 0, 0) : button.getBoundingClientRect();
  const width = menu.offsetWidth;
  const height = menu.offsetHeight;
  const below = rect.bottom + 6 + height <= window.innerHeight - 8;
  const top = below ? rect.bottom + 6 : Math.max(8, rect.top - height - 6);
  menu.classList.toggle("up", !below);
  const left = Math.max(8, at ? Math.min(rect.left, window.innerWidth - width - 8) : rect.right - width);
  menu.style.left = left + "px";
  menu.style.top = top + "px";
  // Меню розкривається від курсора або від середини кнопки.
  menu.style.transformOrigin = `${rect.left + rect.width / 2 - left}px ${below ? "0" : "100%"}`;
  (menu.querySelector('[aria-checked="true"]') || menu.querySelector("button:not(:disabled):not([hidden])"))?.focus();
}
