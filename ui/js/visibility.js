import { invoke } from "./api.js";
import { initial } from "./assets.js";
import { $, el } from "./dom.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { isIconUrl, mergeInstance } from "./instances.js";
import { setIsland } from "./island.js";
import { S } from "./state.js";
import { toast } from "./toast.js";
import { errHuman, openModal, showError } from "./ui.js";
import { esc } from "./util.js";

/* ═══════════════════════════ ВИДИМІСТЬ ВЛАСНИХ ЗБІРОК ═══════════════════════════ */

export const VISIBILITIES = ["private", "public", "on_request"];
const VIS_ICON = { private: "lock", public: "globe", on_request: "hand" };
/** Компактний перемикач «Приватна / Публічна для друзів / За проханням» + підказка. */
/** Сегменти видимості: акцентний «повзунок» їде під обрану кнопку (transform), а три підказки
 *  лежать в одній клітинці сітки — висота блоку дорівнює найдовшій, тож перемикання нічого не штовхає. */
export function visibilitySeg(current) {
  const index = Math.max(0, VISIBILITIES.indexOf(current));
  const buttons = VISIBILITIES.map((v) => {
    const on = v === current;
    return `<button type="button" role="radio" aria-checked="${on}" class="${on ? "on" : ""}" data-vis="${v}">${ICONS[VIS_ICON[v]]}<span>${esc(t("vis." + v))}</span></button>`;
  }).join("");
  const hints = VISIBILITIES.map((v) => `<p class="hint vis-hint${v === current ? " on" : ""}" data-hint="${v}"${v === current ? "" : ' aria-hidden="true"'}>${esc(t("vis." + v + "Hint"))}</p>`).join("");
  return `<div class="vis-seg" role="radiogroup" style="--i:${index}"><span class="vis-thumb" aria-hidden="true"></span>${buttons}</div><div class="vis-hints">${hints}</div>`;
}
export function bindVisibilitySeg(root, onChange) {
  root?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-vis]");
    if (!button) return;
    for (const node of root.querySelectorAll("[data-vis]")) {
      const on = node === button;
      node.classList.toggle("on", on);
      node.setAttribute("aria-checked", String(on));
    }
    const seg = root.querySelector(".vis-seg");
    if (seg) seg.style.setProperty("--i", String(Math.max(0, VISIBILITIES.indexOf(button.dataset.vis))));
    for (const hint of root.querySelectorAll(".vis-hint")) {
      const on = hint.dataset.hint === button.dataset.vis;
      hint.classList.toggle("on", on);
      if (on) hint.removeAttribute("aria-hidden");
      else hint.setAttribute("aria-hidden", "true");
    }
    onChange(button.dataset.vis);
  });
}
/** Зберігає видимість; для спільних збірок — пакування й публікація копії для друзів. */
export async function applyVisibility(id, visibility) {
  const name = S.view?.instances.find((i) => i.id === id)?.name || "";
  if (visibility !== "private") setIsland("busy", t("vis.publishing", { name }));
  try {
    const outcome = await invoke("set_pack_visibility", { instanceId: id, visibility });
    mergeInstance(outcome.instance);
    if (outcome.error) {
      setIsland("error", t("vis.failed"));
      showError(outcome.error);
    } else if (outcome.pending) setIsland("warn", t("vis.pending"));
    else if (outcome.published) {
      const report = outcome.report || { cdn: 0, bundled: 0, skipped: [] };
      setIsland("ok", t("vis.published", { name, cdn: report.cdn, bundled: report.bundled }));
      if (report.skipped?.length) {
        const files = report.skipped.slice(0, 6).join(", ") + (report.skipped.length > 6 ? "…" : "");
        toast({ icon: "alert", tone: "warn", title: t("vis.skipped", { files }), timeout: 12000 });
      }
    } else setIsland("ok", t("vis.privateDone", { name }));
  } catch (error) {
    setIsland("error", errHuman(error));
  }
}
/* ── іконка власної збірки ── */

const PACK_ICON_SIZE = 128;
/** Обрізає картинку до квадрата по центру й зменшує до 128×128 PNG (піксель-арт — без розмиття). */
async function makePackIcon(buffer) {
  let bitmap;
  try {
    bitmap = await createImageBitmap(new Blob([buffer]));
  } catch {
    throw new Error(t("icon.bad"));
  }
  const side = Math.min(bitmap.width, bitmap.height);
  if (!side) throw new Error(t("icon.bad"));
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = PACK_ICON_SIZE;
  const ctx = canvas.getContext("2d");
  ctx.imageSmoothingEnabled = side > 64;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(bitmap, (bitmap.width - side) / 2, (bitmap.height - side) / 2, side, side, 0, 0, PACK_ICON_SIZE, PACK_ICON_SIZE);
  bitmap.close?.();
  const png = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
  if (!png) throw new Error(t("icon.bad"));
  return { bytes: new Uint8Array(await png.arrayBuffer()), url: canvas.toDataURL("image/png") };
}
/** Рядок вибору іконки: прев'ю 42×42 (з «✕» на куті, коли картинку обрано), підпис і «Обрати файл…». */
export function packIconPicker(id, url, letter, label) {
  const has = isIconUrl(url);
  return `<div class="pi${has ? " has-img" : ""}" id="${id}">
    <span class="pi-thumb">
      <span class="pi-preview" aria-hidden="true"><span class="pi-letter">${esc(letter)}</span><img alt="" draggable="false"${has ? ` src="${esc(url)}"` : ""}></span>
      <button type="button" class="pi-clear" data-pi="clear" aria-label="${esc(t("icon.clear"))}" title="${esc(t("icon.clear"))}"${has ? "" : ' tabindex="-1" aria-hidden="true"'}>${ICONS.close}</button>
    </span>
    <span class="pi-main">
      <span class="label">${esc(label)}</span>
      <span class="pi-acts">
        <button type="button" class="btn btn-ghost btn-sm pi-pick" data-pi="pick" title="${esc(t("icon.hintFull"))}">${esc(t("icon.pick"))}</button>
        <span class="hint pi-hint" title="${esc(t("icon.hintFull"))}">${esc(t("icon.hint"))}</span>
      </span>
    </span>
  </div>`;
}
export function setPackIconLetter(root, letter) {
  const node = root?.querySelector(".pi-letter");
  if (node && node.textContent !== letter) node.textContent = letter;
}
export function bindPackIconPicker(root, { onChange, onError }) {
  if (!root) return;
  let picking = false;
  const clear = root.querySelector('[data-pi="clear"]');
  const show = (icon) => {
    const img = root.querySelector(".pi-preview img");
    if (icon) img.src = icon.url;
    else img.removeAttribute("src");
    root.classList.toggle("has-img", Boolean(icon));
    if (icon) {
      clear.removeAttribute("tabindex");
      clear.removeAttribute("aria-hidden");
    } else {
      clear.setAttribute("tabindex", "-1");
      clear.setAttribute("aria-hidden", "true");
    }
  };
  root.addEventListener("click", async (event) => {
    const button = event.target.closest("[data-pi]");
    if (!button) return;
    if (button.dataset.pi === "clear") {
      if (!root.classList.contains("has-img")) return;
      show(null);
      onChange(null);
      root.querySelector('[data-pi="pick"]')?.focus();
      return;
    }
    if (picking) return;
    picking = true;
    button.disabled = true;
    try {
      const raw = await invoke("pick_pack_icon");
      const buffer = raw instanceof ArrayBuffer ? raw : ArrayBuffer.isView(raw) ? raw.buffer : Array.isArray(raw) ? new Uint8Array(raw).buffer : null;
      if (!buffer || !buffer.byteLength) return;
      const icon = await makePackIcon(buffer);
      show(icon);
      onChange(icon);
    } catch (error) {
      onError?.(error instanceof Error ? error.message : errHuman(error));
    } finally {
      picking = false;
      button.disabled = false;
    }
  });
}
/** Меню збірки → «Іконка збірки…»: змінити або прибрати іконку вже створеної власної збірки. */
export function openIconDialog(id) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst?.custom) return;
  let picked = undefined; // undefined — без змін, null — прибрати, {bytes,url} — нова
  const showErr = (text) => {
    const node = $("iconError");
    if (!node) return;
    node.textContent = text || "";
    node.hidden = !text;
  };
  const choice = openModal({
    icon: "image",
    title: t("icon.title", { name: inst.name }),
    html: `<p>${esc(t("icon.lead"))}</p><div class="pi-box">${packIconPicker("iconBox", inst.icon, initial(inst.name), t("icon.label"))}</div><p class="form-error" id="iconError" hidden></p>`,
    kind: "icon",
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("icon.save"),
        kind: "primary",
        onClick: async (button) => {
          if (picked === undefined) return;
          button.disabled = true;
          try {
            mergeInstance(await invoke("set_custom_icon", { instanceId: id, bytes: picked ? Array.from(picked.bytes) : null }));
          } catch (error) {
            showErr(errHuman(error));
            button.disabled = false;
            return false;
          }
        }
      }
    ]
  });
  bindPackIconPicker($("iconBox"), {
    onChange: (icon) => {
      picked = icon;
      showErr("");
    },
    onError: showErr
  });
  choice.then((result) => {
    if (result === "ok" && picked !== undefined) setIsland("ok", t("icon.saved", { name: inst.name }));
  });
}
/** Меню збірки → «Видимість для друзів…». */
export function openVisibilityDialog(id) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst?.custom) return;
  let picked = VISIBILITIES.includes(inst.visibility) ? inst.visibility : "private";
  const saveLabel = () => (picked !== "private" && picked === inst.visibility && inst.published ? t("vis.update") : t("vis.save"));
  const choice = openModal({
    icon: "users",
    title: t("vis.title", { name: inst.name }),
    html: `<p>${esc(t("vis.lead"))}</p><div class="vis-box" id="visBox">${visibilitySeg(picked)}</div>`,
    wide: true,
    kind: "visibility",
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: saveLabel(), kind: "primary" }
    ]
  });
  const okButton = el.modalActions.lastElementChild;
  bindVisibilitySeg($("visBox"), (value) => {
    picked = value;
    okButton.textContent = saveLabel();
  });
  choice.then((result) => {
    if (result !== "ok") return;
    if (picked === inst.visibility && picked === "private") return;
    applyVisibility(id, picked);
  });
}
