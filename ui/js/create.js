import { onImport } from "./actions.js";
import { invoke } from "./api.js";
import { initial } from "./assets.js";
import { openContentDialog } from "./catalog.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { renderList, selectInstance } from "./instances.js";
import { setIsland } from "./island.js";
import { settled } from "./motion.js";
import { S } from "./state.js";
import { toast } from "./toast.js";
import { closeModal, errHuman, openModal } from "./ui.js";
import { esc, loaderIcon, loaderName } from "./util.js";
import { applyVisibility, bindPackIconPicker, bindVisibilitySeg, packIconPicker, setPackIconLetter, visibilitySeg } from "./visibility.js";

/* власна збірка: будь-яка версія Minecraft + завантажувач */

const CUSTOM_LOADERS = ["vanilla", "fabric", "forge", "neoforge", "quilt"];
/** Версії Minecraft для списку: бейджі Release/Snapshot і Latest на найновішій. */
function mcVersionItems(list) {
  const latest = new Set();
  return list.map((version) => {
    const badges = [];
    const kinds = { release: "release", snapshot: "snapshot", old_beta: "beta", old_alpha: "alpha" };
    const kind = kinds[version.kind] || "release";
    badges.push({ text: t("badge." + kind), kind });
    if ((kind === "release" || kind === "snapshot") && !latest.has(kind)) {
      latest.add(kind);
      badges.push({ text: t("badge.latest"), kind: "latest" });
    }
    return { value: version.id, label: version.id, badges, search: version.kind };
  });
}
/** Версії завантажувача: Latest (найновіша), Recommended, Beta для нестабільних. */
function loaderVersionItems(list) {
  return list.map((version, index) => {
    const badges = [];
    if (version.recommended) badges.push({ text: t("badge.recommended"), kind: "recommended" });
    if (index === 0) badges.push({ text: t("badge.latest"), kind: "latest" });
    if (!version.stable) badges.push({ text: t("badge.beta"), kind: "beta" });
    return { value: version.id, label: version.id, badges };
  });
}
/** Нова власна збірка в списку: перед іншими власними, після збірок проєкту. */
export function addCustomInstance(created) {
  if (!S.view || !created) return;
  S.view.instances = S.view.instances.filter((i) => i.id !== created.id);
  const firstCustom = S.view.instances.findIndex((i) => i.custom);
  S.view.instances.splice(firstCustom < 0 ? S.view.instances.length : firstCustom, 0, created);
}
/** Пункти списку завантажувачів: іконка, назва, короткий опис і бейдж «Рекомендовано» для Fabric. */
function loaderItems() {
  return CUSTOM_LOADERS.map((loader) => ({
    value: loader,
    label: loaderName(loader),
    sub: t("loader." + loader),
    icon: loaderIcon(loader, "ldr-md"),
    badges: loader === "fabric" ? [{ text: t("create.recommended"), kind: "recommended" }] : []
  }));
}
export async function openCreateDialog() {
  if (!S.view || S.busy) return;
  // Vanilla за замовчуванням: найпростіший старт, завантажувач — лише якщо гравець його обрав.
  // skinMod — вибір гравця для CustomSkinLoader (за замовчуванням увімкнено для будь-якого завантажувача).
  const form = { loader: "vanilla", snapshots: false, visibility: "private", icon: null, skinMod: true };
  let created = null;
  let loaderSeq = 0;
  let mcSeq = 0;
  const mcDd = new Dropdown({ search: true, label: t("create.mc"), placeholder: "—", searchPh: "1.21.1, 1.20.1…", minWidth: 260 });
  const lvDd = new Dropdown({ search: true, label: t("create.loaderVersion"), placeholder: "—", empty: t("create.noLoader"), minWidth: 260 });
  const loaderDd = new Dropdown({ className: "dd-rich", label: t("create.loader"), showSub: true, triggerBadges: false, minWidth: 300, items: loaderItems(), value: form.loader });
  const html = `<p class="create-lead">${esc(t("create.lead"))}</p>
    <div class="create-form">
      <div class="create-grid">
        <div class="create-col">
        <section class="create-step cs-mc">
          <span class="label">${esc(t("create.step1"))}</span>
          <div class="dd-mount" id="cMc"></div>
          <div class="create-row create-sub"><span class="hint">${esc(t("create.mcHint"))}</span>
          <label class="toggle-inline" for="cSnap"><span class="switch"><input type="checkbox" id="cSnap"><span></span></span><span>${esc(t("create.snapshots"))}</span></label></div>
        </section>
        <section class="create-step cs-name">
          <label class="label" for="cName">${esc(t("create.step3"))}</label>
          <input type="text" id="cName" maxlength="40" spellcheck="false" autocomplete="off" placeholder="${esc(t("create.namePh"))}">
        </section>
        <section class="create-step cs-vis" id="cVis">
          <span class="label">${esc(t("vis.label"))}</span>
          ${visibilitySeg(form.visibility)}
        </section>
        <section class="create-step cs-icon">
          ${packIconPicker("cIcon", "", "V", t("icon.step"))}
        </section>
        </div>
        <div class="create-col">
        <section class="create-step cs-loader">
          <span class="label">${esc(t("create.step2"))}</span>
          <div class="dd-mount" id="cLoader"></div>
          <div class="lv-field is-off" id="cLvField">
            <span class="label">${esc(t("create.loaderVersion"))}</span>
            <div class="lv-dd" id="cLvInner" inert><div class="dd-mount" id="cLv"></div></div>
            <div class="swap-hints"><span class="hint" data-when="on">${esc(t("create.loaderHint"))}</span><span class="hint" data-when="off">${esc(t("create.loaderVanilla"))}</span></div>
          </div>
        </section>
        <section class="create-step cs-skin is-off" id="cSkin">
          <label class="skin-toggle" for="cSkinMod">
            <span class="skin-text">
              <span class="skin-title">${esc(t("create.skinMod"))}</span>
              <span class="swap-hints"><span class="hint" data-when="on">${esc(t("create.skinModHint"))}</span><span class="hint" data-when="off">${esc(t("create.skinModVanilla"))}</span></span>
            </span>
            <span class="switch"><input type="checkbox" id="cSkinMod" disabled><span></span></span>
          </label>
        </section>
        <section class="create-zip" id="cZip">
          <span class="create-zip-ico" aria-hidden="true">${ICONS.archive}</span>
          <span class="create-zip-text"><b>${esc(t("create.zipTitle"))}</b><small>${esc(t("create.zipText"))}</small></span>
          <button class="btn btn-ghost btn-sm" type="button" id="cZipBtn">${esc(t("create.zipGo"))}</button>
        </section>
        </div>
      </div>

      <p class="form-error" id="cError" hidden></p>
    </div>`;
  const updateNamePlaceholder = () => {
    const mc = mcDd.value;
    const input = $("cName");
    if (input && mc) input.placeholder = `${loaderName(form.loader)} ${mc}`;
    // Без обраної картинки прев'ю іконки показує першу літеру майбутньої назви.
    if (input) setPackIconLetter($("cIcon"), initial(input.value.trim() || input.placeholder));
  };

  const showError = (text) => {
    const node = $("cError");
    if (!node) return;
    node.textContent = text || "";
    node.hidden = !text;
  };
  /** «Версія завантажувача» завжди на своєму місці: для Vanilla — приглушена й неактивна,
   *  для Fabric/Forge/NeoForge/Quilt — плавно активується (opacity/transform), висота модалки не змінюється. */
  const setLoaderVersionActive = (on) => {
    const field = $("cLvField");
    if (!field) return;
    field.classList.toggle("is-off", !on);
    $("cLvInner").inert = !on;
    lvDd.setDisabled(!on);
    if (!on) {
      lvDd.opts.empty = "—";
      lvDd.setItems([], "");
    } else lvDd.opts.empty = t("create.noLoader");
  };
  /** «Мод на скіни»: для Vanilla — приглушений і вимкнений; для завантажувача — активний.
   *  Блок завжди в потоці (дві підказки в одній клітинці) — висота модалки не змінюється. */
  const setSkinModActive = (on) => {
    const box = $("cSkin");
    const input = $("cSkinMod");
    if (!box || !input) return;
    const wasOff = box.classList.contains("is-off");
    box.classList.toggle("is-off", !on);
    input.disabled = !on;
    // Повернення з Vanilla на завантажувач — знову увімкнено.
    if (on && wasOff) form.skinMod = true;
    input.checked = on && form.skinMod;
  };
  const loadLoaderVersions = async () => {
    if (!$("cLvField")) return;
    const vanilla = form.loader === "vanilla";
    setLoaderVersionActive(!vanilla);
    setSkinModActive(!vanilla);
    updateNamePlaceholder();
    const mc = mcDd.value;
    const my = ++loaderSeq;
    if (vanilla || !mc) return;
    lvDd.setLoading(true);
    try {
      const list = await invoke("loader_versions", { loader: form.loader, minecraftVersion: mc });
      await settled();
      if (my !== loaderSeq) return;
      const preferred = list.find((v) => v.recommended) || list[0];
      lvDd.setItems(loaderVersionItems(list), preferred?.id ?? "");
    } catch (error) {
      if (my !== loaderSeq) return;
      lvDd.setItems([], "");
      showError(errHuman(error));
    }
  };
  const loadMc = async () => {
    const previous = mcDd.value;
    const my = ++mcSeq;
    mcDd.setLoading(true);
    try {
      const list = await invoke("minecraft_versions", { snapshots: form.snapshots });
      await settled();
      if (my !== mcSeq) return;
      const keep = previous && list.some((v) => v.id === previous) ? previous : list.find((v) => v.kind === "release")?.id ?? list[0]?.id ?? "";
      mcDd.setItems(mcVersionItems(list), keep);
      showError("");
    } catch (error) {
      if (my !== mcSeq) return;
      mcDd.setItems([], "");
      showError(errHuman(error));
    }
    if (my === mcSeq) await loadLoaderVersions();
  };
  mcDd.opts.onChange = () => {
    showError("");
    loadLoaderVersions();
  };
  loaderDd.opts.onChange = (value) => {
    form.loader = value;
    showError("");
    loadLoaderVersions();
  };

  const choice = openModal({
    icon: "plus",
    title: t("create.title"),
    html,
    wide: true,
    kind: "create",
    buttons: [
      { id: "browse", label: t("create.browse"), kind: "ghost", left: true, onClick: () => void setTimeout(() => openContentDialog("", "modpack"), 220) },
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("create.go"),
        kind: "primary",
        onClick: async (button) => {
          const mc = mcDd.value;
          const loaderVersion = form.loader === "vanilla" ? "" : lvDd.value;
          if (!mc || (form.loader !== "vanilla" && !loaderVersion)) {
            showError(t(!mc ? "create.mc" : "create.noLoader"));
            return false;
          }
          const name = $("cName").value.trim() || `${loaderName(form.loader)} ${mc}`;
          button.disabled = true;
          try {
            created = await invoke("create_custom_instance", {
              spec: { name, minecraft_version: mc, loader: form.loader, loader_version: loaderVersion, visibility: form.visibility },
              icon: form.icon ? Array.from(form.icon.bytes) : null,
              includeSkinMod: form.loader !== "vanilla" && form.skinMod
            });
          } catch (error) {
            showError(errHuman(error));
            button.disabled = false;
            return false;
          }
          // Вікно закрили (Escape), поки збірка створювалась: вона вже на диску — показуємо її.
          if (!button.isConnected || el.modal.hidden || el.modal.classList.contains("closing")) {
            addCustomInstance(created);
            renderList();
          }
        }
      }
    ]
  });

  mcDd.mount($("cMc"));
  loaderDd.mount($("cLoader"));
  lvDd.mount($("cLv"));
  bindVisibilitySeg($("cVis"), (value) => (form.visibility = value));
  bindPackIconPicker($("cIcon"), {
    onChange: (icon) => {
      form.icon = icon;
      showError("");
    },
    onError: showError
  });
  $("cName")?.addEventListener("input", updateNamePlaceholder);
  $("cSkinMod")?.addEventListener("change", (event) => {
    form.skinMod = event.target.checked;
  });
  $("cSnap")?.addEventListener("change", (event) => {
    form.snapshots = event.target.checked;
    loadMc();
  });
  // Готовий .zip замість створення з нуля: архів імпортується як нова власна збірка.
  $("cZipBtn")?.addEventListener("click", () => {
    closeModal("zip");
    setTimeout(() => onImport(""), 220);
  });
  loadMc();

  if ((await choice) !== "ok" || !created || !S.view) return;
  addCustomInstance(created);
  setIsland("ok", t("create.done", { name: created.name }));
  // CustomSkinLoader не знайшовся (немає версії на Modrinth або інтернету) — збірка все одно створена.
  if (created.skin_mod === "unavailable") toast({ icon: "alert", tone: "warn", title: t("create.skinModMissing", { name: created.name }), timeout: 9000 });
  selectInstance(created.id, { save: false });
  // Публічна / за проханням: одразу публікуємо легку копію для друзів (у фоні, гра не блокується).
  if (form.visibility !== "private") applyVisibility(created.id, form.visibility);
}
