import { statCell } from "./actions.js";
import { invoke } from "./api.js";
import { addCustomInstance } from "./create.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderHero } from "./hero.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { mergeInstance, renderList, selectInstance } from "./instances.js";
import { setIsland, setIslandLive } from "./island.js";
import { renderMarkdown } from "./markdown.js";
import { MOTION, dismiss, holdMotion, isShown, settled, swapPane, waveIndex } from "./motion.js";
import { renderPlay } from "./play.js";
import { changelogDate, setLoading } from "./project.js";
import { switchTab } from "./render.js";
import { ENABLE_CURSEFORGE, S } from "./state.js";
import { closeModal, errHuman, openModal } from "./ui.js";
import { errText, esc, formatCount, isHorizon, loaderIcon, loaderName, runsJavaMods } from "./util.js";

/* каталог контенту (Modrinth / CurseForge) у стилі Prism Launcher: моди, ресурс-паки, шейдери, готові збірки */

const MOD_PLACEHOLDER = '<span class="mod-icon mod-icon-empty" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M21 16V8a2 2 0 0 0-1-1.7l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.7l7 4a2 2 0 0 0 2 0l7-4a2 2 0 0 0 1-1.7z"/></svg></span>';
function modIcon(url) {
  if (typeof url !== "string" || !url.startsWith("https://")) return MOD_PLACEHOLDER;
  return `<img class="mod-icon" src="${esc(url)}" alt="" loading="lazy" draggable="false">`;
}
const ALL_MOD_SOURCES = [
  { id: "modrinth", label: "Modrinth" },
  { id: "curseforge", label: "CurseForge" }
];
/** Платформи в перемикачі менеджера модів (CurseForge — лише з ENABLE_CURSEFORGE). */
const MOD_SOURCES = ALL_MOD_SOURCES.filter((source) => ENABLE_CURSEFORGE || source.id !== "curseforge");
export const modCategoryCache = new Map();
/** Підпис джерела мода (і для вже встановлених раніше модів з CurseForge). */
function sourceLabel(id) {
  return ALL_MOD_SOURCES.find((source) => source.id === (id || "modrinth"))?.label || "";
}
/** Версії файлу мода: «Найновіша сумісна (Авто)» + конкретні файли з бейджами типу релізу. */
function modVersionItems(list, autoLabel = t("mods.latestCompatible")) {
  const items = autoVersionItem(autoLabel);
  list.forEach((version, index) => {
    const kind = ["release", "beta", "alpha"].includes(version.kind) ? version.kind : "release";
    const badges = [{ text: t("badge." + kind), kind }];
    if (index === 0) badges.push({ text: t("badge.latest"), kind: "latest" });
    items.push({
      value: version.id,
      label: version.version_number || version.name || version.filename,
      sub: [version.date ? changelogDate(version.date) : "", version.filename].filter(Boolean).join(" · "),
      badges,
      search: version.filename
    });
  });
  return items;
}
function autoVersionItem(label = t("mods.latestCompatible")) {
  return [{ value: "", label, badges: [{ text: t("badge.auto"), kind: "auto" }] }];
}
const CONTENT_KINDS = ["mod", "resourcepack", "shader", "modpack"];
const KIND_LABEL = { mod: "content.mods", resourcepack: "content.resourcepacks", shader: "content.shaders", modpack: "content.modpacks" };
const KIND_ICON = { mod: "box", resourcepack: "image", shader: "sun", modpack: "layers" };
const KIND_FOLDER = { mod: "mods.folder", resourcepack: "content.folderRp", shader: "content.folderSh" };
function contentPlaceholder(kind, source) {
  if (kind === "mod") return t(source === "curseforge" ? "mods.searchPhCurse" : "mods.searchPh");
  return t({ resourcepack: "content.searchPhRp", shader: "content.searchPhSh", modpack: "content.searchPhMp" }[kind]);
}
/**
 * Покоління запитів каталогу (пошук, «Показати ще», категорія, платформа, тип контенту).
 * Кожен новий запит (і кожна нова літера в полі пошуку) збільшує лічильник — відповідь
 * застосовується лише тоді, коли її покоління досі актуальне. Запізнілі відповіді від
 * попередніх літер (зокрема після повного очищення поля) повністю ігноруються.
 */
let catalogSearchGen = 0;
const CATALOG_DEBOUNCE_MS = 280;
/**
 * Каталог контенту. `id` — власна збірка (моди, ресурс-паки, шейдери й готові збірки);
 * збірка проєкту — лише перегляд складу модів; порожній `id` — лише каталог готових збірок.
 */
export async function openContentDialog(id = S.activeId, startKind = "", { page = false } = {}) {
  const inst = id ? S.view?.instances.find((i) => i.id === id) : null;
  if (id && !inst) return;
  const vanilla = Boolean(inst) && (!inst.loader || inst.loader === "vanilla");
  // Збірка проєкту: склад визначає manifest.json, тож лише перегляд модів.
  const managed = Boolean(inst) && !inst.custom;
  // Horizon (Rust): ресурс-паки й шейдерпаки — так, моди Java Edition — ні.
  const horizon = isHorizon(inst?.loader);
  if (managed && !runsJavaMods(inst.loader)) return;
  const kinds = managed ? ["mod"] : inst ? CONTENT_KINDS : ["modpack"];
  const fallback = managed ? "mod" : !inst ? "modpack" : vanilla || horizon ? "resourcepack" : "mod";
  const M = {
    kind: kinds.includes(startKind) ? startKind : fallback,
    source: "modrinth",
    tab: managed ? "installed" : "browse",
    query: "",
    category: "",
    offset: 0,
    total: 0,
    hits: [],
    installed: [],
    busy: new Set(),
    listSeq: 0,
    versions: new Map(),
    picked: new Map(),
    pickers: [],
    cf: false,
    shaderMod: true
  };
  const keyOf = (projectId) => M.source + ":" + M.kind + ":" + projectId;
  const installedKeys = () => new Set(M.installed.filter((m) => m.project_id).map((m) => (m.source || "modrinth") + ":" + M.kind + ":" + m.project_id));
  const loaderText = inst ? loaderName(inst.loader) + (inst.loader_version ? " " + inst.loader_version : "") : "";
  const chipsFor = (kind) => {
    if (!inst || kind === "modpack") return "";
    const mc = `<span class="chip">Minecraft ${esc(inst.minecraft_version)}</span>`;
    return kind === "mod" ? mc + `<span class="chip">${loaderIcon(inst.loader)}${esc(loaderName(inst.loader))}</span>` : mc;
  };
  const leadFor = (kind) => {
    if (managed) return t("mods.managedLead");
    if (kind === "mod" && horizon) return t("content.horizonLead", { mc: inst.minecraft_version });
    if (kind === "mod") return t("mods.lead", { loader: loaderText, mc: inst.minecraft_version });
    if (kind === "resourcepack") return t("content.leadResourcepacks", { mc: inst.minecraft_version });
    if (kind === "shader") return t("content.leadShaders", { mc: inst.minecraft_version });
    return t("content.leadModpacks");
  };
  const shaderModName = () => (inst?.loader === "forge" ? "Oculus" : "Iris");
  /** Для ванільної збірки моди й шейдери недоступні — показуємо пояснення замість пошуку. */
  const blocked = () => Boolean(inst) && !managed && vanilla && (M.kind === "mod" || M.kind === "shader");
  const cfLocked = () => M.source === "curseforge" && !M.cf;
  const skeletons = '<div class="skeleton"></div><div class="skeleton"></div><div class="skeleton"></div>';

  const kindTabs =
    kinds.length > 1
      ? `<div class="kind-tabs" id="mKinds" role="tablist">${kinds
          .map((kind) => `<button type="button" role="tab" data-kind="${kind}">${ICONS[KIND_ICON[kind]]}<span>${esc(t(KIND_LABEL[kind]))}</span></button>`)
          .join("")}</div>`
      : "";
  const html = `${kindTabs}<p class="content-lead" id="mLead"></p>
      <div class="mods">
        <div class="mods-head">
          <div class="seg seg-sm" id="mTabs" role="tablist"${managed ? " hidden" : ""}>
            <button type="button" role="tab" data-mtab="browse">${esc(t("content.browse"))}</button>
            <button type="button" role="tab" data-mtab="installed">${esc(t("mods.installed"))} <span class="mods-count" id="mCount"></span></button>
          </div>
          <span class="chips" id="mChipsHead"${managed ? "" : " hidden"}></span>
          <button class="btn btn-ghost btn-sm" type="button" id="mFolder">${ICONS.folder}<span id="mFolderText"></span></button>
        </div>
        <div class="cf-note" id="mNote" hidden>${ICONS.alert}<span id="mNoteText"></span><button class="btn btn-primary btn-sm" type="button" id="mNoteAct" hidden><span class="btn-spin" aria-hidden="true"></span><span class="btn-text"></span></button></div>
        <div id="mBrowse" class="mods-pane"${managed ? " hidden" : ""}>
          <div class="mods-tools">
            <div class="seg seg-sm seg-src" id="mSource" role="radiogroup">${MOD_SOURCES.map((s) => `<button type="button" role="radio" data-src="${s.id}">${s.label}</button>`).join("")}</div>
            <label class="mods-search">${ICONS.search}<input type="text" id="mQuery" spellcheck="false" autocomplete="off"></label>
            <div class="dd-mount mods-cat" id="mCat"></div>
          </div>
          <div class="mods-meta">
            <div class="mods-filter" id="mFilter"><span class="mods-filter-label">${esc(t("mods.autoFilter"))}</span><span class="chips" id="mChips"></span></div>
            <span class="hint mods-hint" id="mHint"></span>
          </div>
          <div class="cf-note" id="mCfNote" hidden>${ICONS.alert}<span>${esc(t("mods.cfNeedKey"))}</span><button class="btn btn-ghost btn-sm" type="button" id="mCfSettings">${esc(t("mods.cfOpenSettings"))}</button></div>
          <div class="mod-results">
            <div class="mod-list" id="mResults" aria-busy="false"></div>
            <span class="mod-progress" aria-hidden="true"></span>
          </div>
          <button class="btn btn-ghost btn-sm mods-more" type="button" id="mMore" hidden><span class="btn-spin" aria-hidden="true"></span><span>${esc(t("mods.more"))}</span></button>
        </div>
        <div id="mInstalled" class="mods-pane"${managed ? "" : " hidden"}><div class="mod-list" id="mList">${skeletons}</div></div>
      </div>`;

  const choice = openModal({
    icon: KIND_ICON[M.kind] === "layers" && !inst ? "layers" : "box",
    title: managed ? t("mods.managedTitle", { name: inst.name }) : inst ? t("content.title", { name: inst.name }) : t("content.modpacks"),
    html,
    xl: true,
    kind: "content",
    page,
    buttons: [{ id: "done", label: t("common.done"), kind: "primary" }]
  });

  const catDd = managed
    ? null
    : new Dropdown({
        className: "dd-sm",
        label: t("mods.category"),
        placeholder: t("mods.allCategories"),
        search: true,
        minWidth: 240,
        items: [{ value: "", label: t("mods.allCategories") }],
        value: "",
        onChange: (value) => {
          M.category = value;
          search(false);
        }
      });
  if (catDd) catDd.mount($("mCat"));

  const renderTabs = () => {
    if (!live()) return;
    if (!managed) {
      for (const button of $("mTabs").querySelectorAll("[data-mtab]")) {
        const on = button.dataset.mtab === M.tab;
        button.classList.toggle("on", on);
        button.setAttribute("aria-selected", String(on));
      }
      const [browse, installed] = [$("mBrowse"), $("mInstalled")];
      if (M.tab === "installed" && !isShown(installed)) swapPane(browse, installed, 1);
      else if (M.tab === "browse" && !isShown(browse)) swapPane(installed, browse, -1);
    }
    $("mCount").textContent = M.installed.length ? String(M.installed.length) : "";
  };

  const renderNote = () => {
    if (!live()) return;
    const note = $("mNote");
    let text = "";
    let action = "";
    if (!managed && inst && M.kind === "mod" && vanilla) text = t("content.modsVanilla");
    else if (!managed && inst && M.kind === "shader" && vanilla) text = t("content.shaderVanilla");
    else if (horizon && M.kind === "mod") {
      text = t("content.horizonMods");
      action = t("content.horizonModsOpen");
    } else if (horizon && M.kind === "shader") text = t("content.horizonShaders");
    else if (!managed && inst && M.kind === "shader" && !M.shaderMod) {
      text = t("content.shaderNeed");
      action = t("content.shaderInstall", { mod: shaderModName() });
    }
    note.hidden = !text;
    $("mNoteText").textContent = text;
    const act = $("mNoteAct");
    act.hidden = !action;
    act.querySelector(".btn-text").textContent = action;
  };

  const renderSource = () => {
    if (managed || !$("mSource")) return;
    for (const button of $("mSource").querySelectorAll("[data-src]")) {
      const on = button.dataset.src === M.source;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", String(on));
    }
    const locked = cfLocked();
    const off = locked || blocked();
    $("mQuery").placeholder = contentPlaceholder(M.kind, M.source);
    $("mQuery").title = t("mods.linkTip");
    $("mQuery").disabled = off;
    $("mCfNote").hidden = !locked || blocked();
    $("mResults").hidden = off;
    $("mHint").hidden = off;
    if (off) $("mMore").hidden = true;
    catDd.setDisabled(off);
  };

  const renderKind = () => {
    if (!$("mLead")) return;
    $("mLead").textContent = leadFor(M.kind);
    for (const button of $("mKinds")?.querySelectorAll("[data-kind]") || []) {
      const on = button.dataset.kind === M.kind;
      button.classList.toggle("on", on);
      button.setAttribute("aria-selected", String(on));
    }
    const packs = M.kind === "modpack";
    if (packs) M.tab = "browse";
    $("mFolder").hidden = packs || !inst || (horizon && M.kind === "mod");
    if (!packs) $("mFolderText").textContent = t(KIND_FOLDER[M.kind]);
    if (!managed) {
      $("mTabs").hidden = packs;
      $("mFilter").hidden = packs || !inst;
      $("mChips").innerHTML = chipsFor(M.kind);
    } else $("mChipsHead").innerHTML = chipsFor("mod");
    renderNote();
    renderSource();
    renderTabs();
  };

  const loadCategories = async () => {
    const source = M.source;
    const kind = M.kind;
    if (managed || cfLocked() || blocked()) return;
    const cacheKey = source + ":" + kind;
    let list = modCategoryCache.get(cacheKey);
    if (!list) {
      try {
        list = await invoke("mod_categories", { source, kind });
        modCategoryCache.set(cacheKey, list);
      } catch {
        list = [];
      }
    }
    await settled();
    if (source !== M.source || kind !== M.kind || !live()) return;
    catDd.setItems([{ value: "", label: t("mods.allCategories") }, ...list.map((c) => ({ value: c.id, label: c.name }))], "");
  };

  const loadStatus = async () => {
    if (!inst || managed || vanilla || horizon) return;
    try {
      M.shaderMod = Boolean((await invoke("content_status", { instanceId: id })).shader_mod);
    } catch {
      M.shaderMod = true;
    }
    await settled();
    renderNote();
  };

  const closePickers = () => {
    for (const picker of M.pickers) picker.close();
  };

  const rowHtml = (hit, index, have) => {
    const key = keyOf(hit.id);
    const done = have.has(key);
    const busy = M.busy.has(key);
    const label = busy ? t("mods.installing") : done ? t("mods.isInstalled") : t("mods.install");
    const mc = M.kind === "modpack" && hit.game_versions?.length ? " · " + t("mp.mc", { v: hit.game_versions[0] }) : "";
    return `<div class="mod-row is-clickable enter" data-pid="${esc(hit.id)}" tabindex="0" role="group" aria-label="${esc(hit.title + " — " + t("md.hint"))}" style="--stagger-i:${waveIndex(index)}">
        ${modIcon(hit.icon_url)}
        <span class="mod-info"><b>${esc(hit.title)}${hit.check_version ? `<span class="mod-check" title="${esc(t("mods.checkVersionTip"))}">${ICONS.alert}${esc(t("mods.checkVersion"))}</span>` : ""}</b><small>${esc(t("mods.by", { author: hit.author || "?" }))} · ↓ ${esc(formatCount(hit.downloads))}${esc(mc)}</small><span class="mod-desc">${esc(hit.description)}</span><span class="mod-err" hidden></span></span>
        <span class="mod-act">
          <span class="dd-mount" data-ver="${esc(hit.id)}"></span>
          <button class="btn btn-sm ${done ? "btn-ghost" : "btn-primary"}${busy ? " loading" : ""}" type="button" data-install="${esc(hit.id)}" ${done || busy ? "disabled" : ""}><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${esc(label)}</span></button>
        </span>
      </div>`;
  };

  /** Рядки результатів; from > 0 — додати лише нові (без повторної анімації старих). */
  const renderResults = (from = 0) => {
    const box = $("mResults");
    if (!box) return;
    const have = installedKeys();
    if (!live()) return;
    if (from === 0) {
      closePickers();
      M.pickers = [];
      box.innerHTML = "";
    }
    box.insertAdjacentHTML("beforeend", M.hits.slice(from).map((hit, index) => rowHtml(hit, index, have)).join(""));
    const autoLabel = M.kind === "modpack" ? t("mp.latest") : t("mods.latestCompatible");
    for (const hit of M.hits.slice(from)) {
      const mount = box.querySelector(`[data-ver="${CSS.escape(hit.id)}"]`);
      if (!mount) continue;
      const key = keyOf(hit.id);
      const known = M.versions.get(key);
      const picker = new Dropdown({
        className: "dd-sm dd-ver",
        label: t("mods.version"),
        search: true,
        minWidth: 330,
        items: known ? modVersionItems(known, autoLabel) : autoVersionItem(autoLabel),
        value: M.picked.get(key) || "",
        pendingText: t("mods.loadingVersions"),
        onOpen: (dd) => loadVersions(hit.id, dd),
        onChange: (value) => M.picked.set(key, value)
      });
      picker.mount(mount);
      M.pickers.push(picker);
    }
    $("mMore").hidden = M.offset >= M.total || !M.hits.length;
  };

  const refreshInstallButtons = () => {
    const box = $("mResults");
    if (!box) return;
    const have = installedKeys();
    for (const button of box.querySelectorAll("[data-install]")) {
      const key = keyOf(button.dataset.install);
      const done = have.has(key);
      const busy = M.busy.has(key);
      button.disabled = done || busy || (M.kind === "modpack" && Boolean(S.busy) && !busy);
      button.classList.toggle("loading", busy);
      button.classList.toggle("btn-primary", !done);
      button.classList.toggle("btn-ghost", done);
      if (!busy || M.kind !== "modpack") button.querySelector(".btn-text").textContent = busy ? t("mods.installing") : done ? t("mods.isInstalled") : t("mods.install");
    }
  };

  const loadVersions = async (projectId, picker) => {
    const key = keyOf(projectId);
    const kind = M.kind;
    if (M.versions.has(key)) return;
    picker.setPending(true);
    try {
      const list =
        kind === "modpack"
          ? await invoke("modpack_versions", { source: M.source, projectId })
          : await invoke("mod_versions", { instanceId: id, source: M.source, projectId, kind });
      M.versions.set(key, list);
      picker.setItems(modVersionItems(list, kind === "modpack" ? t("mp.latest") : t("mods.latestCompatible")), M.picked.get(key) || "");
    } catch (error) {
      picker.setPending(false);
      setIsland("error", errHuman(error));
    }
  };

  /** «Видалити» у вкладці «Встановлене» (кнопка сама зупиняє спливання кліку до рядка). */
  const removeContent = async (button) => {
    if (!button || button.disabled) return;
    const kind = M.kind;
    const filename = button.dataset.remove;
    const mod = M.installed.find((m) => m.filename === filename);
    const row = button.closest(".mod-row");
    button.disabled = true;
    try {
      await invoke("remove_mod", { instanceId: id, filename, kind });
      setIsland("ok", t("content.removed", { name: mod?.title || filename }));
      if (kind !== M.kind) return;
      M.installed = M.installed.filter((m) => m.filename !== filename);
      const after = () => {
        renderInstalled();
        refreshInstallButtons();
      };
      if (row) dismiss(row, after);
      else after();
      if (kind === "mod") loadStatus();
    } catch (error) {
      button.disabled = false;
      setIsland("error", errHuman(error));
    }
  };

  /* «Про мод»: окреме вікно поверх каталогу з інформацією з Modrinth. */
  const sheetHost = el.modal.querySelector(".modal-card");
  // Вікно могли закрити й відкрити інше (з тими самими id), поки летів запит: застарілий
  // каталог нічого не малює в новому.
  const root = el.modalText.querySelector(".mods");
  const live = () => root.isConnected;
  const SHEET = { node: null, seq: 0, returnFocus: null };
  const prettyTag = (value) => String(value || "").replace(/[-_]+/g, " ").replace(/^\p{L}/u, (c) => c.toUpperCase());
  const chipList = (list, limit, map = prettyTag) => {
    const items = Array.isArray(list) ? list.filter(Boolean) : [];
    const rest = items.length - limit;
    return (
      items
        .slice(0, limit)
        .map((value) => `<span class="chip">${esc(map(value))}</span>`)
        .join("") + (rest > 0 ? `<span class="chip chip-more">${esc(t("md.more", { n: rest }))}</span>` : "")
    );
  };
  const sideText = (value) => ({ required: t("md.required"), optional: t("md.optional"), unsupported: t("md.unsupported") })[value] || "—";
  const mdRow = (label, chips) => (chips ? `<div class="md-row"><span class="md-label">${esc(label)}</span><span class="chips">${chips}</span></div>` : "");
  /** Опис з Modrinth без HTML, картинок і бейджів — далі звичайний безпечний Markdown. */
  const cleanBody = (body) =>
    String(body || "")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)/g, "")
      .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
      .replace(/<[^>]+>/g, " ")
      .replace(/\n{3,}/g, "\n\n")
      .trim();
  const fallbackBody = (hit, local, note) =>
    `${hit?.description ? `<p class="md-desc">${esc(hit.description)}</p>` : ""}
     ${hit ? `<div class="usage md-stats">${statCell(t("md.downloads"), formatCount(hit.downloads))}</div>` : ""}
     ${mdRow(t("md.categories"), chipList(hit?.categories, 10))}
     ${mdRow(t("md.versions"), chipList(hit?.game_versions, 12, String))}
     ${!hit && local ? `<p class="md-desc">${esc(local.filename || "")}</p>` : ""}
     ${note ? `<p class="hint">${esc(note)}</p>` : ""}`;
  const detailsBody = (d) => {
    const about = cleanBody(d.body);
    const isMod = d.project_type === "mod";
    return `${d.description ? `<p class="md-desc">${esc(d.description)}</p>` : ""}
      <div class="usage md-stats">${statCell(t("md.downloads"), formatCount(d.downloads))}${statCell(t("md.followers"), formatCount(d.followers))}${statCell(
        t("md.updated"),
        changelogDate(d.updated) || "—"
      )}${statCell(t("md.license"), d.license || "—")}</div>
      ${mdRow(t("md.categories"), chipList(d.categories, 10))}
      ${mdRow(t("md.loaders"), chipList(d.loaders, 8, (l) => loaderName(l) === l ? prettyTag(l) : loaderName(l)))}
      ${mdRow(t("md.versions"), chipList(d.game_versions, 14, String))}
      ${isMod ? mdRow(t("md.side"), `<span class="chip">${esc(sideText(d.client_side))}</span><span class="chip">${esc(sideText(d.server_side))}</span>`) : ""}
      ${about ? `<section class="md-about"><h5>${esc(t("md.about"))}</h5><div class="md">${renderMarkdown(about)}</div></section>` : ""}`;
  };
  const closeSheet = () => {
    const node = SHEET.node;
    if (!node) return;
    SHEET.node = null;
    SHEET.seq++;
    for (const child of sheetHost.children) if (child !== node) child.inert = false;
    dismiss(node, () => node.remove());
    if (SHEET.returnFocus?.isConnected) SHEET.returnFocus.focus();
  };
  const openDetails = async (projectId, source = "modrinth", row = null) => {
    if (!projectId) return;
    closePickers();
    catDd?.close();
    SHEET.node?.remove();
    const hit = M.hits.find((h) => h.id === projectId) || null;
    const local = M.installed.find((m) => m.project_id === projectId) || null;
    const title = hit?.title || local?.title || projectId;
    const icon = hit?.icon_url || local?.icon_url || "";
    const modrinth = (source || "modrinth") === "modrinth";
    const by = hit?.author ? t("mods.by", { author: hit.author }) : sourceLabel(source);
    const node = document.createElement("div");
    node.className = "mod-sheet";
    node.tabIndex = -1;
    node.setAttribute("role", "dialog");
    node.setAttribute("aria-modal", "true");
    node.setAttribute("aria-labelledby", "mdTitle");
    node.innerHTML = `<div class="mod-sheet-card">
        <header class="md-head">${modIcon(icon)}<div class="md-id"><h4 id="mdTitle">${esc(title)}</h4><small>${esc(by)}</small></div>
          <button class="icon-sm md-x" type="button" data-md-close aria-label="${esc(t("common.close"))}">${ICONS.close}</button></header>
        <div class="md-body">${modrinth ? `<div class="md-loading"><span class="spinner"></span><span>${esc(t("md.loading"))}</span></div>` : fallbackBody(hit, local, t("md.onlyModrinth"))}</div>
        <footer class="md-foot"><button class="btn btn-ghost btn-sm" type="button" data-md-open hidden>${ICONS.link}<span>${esc(t("md.open"))}</span></button><button class="btn btn-primary btn-sm" type="button" data-md-close>${esc(t("common.close"))}</button></footer>
      </div>`;
    holdMotion(MOTION.modal);
    SHEET.node = node;
    SHEET.returnFocus = row || document.activeElement;
    const my = ++SHEET.seq;
    node.addEventListener("click", (event) => {
      if (event.target === node || event.target.closest("[data-md-close]")) closeSheet();
    });
    // Escape закриває лише «Про мод», а не весь каталог.
    node.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      closeSheet();
    });
    node.addEventListener("error", (event) => {
      if (event.target.matches?.("img.mod-icon")) event.target.outerHTML = MOD_PLACEHOLDER;
    }, true);
    // Поки відкрито «Про мод», каталог під ним неактивний (фокус не тікає під вікно).
    for (const child of sheetHost.children) child.inert = true;
    sheetHost.append(node);
    node.querySelector(".md-x").focus();
    if (!modrinth) return;
    try {
      const d = await invoke("mod_details", { projectId });
      await settled();
      if (my !== SHEET.seq || !node.isConnected) return;
      node.querySelector("#mdTitle").textContent = d.title || title;
      if (!icon && d.icon_url) node.querySelector(".md-head > .mod-icon")?.replaceWith(document.createRange().createContextualFragment(modIcon(d.icon_url)));
      node.querySelector(".md-body").innerHTML = detailsBody(d);
      const open = node.querySelector("[data-md-open]");
      const slug = d.slug || d.id;
      if (slug && d.project_type) {
        open.hidden = false;
        open.addEventListener("click", () => invoke("open_modrinth", { kind: d.project_type, slug }).catch((error) => setIsland("error", errText(error))));
      }
    } catch (error) {
      if (my !== SHEET.seq || !node.isConnected) return;
      node.querySelector(".md-body").innerHTML = fallbackBody(hit, local, errHuman(error));
    }
  };

  const renderInstalled = (animate = false) => {
    const box = $("mList");
    if (!box || !live()) return;
    renderTabs();
    if (!M.installed.length) {
      box.innerHTML = `<div class="empty small">${esc(t(managed || M.kind === "mod" ? "mods.none" : "content.none"))}</div>`;
      return;
    }
    box.innerHTML = M.installed
      .map((mod, index) => {
        let sub;
        if (mod.managed) sub = mod.enabled ? t("mods.managed") : t("mods.managedMissing");
        else if (managed) sub = t("mods.extra");
        else sub = mod.manual ? t("mods.manual") : [sourceLabel(mod.source), mod.version_number, mod.dependency ? t("mods.dependency") : ""].filter(Boolean).join(" · ");
        const tone = managed ? (mod.managed ? (mod.enabled ? "" : " missing") : " extra") : mod.enabled ? "" : " off";
        // Мод з Modrinth (чи CurseForge) — клік по рядку відкриває «Про мод».
        const pid = mod.project_id && /^[A-Za-z0-9_-]{1,64}$/.test(mod.project_id) ? mod.project_id : "";
        const details = pid ? ` is-clickable" tabindex="0" data-pid="${esc(pid)}" data-src="${esc(mod.source || "modrinth")}` : "";
        const controls = managed
          ? `<span class="mod-state${mod.managed && mod.enabled ? " ok" : ""}" aria-hidden="true"></span>`
          : `<label class="switch" title="${esc(t("content.enable"))}"><input type="checkbox" data-toggle="${esc(mod.filename)}" ${mod.enabled ? "checked" : ""}><span></span></label>
             <button class="more" type="button" data-remove="${esc(mod.filename)}" title="${esc(t("content.remove"))}" aria-label="${esc(t("content.remove"))}">${ICONS.trash}</button>`;
        return `<div class="mod-row${tone}${animate ? " enter" : ""}${details}" style="--stagger-i:${waveIndex(index)}">
          ${modIcon(mod.icon_url)}
          <span class="mod-info"><b>${esc(mod.title)}</b><small>${esc(sub || mod.filename)}</small></span>
          ${controls}
        </div>`;
      })
      .join("");
  };

  const loadInstalled = async (animate = false) => {
    if (!inst || M.kind === "modpack") {
      M.installed = [];
      renderTabs();
      return;
    }
    const kind = M.kind;
    const my = ++M.listSeq;
    let list = [];
    try {
      list = await invoke("list_mods", { instanceId: id, kind });
    } catch (error) {
      setIsland("error", errHuman(error));
    }
    await settled();
    if (my !== M.listSeq || kind !== M.kind || !live()) return;
    M.installed = list;
    renderInstalled(animate);
    refreshInstallButtons();
  };

  /** Стан «йде новий пошук»: поточні картки лишаються на місці (приглушені) — без стрибків. */
  const setResultsLoading = (on) => {
    const box = $("mResults");
    if (!box) return;
    box.classList.toggle("is-loading", on);
    box.setAttribute("aria-busy", String(on));
  };

  const search = async (append = false) => {
    if (managed || cfLocked() || blocked() || !live()) return;
    const gen = ++catalogSearchGen;
    const kind = M.kind;
    const query = M.query;
    const hint = $("mHint");
    const more = $("mMore");
    const box = $("mResults");
    if (!append) {
      closePickers();
      // Скелетон — лише коли карток ще немає (перше відкриття, порожній стан чи помилка).
      // Інакше старі картки лишаються на місці приглушеними, доки не прийде нова сторінка.
      if (box.querySelector(".mod-row")) setResultsLoading(true);
      else {
        M.pickers = [];
        box.innerHTML = skeletons;
      }
      more.disabled = true;
    } else setLoading(more, true);
    try {
      const args = { source: M.source, query, category: M.category || null, offset: append ? M.offset : 0 };
      const page = kind === "modpack" ? await invoke("search_modpacks", args) : await invoke("search_mods", { ...args, instanceId: id, kind });
      // Картки з іконками вставляються вже після появи вікна.
      await settled();
      if (gen !== catalogSearchGen || !live()) return;
      // Пряме посилання на проєкт іншого типу чи з іншої платформи — відкриваємо потрібну вкладку.
      const direct = page.direct ? page.hits[0] : null;
      if (direct?.project_type && direct.project_type !== kind && kinds.includes(direct.project_type)) {
        switchKind(direct.project_type, query);
        return;
      }
      if (direct?.source && direct.source !== M.source && MOD_SOURCES.some((s) => s.id === direct.source)) {
        M.source = direct.source;
        M.category = "";
        renderSource();
        loadCategories();
      }
      M.total = page.total_hits;
      const from = append ? M.hits.length : 0;
      M.hits = append ? M.hits.concat(page.hits) : page.hits;
      // Додаткові картки fallback-пошуку не зсувають сторінки платформи.
      M.offset = Number.isFinite(page.next_offset) && page.next_offset > 0 ? page.next_offset : M.hits.length;
      const relaxed = M.hits.some((h) => h.check_version);
      if (hint)
        hint.textContent = direct
          ? t("mods.linkFound")
          : relaxed
            ? t("mods.fallbackHint")
            : query || M.category
              ? ""
              : t(kind === "modpack" ? "content.popularPacks" : kind === "mod" ? "mods.popular" : "content.popular");
      renderResults(from);
      if (!M.hits.length) $("mResults").innerHTML = `<div class="empty small">${esc(t("mods.nothing"))}</div>`;
    } catch (error) {
      if (gen !== catalogSearchGen || !live()) return;
      if (!append) {
        closePickers();
        M.pickers = [];
        M.hits = [];
        $("mResults").innerHTML = `<div class="empty small">${esc(errHuman(error))}</div>`;
        $("mMore").hidden = true;
      } else setIsland("error", errHuman(error));
    } finally {
      // Застарілий запит нічого не чіпає: стан завантаження належить новішому.
      if (gen === catalogSearchGen && live()) {
        setResultsLoading(false);
        setLoading($("mMore"), false);
      }
    }
  };

  const showRowError = (row, error) => {
    const node = row?.querySelector(".mod-err");
    if (!node || !node.isConnected) return;
    node.textContent = errHuman(error);
    node.hidden = false;
  };

  /** Готова збірка → нова окрема збірка (команда тримає «важке» блокування лаунчера). */
  const installPack = async (projectId, row) => {
    if (S.busy || S.updating) {
      setIsland("warn", t("play.wait"));
      return;
    }
    const hit = M.hits.find((h) => h.id === projectId);
    const key = keyOf(projectId);
    const source = M.source;
    row?.querySelector(".mod-err")?.setAttribute("hidden", "");
    M.busy.add(key);
    S.busy = "modpack";
    S.modpackName = hit?.title || "";
    refreshInstallButtons();
    renderPlay();
    setIsland("busy", t("mp.installing"));
    try {
      const result = await invoke("install_modpack", { source, projectId, versionId: M.picked.get(key) || null });
      addCustomInstance(result.instance);
      setIsland("ok", t("mp.doneTitle", { name: result.report.name }));
      showModpackReport(result.report);
      selectInstance(result.instance.id, { save: false });
    } catch (error) {
      setIsland("error", errHuman(error));
      showRowError(row, error);
    } finally {
      S.busy = null;
      S.modpackName = "";
      setIslandLive(null);
      M.busy.delete(key);
      refreshInstallButtons();
      renderList();
      renderHero();
    }
  };

  const install = async (projectId, row) => {
    if (M.kind === "modpack") return installPack(projectId, row);
    if (S.running === id) {
      setIsland("warn", t("mods.running"));
      return;
    }
    // Мод, знайдений за прямим посиланням: каталоги мають лише моди Java Edition.
    if (horizon && M.kind === "mod") {
      setIsland("warn", t("content.horizonJavaMod"));
      showRowError(row, t("content.horizonJavaMod"));
      return;
    }
    const key = keyOf(projectId);
    const kind = M.kind;
    const source = M.source;
    row?.querySelector(".mod-err")?.setAttribute("hidden", "");
    M.busy.add(key);
    refreshInstallButtons();
    try {
      const report = await invoke("install_mod", { instanceId: id, source, projectId, versionId: M.picked.get(key) || null, kind });
      setIsland(
        report.missing.length ? "warn" : "ok",
        report.missing.length ? t("mods.missing", { list: report.missing.join(", ") }) : t("mods.done", { list: report.installed.join(", ") })
      );
    } catch (error) {
      setIsland("error", errHuman(error));
      showRowError(row, error);
    } finally {
      M.busy.delete(key);
      if (kind === M.kind) await loadInstalled();
      else refreshInstallButtons();
      // Iris/Oculus могли поставити вручну з вкладки модів — підказку для шейдерів оновлюємо.
      if (kind === "mod") loadStatus();
    }
  };

  /** Перемикання типу контенту: пошук, категорії й встановлене — для нового типу. */
  const switchKind = (kind, keepQuery = "") => {
    if (kind === M.kind || !kinds.includes(kind)) return;
    closePickers();
    catDd?.close();
    M.kind = kind;
    M.category = "";
    M.query = keepQuery;
    M.hits = [];
    M.offset = 0;
    M.total = 0;
    catalogSearchGen++;
    M.listSeq++;
    M.installed = [];
    if ($("mQuery")) $("mQuery").value = keepQuery;
    if ($("mList")) $("mList").innerHTML = skeletons;
    catDd?.setItems([{ value: "", label: t("mods.allCategories") }], "");
    renderKind();
    loadCategories();
    loadInstalled(true);
    search(false);
  };

  // Іконка не завантажилась — показуємо заглушку (error не спливає, тому capture).
  el.modalText.querySelector(".mods").addEventListener(
    "error",
    (event) => {
      if (event.target.matches?.("img.mod-icon")) event.target.outerHTML = MOD_PLACEHOLDER;
    },
    true
  );
  $("mFolder").addEventListener("click", () => invoke("open_mods_folder", { instanceId: id, kind: M.kind }).catch((e) => setIsland("error", errText(e))));
  $("mKinds")?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-kind]");
    if (button) switchKind(button.dataset.kind);
  });
  $("mNoteAct").addEventListener("click", async (event) => {
    const button = event.currentTarget;
    if (button.disabled) return;
    if (horizon) {
      invoke("open_horizon_mods").catch((error) => setIsland("error", errText(error)));
      return;
    }
    if (S.running === id) {
      setIsland("warn", t("mods.running"));
      return;
    }
    setLoading(button, true);
    try {
      const report = await invoke("install_shader_mod", { instanceId: id });
      M.shaderMod = true;
      setIsland("ok", t("content.shaderModDone", { mod: report.installed[0] || shaderModName() }));
      renderNote();
    } catch (error) {
      setIsland("error", errHuman(error));
    } finally {
      if (button.isConnected) setLoading(button, false);
    }
  });

  if (!managed) {
    $("mTabs").addEventListener("click", (event) => {
      const button = event.target.closest("[data-mtab]");
      if (!button || button.dataset.mtab === M.tab) return;
      closePickers();
      M.tab = button.dataset.mtab;
      renderTabs();
      if (M.tab === "browse" && !$("mQuery").disabled) $("mQuery").focus();
    });
    $("mSource").addEventListener("click", (event) => {
      const button = event.target.closest("[data-src]");
      if (!button || button.dataset.src === M.source) return;
      M.source = button.dataset.src;
      M.category = "";
      M.hits = [];
      M.offset = 0;
      catalogSearchGen++;
      renderSource();
      loadCategories();
      search(false);
    });
    $("mCfSettings").addEventListener("click", () => {
      closeModal("settings");
      setTimeout(() => {
        switchTab("settings");
        el.cfKey.focus();
      }, 220);
    });
    let searchTimer = 0;
    $("mQuery").addEventListener("input", (event) => {
      const query = event.target.value.trim();
      // Пробіл у кінці не змінює запиту — запланований пошук лишається як є.
      if (query === M.query) return;
      clearTimeout(searchTimer);
      M.query = query;
      // Відповідь, що вже летить для попередньої літери, застаріла одразу — ще до debounce.
      catalogSearchGen++;
      searchTimer = setTimeout(() => search(false), CATALOG_DEBOUNCE_MS);
    });
    $("mQuery").addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        clearTimeout(searchTimer);
        search(false);
      }
    });
    $("mMore").addEventListener("click", (event) => {
      if (!event.currentTarget.disabled) search(true);
    });
    // Клік по картці (поза кнопками й селектами — вони зупиняють спливання) → «Про мод».
    $("mResults").addEventListener("click", (event) => {
      const row = event.target.closest(".mod-row[data-pid]");
      if (!row) return;
      // Кнопки й селект версії не відкривають «Про мод».
      if (event.target.closest(".mod-act")) {
        const button = event.target.closest("[data-install]");
        if (button && !button.disabled) install(button.dataset.install, row);
        return;
      }
      openDetails(row.dataset.pid, M.source, row);
    });
    $("mResults").addEventListener("keydown", (event) => {
      const row = event.target.closest?.(".mod-row[data-pid]");
      if (!row || event.target !== row || (event.key !== "Enter" && event.key !== " ")) return;
      event.preventDefault();
      openDetails(row.dataset.pid, M.source, row);
    });
    // Вмикання/вимикання: рядок одразу плавно «гасне», файл перейменовується у фоні.
    $("mList").addEventListener("change", async (event) => {
      const input = event.target.closest("[data-toggle]");
      if (!input) return;
      const kind = M.kind;
      const row = input.closest(".mod-row");
      const mod = M.installed.find((m) => m.filename === input.dataset.toggle);
      const enabled = input.checked;
      row?.classList.toggle("off", !enabled);
      input.disabled = true;
      try {
        await invoke("set_mod_enabled", { instanceId: id, filename: input.dataset.toggle, enabled, kind });
        if (mod) mod.enabled = enabled;
        if (kind === "mod") loadStatus();
      } catch (error) {
        input.checked = !enabled;
        row?.classList.toggle("off", enabled);
        setIsland("error", errHuman(error));
      } finally {
        input.disabled = false;
      }
    });
  }
  // Встановлене: клік по рядку мода (поза перемикачем і «Видалити») → «Про мод».
  $("mList").addEventListener("click", (event) => {
    // Перемикач і «Видалити» не відкривають «Про мод».
    if (event.target.closest(".switch")) return;
    const remove = event.target.closest("[data-remove]");
    if (remove) {
      removeContent(remove);
      return;
    }
    const row = event.target.closest(".mod-row[data-pid]");
    if (row) openDetails(row.dataset.pid, row.dataset.src, row);
  });
  $("mList").addEventListener("keydown", (event) => {
    const row = event.target.closest?.(".mod-row[data-pid]");
    if (!row || event.target !== row || (event.key !== "Enter" && event.key !== " ")) return;
    event.preventDefault();
    openDetails(row.dataset.pid, row.dataset.src, row);
  });

  renderKind();
  try {
    M.cf = Boolean((await invoke("mod_sources")).curseforge);
  } catch {
    M.cf = false;
  }
  renderSource();
  loadCategories();
  loadStatus();
  await loadInstalled(true);
  if (!managed && !startKind && M.kind !== "modpack" && M.installed.length) {
    M.tab = "installed";
    renderTabs();
  }
  search(false);

  await choice;
  closePickers();
  catDd?.close();
  // Вікно «Про мод» живе всередині картки модалки — прибираємо його разом із каталогом.
  SHEET.seq++;
  SHEET.node?.remove();
  SHEET.node = null;
  for (const child of sheetHost.children) child.inert = false;
  if (!inst) return;
  try {
    mergeInstance(await invoke("instance_details", { instanceId: id }));
  } catch {
    /* лічильник модів оновиться пізніше */
  }
}
/** Звіт про встановлену готову збірку (і файли, які треба докачати вручну). */
function showModpackReport(report) {
  const stats = `<div class="usage">${statCell(t("mp.files"), report.files, "good")}${statCell(t("mp.overrides"), report.overrides)}${statCell(t("mp.skipped"), report.skipped)}</div>`;
  const missing = report.missing.length
    ? `<p>${esc(t("mp.missing"))}</p><ul class="dbg-list">${report.missing
        .slice(0, 40)
        .map((name) => `<li>${esc(name)}</li>`)
        .join("")}</ul>`
    : "";
  const loader = loaderName(report.loader) + (report.loader_version ? " " + report.loader_version : "");
  openModal({
    icon: "layers",
    tone: report.missing.length ? "warn" : "",
    title: t("mp.doneTitle", { name: report.name }),
    html: `<p>${esc(t("mp.doneText", { mc: report.minecraft_version, loader }))}</p>${stats}${missing}`,
    buttons: [{ id: "close", label: t("common.close"), kind: "primary" }]
  });
}
/** Прогрес завантаження файлів готової збірки: «острів» і кнопка в рядку каталогу. */
/** Напис на кнопці встановлення збірки — шукається один раз, а не на кожну подію прогресу. */
let packLabel = null;

export function onModpackProgress(payload) {
  if (S.busy !== "modpack") return;
  const p = Math.max(0, Math.min(100, Math.floor(Number(payload.percent) || 0)));
  setIsland("busy", t("mp.progress", { name: S.modpackName || "…", p }));
  if (!packLabel?.isConnected || !packLabel.closest(".loading")) packLabel = document.querySelector("#mResults [data-install].loading .btn-text");
  setIslandLive({ percent: p, label: t("island.downloading"), title: t("mp.installing"), file: payload.file || S.modpackName, amount: "", steps: [], index: 0 });
  const label = packLabel;
  if (label) label.textContent = p + "%";
}
