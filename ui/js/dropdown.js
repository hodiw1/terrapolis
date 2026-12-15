import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { hideTip } from "./tooltip.js";
import { dismiss } from "./motion.js";
import { esc } from "./util.js";

/* ═══════════════════════════ ВИПАДНІ СПИСКИ ═══════════════════════════ */

const BADGE_KINDS = new Set(["release", "snapshot", "beta", "alpha", "latest", "recommended", "auto"]);
function badgesHtml(badges) {
  if (!badges?.length) return "";
  return `<span class="vbadges">${badges
    .map((badge) => `<span class="vbadge ${BADGE_KINDS.has(badge.kind) ? badge.kind : ""}">${esc(badge.text)}</span>`)
    .join("")}</span>`;
}
/**
 * Стилізований список вибору замість системного <select>: пошук/фільтр, бейджі типу
 * релізу, підсвічена активна версія, клавіатура (↑↓ Enter Esc Home End), плавне відкриття.
 * items: [{ value, label, sub?, badges?: [{text, kind}], search?, action? }]
 * `action` — пункт-команда: вибір не змінюється, список закривається й викликається функція.
 * opts.prefix — текст перед вибраним значенням у тригері; opts.up — завжди відкривати вгору (функція).
 */
export class Dropdown {
  static current = null;

  static closeAll() {
    Dropdown.current?.close();
  }

  constructor(opts = {}) {
    this.opts = { placeholder: "—", search: false, ...opts };
    this.items = opts.items || [];
    this.value = opts.value ?? "";
    this.loading = false;
    this.pending = false;
    this.disabled = false;
    this.panel = null;
    this.active = -1;
    this.filter = "";
    this.root = document.createElement("div");
    this.root.className = "dd" + (opts.className ? " " + opts.className : "");
    this.trigger = document.createElement("button");
    this.trigger.type = "button";
    this.trigger.className = "dd-trigger";
    this.trigger.setAttribute("aria-haspopup", "listbox");
    this.trigger.setAttribute("aria-expanded", "false");
    if (opts.label) this.trigger.setAttribute("aria-label", opts.label);
    this.root.append(this.trigger);
    this.trigger.addEventListener("click", () => (this.panel ? this.close() : this.open()));
    this.trigger.addEventListener("keydown", (event) => {
      if (["ArrowDown", "ArrowUp", "Enter", " "].includes(event.key) && !this.panel) {
        event.preventDefault();
        this.open();
      }
    });
    this.render();
  }

  mount(node) {
    node.replaceChildren(this.root);
    return this;
  }

  get selected() {
    return this.items.find((item) => item.value === this.value) || null;
  }

  setItems(items, value) {
    this.items = items || [];
    if (value !== undefined) this.value = value;
    else if (!this.items.some((item) => item.value === this.value)) this.value = this.items[0]?.value ?? "";
    this.loading = false;
    this.pending = false;
    this.render();
    if (this.panel) {
      this.active = Math.max(0, this.visible().findIndex((item) => item.value === this.value));
      this.renderList();
      this.position();
    }
  }

  setValue(value) {
    this.value = value;
    this.render();
  }

  /** Триггер у стані «завантаження» (список ще не отримано). */
  setLoading(on) {
    this.loading = on;
    if (on) this.close();
    this.render();
  }

  /** Список уже відкрито, а елементи довантажуються. */
  setPending(on) {
    this.pending = on;
    if (this.panel) this.renderList();
  }

  setDisabled(on) {
    this.disabled = on;
    if (on) this.close();
    this.render();
  }

  render() {
    const item = this.selected;
    const text = this.loading ? this.opts.loadingText || t("dd.loading") : item ? item.label : this.items.length ? this.opts.placeholder : this.opts.empty || this.opts.placeholder;
    this.trigger.disabled = this.disabled || this.loading || (!this.items.length && !this.opts.onOpen);
    this.root.classList.toggle("is-loading", this.loading);
    const shown = item && !this.loading;
    // Іконка (HTML лише з коду лаунчера, напр. loaderIcon) і короткий опис під назвою — для «багатих» списків.
    const icon = shown && item.icon ? `<span class="dd-ico" aria-hidden="true">${item.icon}</span>` : "";
    const label = shown && this.opts.showSub && item.sub ? `<span class="dd-stack"><span class="dd-text">${esc(text)}</span><small class="dd-sub">${esc(item.sub)}</small></span>` : `<span class="dd-text">${esc(text)}</span>`;
    const prefix = this.opts.prefix ? `<span class="dd-prefix">${esc(this.opts.prefix)}</span> ` : "";
    this.trigger.innerHTML = `<span class="dd-value">${prefix}${icon}${label}${shown && this.opts.triggerBadges !== false ? badgesHtml(item.badges) : ""}</span>${
      this.loading ? '<span class="btn-spin" aria-hidden="true"></span>' : `<span class="dd-chev" aria-hidden="true">${ICONS.chevron}</span>`
    }`;
  }

  visible() {
    const query = this.filter.trim().toLowerCase();
    if (!query) return this.items;
    return this.items.filter((item) => [item.label, item.sub, item.search].filter(Boolean).join(" ").toLowerCase().includes(query));
  }

  open() {
    if (this.panel || this.trigger.disabled) return;
    Dropdown.closeAll();
    hideTip();
    const panel = document.createElement("div");
    panel.className = "dd-panel" + (this.opts.className ? " " + this.opts.className + "-panel" : "");
    panel.innerHTML =
      (this.opts.search
        ? `<div class="dd-search">${ICONS.search}<input type="text" spellcheck="false" autocomplete="off" aria-label="${esc(this.opts.searchPh || t("dd.search"))}" placeholder="${esc(this.opts.searchPh || t("dd.search"))}"></div>`
        : "") + '<div class="dd-list" role="listbox" tabindex="-1"></div>';
    document.body.append(panel);
    this.panel = panel;
    this.list = panel.querySelector(".dd-list");
    this.filter = "";
    Dropdown.current = this;
    this.trigger.setAttribute("aria-expanded", "true");
    this.root.classList.add("open");
    this.opts.onOpen?.(this);
    this.active = Math.max(0, this.visible().findIndex((item) => item.value === this.value));
    this.renderList();
    this.position();

    const input = panel.querySelector("input");
    if (input) {
      input.addEventListener("input", () => {
        this.filter = input.value;
        this.active = 0;
        this.renderList();
      });
      input.focus();
    } else this.list.focus();
    panel.addEventListener("keydown", (event) => this.onKey(event));
    this.list.addEventListener("click", (event) => {
      const option = event.target.closest("[data-index]");
      if (option) this.pick(this.shown[Number(option.dataset.index)]);
    });
    this.list.addEventListener("pointermove", (event) => {
      const option = event.target.closest("[data-index]");
      if (!option) return;
      const index = Number(option.dataset.index);
      if (index !== this.active) this.highlight(index, false);
    });
    const selected = this.list.querySelector(".dd-opt.on");
    if (selected) this.list.scrollTop = selected.offsetTop - this.list.clientHeight / 2 + selected.offsetHeight / 2;
  }

  position() {
    const panel = this.panel;
    if (!panel) return;
    const rect = this.trigger.getBoundingClientRect();
    const width = Math.min(Math.max(rect.width, this.opts.minWidth || 0), window.innerWidth - 16);
    panel.style.width = width + "px";
    panel.style.maxHeight = "";
    const natural = panel.offsetHeight;
    const below = window.innerHeight - rect.bottom - 10;
    const above = rect.top - 10;
    const up = Boolean(this.opts.up?.()) || (natural > below && above > below);
    const room = Math.max(140, up ? above : below);
    if (natural > room) panel.style.maxHeight = room + "px";
    const height = Math.min(natural, room);
    let left = rect.left;
    if (left + width > window.innerWidth - 8) left = rect.right - width;
    left = Math.max(8, Math.min(left, window.innerWidth - width - 8));
    panel.style.left = left + "px";
    panel.style.top = (up ? rect.top - height - 6 : rect.bottom + 6) + "px";
    panel.style.transformOrigin = `${rect.left + rect.width / 2 - left}px ${up ? "100%" : "0"}`;
    panel.classList.toggle("up", up);
  }

  renderList() {
    if (!this.list) return;
    const items = this.visible();
    this.shown = items.slice(0, 500);
    if (this.pending && !items.length) {
      this.list.innerHTML = `<div class="dd-empty"><span class="btn-spin" aria-hidden="true"></span>${esc(this.opts.pendingText || t("dd.loading"))}</div>`;
      return;
    }
    if (!items.length) {
      this.list.innerHTML = `<div class="dd-empty">${esc(this.opts.emptyList || t("dd.nothing"))}</div>`;
      return;
    }
    this.list.innerHTML =
      this.shown
        .map((item, index) => {
          const on = item.value === this.value;
          return `<div class="dd-opt${on ? " on" : ""}${item.action ? " dd-act" : ""}${index === this.active ? " active" : ""}" role="option" aria-selected="${on}" data-index="${index}">
            ${item.icon ? `<span class="dd-ico" aria-hidden="true">${item.icon}</span>` : ""}<span class="dd-opt-main"><span class="dd-opt-label">${esc(item.label)}</span>${item.sub ? `<small>${esc(item.sub)}</small>` : ""}</span>
            ${badgesHtml(item.badges)}<span class="dd-check" aria-hidden="true">${on ? ICONS.check : ""}</span>
          </div>`;
        })
        .join("") + (this.pending ? `<div class="dd-empty"><span class="btn-spin" aria-hidden="true"></span>${esc(this.opts.pendingText || t("dd.loading"))}</div>` : "");
  }

  highlight(index, scroll = true) {
    const options = this.list.querySelectorAll(".dd-opt");
    if (!options.length) return;
    this.active = Math.max(0, Math.min(options.length - 1, index));
    options.forEach((node, i) => node.classList.toggle("active", i === this.active));
    if (!scroll) return;
    // Прокручуємо лише сам список (scrollIntoView зачепив би й зовнішні контейнери).
    const node = options[this.active];
    const list = this.list;
    if (node.offsetTop < list.scrollTop) list.scrollTop = node.offsetTop;
    else if (node.offsetTop + node.offsetHeight > list.scrollTop + list.clientHeight) list.scrollTop = node.offsetTop + node.offsetHeight - list.clientHeight;
  }

  onKey(event) {
    const page = 8;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        this.highlight(this.active + 1);
        break;
      case "ArrowUp":
        event.preventDefault();
        this.highlight(this.active - 1);
        break;
      case "PageDown":
        event.preventDefault();
        this.highlight(this.active + page);
        break;
      case "PageUp":
        event.preventDefault();
        this.highlight(this.active - page);
        break;
      case "Home":
        if (!this.opts.search) {
          event.preventDefault();
          this.highlight(0);
        }
        break;
      case "End":
        if (!this.opts.search) {
          event.preventDefault();
          this.highlight(Infinity);
        }
        break;
      case "Enter":
        event.preventDefault();
        if (this.shown?.[this.active]) this.pick(this.shown[this.active]);
        break;
      case "Escape":
        event.preventDefault();
        event.stopPropagation();
        this.close(true);
        break;
      case "Tab":
        this.close();
        break;
    }
  }

  pick(item) {
    if (!item) return;
    if (item.action) {
      this.close(true);
      item.action();
      return;
    }
    const changed = item.value !== this.value;
    this.value = item.value;
    this.render();
    this.close(true);
    if (changed) this.opts.onChange?.(item.value, item);
  }

  close(focusTrigger = false) {
    const panel = this.panel;
    if (!panel) return;
    this.panel = null;
    this.list = null;
    if (Dropdown.current === this) Dropdown.current = null;
    this.trigger.setAttribute("aria-expanded", "false");
    this.root.classList.remove("open");
    dismiss(panel, () => panel.remove());
    if (focusTrigger) this.trigger.focus();
  }
}
document.addEventListener(
  "pointerdown",
  (event) => {
    const open = Dropdown.current;
    if (open && !open.panel?.contains(event.target) && !open.root.contains(event.target)) open.close();
  },
  true
);
document.addEventListener(
  "scroll",
  (event) => {
    const open = Dropdown.current;
    if (open && !open.panel?.contains(event.target)) open.close();
  },
  true
);
