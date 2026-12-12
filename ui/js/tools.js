/* ═══════════════════════════ ІНСТРУМЕНТИ ВЛАСНИХ ЗБІРОК ═══════════════════════════
 * Вибір способу створення, конструктор із модулів, перенесення з інших лаунчерів,
 * Інспектор (діагностика, автовиправлення, відкат), оновлення модів зі списком змін,
 * майстер «Гра з другом», відеокарта та відомості про ПК. */

import { onExport, onImport, statCell } from "./actions.js";
import { invoke } from "./api.js";
import { openContentDialog } from "./catalog.js";
import { addCustomInstance, openCreateDialog } from "./create.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderHero } from "./hero.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { mergeInstance, renderList, selectInstance } from "./instances.js";
import { idleIsland, setIsland } from "./island.js";
import { renderMarkdown } from "./markdown.js";
import { settled } from "./motion.js";
import { renderPlay } from "./play.js";
import { S } from "./state.js";
import { toast } from "./toast.js";
import { closeModal, copyText, errHuman, openModal, showError } from "./ui.js";
import { esc, formatRam, formatSize, loaderIcon, loaderName } from "./util.js";

const later = (fn) => setTimeout(fn, 220);
const find = (id) => S.view?.instances.find((i) => i.id === id);
const modded = (inst) => Boolean(inst?.custom && inst.loader && inst.loader !== "vanilla");
/** Довга дія блокує інші кнопки (як встановлення чи ремонт). */
async function busy(kind, text, work) {
  if (S.busy || S.updating) return null;
  S.busy = kind;
  renderPlay();
  setIsland("busy", text);
  try {
    return await work();
  } finally {
    S.busy = null;
    renderPlay();
  }
}
function segHtml(id, items, value) {
  return `<div class="seg" id="${id}" role="radiogroup">${items
    .map(([v, label]) => `<button type="button" role="radio" data-v="${esc(v)}" class="${v === value ? "on" : ""}" aria-checked="${v === value}">${esc(label)}</button>`)
    .join("")}</div>`;
}
function bindSeg(node, onChange) {
  node?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-v]");
    if (!button) return;
    for (const b of node.querySelectorAll("[data-v]")) {
      const on = b === button;
      b.classList.toggle("on", on);
      b.setAttribute("aria-checked", on);
    }
    onChange(button.dataset.v);
  });
}
const checkHtml = (id, title, hint, on = false) =>
  `<label class="check" for="${id}"><input type="checkbox" id="${id}"${on ? " checked" : ""}><span>${esc(title)}<small>${esc(hint)}</small></span></label>`;

/* ═══════════════════════════ 1. ЯК СТВОРИТИ ЗБІРКУ ═══════════════════════════ */

function tile(act, icon, title, text, tag = "") {
  return `<button type="button" class="mode-tile" data-mode="${act}">
      <span class="mode-ico" aria-hidden="true">${ICONS[icon]}</span>
      <span class="mode-text"><b>${esc(title)}${tag ? ` <i class="mode-tag">${esc(tag)}</i>` : ""}</b><small>${esc(text)}</small></span>
    </button>`;
}
export function openCreateChooser() {
  if (!S.view || S.busy) return;
  openModal({
    icon: "plus",
    title: t("mode.title"),
    wide: true,
    kind: "modes",
    html: `<p class="create-lead">${esc(t("mode.lead"))}</p>
      <div class="mode-tiles" id="modeTiles">
        ${tile("manual", "wrench", t("mode.manual"), t("mode.manualText"))}
        ${tile("presets", "sparkle", t("mode.presets"), t("mode.presetsText"), t("mode.new"))}
        ${tile("import", "download", t("mode.import"), t("mode.importText"))}
      </div>`,
    buttons: [{ id: "cancel", label: t("common.cancel"), kind: "ghost" }]
  });
  $("modeTiles")?.addEventListener("click", (event) => {
    const mode = event.target.closest("[data-mode]")?.dataset.mode;
    if (!mode) return;
    closeModal(mode);
    later(() => (mode === "manual" ? openCreateDialog() : mode === "presets" ? openPresetBuilder() : openImportHub()));
  });
}
export function openImportHub() {
  if (!S.view || S.busy) return;
  openModal({
    icon: "download",
    title: t("hub.title"),
    wide: true,
    kind: "modes",
    html: `<p class="create-lead">${esc(t("hub.lead"))}</p>
      <div class="mode-tiles" id="hubTiles">
        ${tile("catalog", "layers", t("hub.catalog"), t("hub.catalogText"))}
        ${tile("scan", "search", t("hub.scan"), t("hub.scanText"))}
        ${tile("file", "archive", t("hub.file"), t("hub.fileText"))}
      </div>`,
    buttons: [{ id: "cancel", label: t("common.cancel"), kind: "ghost" }]
  });
  $("hubTiles")?.addEventListener("click", (event) => {
    const mode = event.target.closest("[data-mode]")?.dataset.mode;
    if (!mode) return;
    closeModal(mode);
    later(() => (mode === "catalog" ? openContentDialog("", "modpack") : mode === "scan" ? openMigrateDialog() : onImport("")));
  });
}

/* ═══════════════════════════ 1. КОНСТРУКТОР ІЗ МОДУЛІВ ═══════════════════════════ */

/** Що потрапить у збірку (для живого підсумку; встановлює бекенд — перший сумісний варіант). */
const MODULES = {
  performance: { icon: "sparkle", mods: { fabric: ["Sodium", "Lithium", "FerriteCore", "ImmediatelyFast"], forge: ["Embeddium", "Canary", "FerriteCore", "ImmediatelyFast"] }, ram: 0 },
  interface: { icon: "search", mods: { fabric: ["JEI / EMI", "Jade", "AppleSkin", "Mouse Tweaks"] }, ram: 256 },
  map: { icon: "globe", mods: { fabric: ["Xaero's Minimap", "Xaero's World Map"] }, ram: 256 },
  friends: { icon: "users", mods: { fabric: ["e4mc", "LAN Server Properties"] }, ram: 0 },
  shaders: { icon: "sun", mods: { fabric: ["Iris", "Complementary Reimagined"], forge: ["Oculus", "Complementary Reimagined"] }, ram: 1024 }
};
const PRESET_LOADERS = ["fabric", "forge", "neoforge", "quilt"];
const forgeLike = (loader) => loader === "forge" || loader === "neoforge";
function moduleMods(module, loader) {
  const mods = MODULES[module].mods;
  return (forgeLike(loader) && mods.forge) || mods.fabric;
}
/** Орієнтовна пам'ять: база + модулі (те саме правило, що в Інспекторі для великих збірок). */
function presetRam(modules, count) {
  let mb = 2048 + modules.reduce((sum, m) => sum + MODULES[m].ram, 0);
  if (count > 30) mb = Math.max(mb, 4096);
  return Math.min(mb, 8192);
}
export async function openPresetBuilder() {
  if (!S.view || S.busy) return;
  const form = { loader: "fabric", modules: new Set(["performance", "interface"]) };
  let created = null;
  let report = null;
  let lvSeq = 0;
  let loaderVersion = "";
  const mcDd = new Dropdown({ search: true, label: t("create.mc"), placeholder: "—", searchPh: "1.21.1, 1.20.1…", minWidth: 240 });
  const capsules = Object.keys(MODULES)
    .map(
      (m) => `<button type="button" class="capsule${form.modules.has(m) ? " on" : ""}" data-module="${m}" aria-pressed="${form.modules.has(m)}" title="${esc(t("pre." + m + "Hint"))}">
        <span class="capsule-ico" aria-hidden="true">${ICONS[MODULES[m].icon]}</span><span>${esc(t("pre." + m))}</span><span class="capsule-check" aria-hidden="true">${ICONS.check}</span></button>`
    )
    .join("");
  const html = `<p class="create-lead">${esc(t("pre.lead"))}</p>
    <div class="preset-grid">
      <div class="create-col">
        <section class="create-step"><span class="label">${esc(t("create.step1"))}</span><div class="dd-mount" id="pMc"></div></section>
        <section class="create-step"><span class="label">${esc(t("create.step2"))}</span>
          ${segHtml("pLoader", PRESET_LOADERS.map((l) => [l, loaderName(l)]), form.loader)}
          <span class="hint" id="pLv">…</span></section>
        <section class="create-step"><span class="label">${esc(t("pre.modules"))}</span><div class="capsules" id="pModules">${capsules}</div></section>
        <section class="create-step"><label class="label" for="pName">${esc(t("create.step3"))}</label>
          <input type="text" id="pName" maxlength="40" spellcheck="false" autocomplete="off"></section>
      </div>
      <aside class="preset-summary" aria-live="polite">
        <span class="label">${esc(t("pre.summary"))}</span>
        <div class="usage ps-stats" id="pStats"></div>
        <ul class="ps-mods" id="pMods"></ul>
        <p class="hint">${esc(t("pre.libsHint"))}</p>
      </aside>
    </div>
    <p class="form-error" id="pError" hidden></p>`;
  const showErr = (text) => {
    const node = $("pError");
    if (!node) return;
    node.textContent = text || "";
    node.hidden = !text;
  };
  const summary = () => {
    if (!$("pMods")) return;
    const modules = [...form.modules];
    const list = modules.flatMap((m) => moduleMods(m, form.loader).map((name) => [m, name]));
    $("pMods").innerHTML = list.length
      ? list.map(([m, name]) => `<li><span class="ps-dot" data-m="${m}"></span>${esc(name)}</li>`).join("")
      : `<li class="muted">${esc(t("pre.empty"))}</li>`;
    $("pStats").innerHTML =
      statCell(t("pre.modsCount"), String(list.length)) + statCell(t("pre.ram"), formatRam(presetRam(modules, list.length))) + statCell(t("pre.loaderCell"), loaderName(form.loader));
    const input = $("pName");
    if (input) input.placeholder = `${loaderName(form.loader)} ${mcDd.value || ""}`.trim();
  };
  const loadLoaderVersion = async () => {
    const my = ++lvSeq;
    loaderVersion = "";
    const hint = $("pLv");
    if (hint) hint.textContent = t("pre.lvLoading");
    if (!mcDd.value) return;
    try {
      const list = await invoke("loader_versions", { loader: form.loader, minecraftVersion: mcDd.value });
      if (my !== lvSeq) return;
      const pick = list.find((v) => v.recommended) || list[0];
      loaderVersion = pick?.id || "";
      if (hint) hint.textContent = pick ? t("pre.lv", { loader: loaderName(form.loader), v: pick.id }) : t("create.noModLoader", { version: mcDd.value });
      showErr("");
    } catch (error) {
      if (my !== lvSeq) return;
      if (hint) hint.textContent = "";
      showErr(errHuman(error));
    }
  };
  mcDd.opts.onChange = () => {
    summary();
    loadLoaderVersion();
  };
  const choice = openModal({
    icon: "sparkle",
    title: t("pre.title"),
    html,
    wide: true,
    kind: "create",
    buttons: [
      { id: "back", label: t("mode.back"), kind: "ghost", left: true, onClick: () => void later(openCreateChooser) },
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("pre.go"),
        kind: "primary",
        onClick: async (button) => {
          const mc = mcDd.value;
          if (!mc || !loaderVersion) {
            showErr(t(!mc ? "create.mc" : "create.noLoader"));
            return false;
          }
          const name = $("pName").value.trim() || `${loaderName(form.loader)} ${mc}`;
          button.disabled = true;
          try {
            created = await invoke("create_custom_instance", {
              spec: { name, minecraft_version: mc, loader: form.loader, loader_version: loaderVersion, visibility: "private" },
              icon: null,
              includeSkinMod: false,
              includeLanMod: false
            });
          } catch (error) {
            showErr(errHuman(error));
            button.disabled = false;
            return false;
          }
        }
      }
    ]
  });
  mcDd.mount($("pMc"));
  bindSeg($("pLoader"), (value) => {
    form.loader = value;
    summary();
    loadLoaderVersion();
  });
  $("pModules")?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-module]");
    if (!button) return;
    const m = button.dataset.module;
    if (form.modules.has(m)) form.modules.delete(m);
    else form.modules.add(m);
    button.classList.toggle("on", form.modules.has(m));
    button.setAttribute("aria-pressed", form.modules.has(m));
    summary();
  });
  mcDd.setLoading(true);
  invoke("minecraft_versions", { snapshots: false })
    .then(async (list) => {
      await settled();
      mcDd.setItems(
        list.map((v) => ({ value: v.id, label: v.id })),
        list.find((v) => v.kind === "release")?.id ?? ""
      );
      summary();
      loadLoaderVersion();
    })
    .catch((error) => {
      mcDd.setItems([], "");
      showErr(errHuman(error));
    });
  summary();

  if ((await choice) !== "ok" || !created) return;
  addCustomInstance(created);
  selectInstance(created.id, { save: false });
  renderList();
  const modules = [...form.modules];
  if (!modules.length) {
    setIsland("ok", t("create.done", { name: created.name }));
    return;
  }
  try {
    report = await busy("modules", t("pre.installing", { name: created.name }), () => invoke("install_feature_modules", { instanceId: created.id, modules }));
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
    return;
  }
  await refreshInstance(created.id);
  setIsland("ok", t("pre.done", { name: created.name, n: report?.installed.length || 0 }));
  if (report?.missing.length) toast({ icon: "alert", tone: "warn", title: t("pre.missing", { list: report.missing.join(", ") }), timeout: 9000 });
}
/** Свіжа картка збірки (кількість модів) після змін на диску. */
async function refreshInstance(id) {
  delete S.health[id];
  try {
    const fresh = await invoke("instance_details", { instanceId: id });
    if (fresh?.id === id) mergeInstance(fresh);
  } catch {
    /* список оновиться при наступному завантаженні */
  }
  renderList();
  renderHero();
}

/* ═══════════════════════════ 2. ПЕРЕНЕСЕННЯ З ІНШИХ ЛАУНЧЕРІВ ═══════════════════════════ */

const SOURCES = { tlauncher: "TLauncher", minecraft: ".minecraft", prism: "Prism / MultiMC", curseforge: "CurseForge", modrinth: "Modrinth App", folder: "" };
function foundCard(found, index, on) {
  const loader = found.loader || "vanilla";
  const facts = [
    found.minecraft_version ? "Minecraft " + found.minecraft_version : t("mig.noVersion"),
    found.mods ? t("mig.mods", { n: found.mods }) : "",
    found.worlds ? t("mig.worlds", { n: found.worlds }) : "",
    found.size_bytes ? formatSize(found.size_bytes) : ""
  ].filter(Boolean);
  const source = SOURCES[found.source] || t("mig.folder");
  return `<label class="found${on ? " on" : ""}${found.minecraft_version ? "" : " bad"}" data-i="${index}">
      <input type="radio" name="found" value="${index}"${on ? " checked" : ""}${found.minecraft_version ? "" : " disabled"}>
      <span class="inst-icon avatar avatar-loader">${loaderIcon(loader)}</span>
      <span class="found-info"><b>${esc(found.name)}</b><small>${esc(facts.join(" · "))}</small><small class="mono found-path" title="${esc(found.path)}">${esc(found.path)}</small></span>
      <span class="tag">${esc(source)}</span>
    </label>`;
}
export async function openMigrateDialog() {
  if (!S.view || S.busy) return;
  let found = [];
  let picked = -1;
  let created = null;
  const html = `<p class="create-lead">${esc(t("mig.lead"))}</p>
    <div class="found-list" id="mgList"><div class="skeleton"></div><div class="skeleton"></div></div>
    <div class="mig-row">
      <button type="button" class="btn btn-ghost btn-sm" id="mgFolder">${ICONS.folder}<span>${esc(t("mig.pickFolder"))}</span></button>
      <button type="button" class="btn btn-ghost btn-sm" id="mgFile">${ICONS.archive}<span>${esc(t("mig.pickFile"))}</span></button>
    </div>
    ${checkHtml("mgSaves", t("mig.saves"), t("mig.savesHint"))}
    <p class="hint">${esc(t("mig.safe"))}</p>
    <p class="form-error" id="mgError" hidden></p>`;
  const showErr = (text) => {
    const node = $("mgError");
    if (!node) return;
    node.textContent = text || "";
    node.hidden = !text;
  };
  const paint = () => {
    const box = $("mgList");
    if (!box) return;
    box.innerHTML = found.length ? found.map((f, i) => foundCard(f, i, i === picked)).join("") : `<div class="empty small">${esc(t("mig.none"))}</div>`;
  };
  const choice = openModal({
    icon: "search",
    title: t("mig.scanTitle"),
    html,
    wide: true,
    kind: "migrate",
    buttons: [
      { id: "back", label: t("mode.back"), kind: "ghost", left: true, onClick: () => void later(openImportHub) },
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("mig.move"),
        kind: "primary",
        onClick: async (button) => {
          const source = found[picked];
          if (!source) {
            showErr(t("mig.pick"));
            return false;
          }
          button.disabled = true;
          showErr("");
          try {
            created = await invoke("import_local_instance", {
              request: {
                path: source.path,
                name: source.name,
                minecraft_version: source.minecraft_version,
                loader: source.loader,
                loader_version: source.loader_version,
                copy_saves: Boolean($("mgSaves")?.checked)
              }
            });
          } catch (error) {
            showErr(errHuman(error));
            button.disabled = false;
            return false;
          }
        }
      }
    ]
  });
  $("mgList")?.addEventListener("change", (event) => {
    picked = Number(event.target.value);
    for (const card of $("mgList").querySelectorAll(".found")) card.classList.toggle("on", Number(card.dataset.i) === picked);
    showErr("");
  });
  $("mgFolder")?.addEventListener("click", async () => {
    try {
      const one = await invoke("pick_modpack_folder");
      if (!one) return;
      if (!one.minecraft_version) {
        showErr(t("mig.undetected"));
        return;
      }
      found = [one, ...found.filter((f) => f.path !== one.path)];
      picked = 0;
      paint();
    } catch (error) {
      showErr(errHuman(error));
    }
  });
  $("mgFile")?.addEventListener("click", () => {
    closeModal("file");
    later(() => onImport(""));
  });
  invoke("scan_local_modpacks")
    .then(async (list) => {
      await settled();
      found = list;
      picked = found.findIndex((f) => f.minecraft_version);
      paint();
    })
    .catch((error) => {
      found = [];
      paint();
      showErr(errHuman(error));
    });

  if ((await choice) !== "ok" || !created) return;
  addCustomInstance(created);
  selectInstance(created.id, { save: false });
  renderList();
  setIsland("ok", t("mig.moved", { name: created.name }));
}

/** Режим експорту: повна копія (.zip) чи легкий пакет для друга (.mrpack). */
async function chooseExportMode(inst) {
  const picked = { mode: "full", extras: false };
  const choice = openModal({
    icon: "archive",
    title: t("export.title", { name: inst.name }),
    html: `<p>${esc(t("exp.lead"))}</p>
      <div class="mode-tiles mode-tiles-2" id="expModes">
        <button type="button" class="mode-tile on" data-mode="full" aria-pressed="true"><span class="mode-ico" aria-hidden="true">${ICONS.archive}</span><span class="mode-text"><b>${esc(t("exp.full"))}</b><small>${esc(t("exp.fullText"))}</small></span></button>
        <button type="button" class="mode-tile" data-mode="light" aria-pressed="false"><span class="mode-ico" aria-hidden="true">${ICONS.users}</span><span class="mode-text"><b>${esc(t("exp.light"))}</b><small>${esc(t("exp.lightText"))}</small></span></button>
      </div>
      <div class="exp-extra" id="expExtra" hidden>${checkHtml("expExtras", t("exp.extras"), t("exp.extrasHint"))}</div>`,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("exp.next"), kind: "primary", onClick: () => void (picked.extras = Boolean($("expExtras")?.checked)) }
    ]
  });
  $("expModes")?.addEventListener("click", (event) => {
    const tileNode = event.target.closest("[data-mode]");
    if (!tileNode) return;
    for (const b of tileNode.parentElement.children) {
      b.classList.toggle("on", b === tileNode);
      b.setAttribute("aria-pressed", b === tileNode);
    }
    picked.mode = tileNode.dataset.mode;
    $("expExtra").hidden = picked.mode !== "light";
  });
  return (await choice) === "ok" ? picked : null;
}
/** Експорт із вибором режиму; «повна копія» — наявний експорт у .zip. */
export async function onExportChoose(id) {
  const inst = find(id);
  if (!inst?.custom || S.busy || S.updating || S.picking) return;
  if (S.running === id) {
    setIsland("warn", t("mods.running"));
    return;
  }
  const picked = await chooseExportMode(inst);
  if (!picked) return;
  if (picked.mode === "full") return later(() => onExport(id));
  S.picking = true;
  try {
    const report = await busy("export", t("exp.running"), () => invoke("export_light_pack", { instanceId: id, includeExtras: picked.extras }));
    if (!report) {
      idleIsland();
      return;
    }
    setIsland("ok", t("export.done", { name: inst.name }));
    openModal({
      icon: "users",
      title: t("exp.done"),
      html: `<p>${esc(t("exp.doneText", { linked: report.linked, bundled: report.bundled, size: formatSize(report.size_bytes) }))}</p><p>${esc(t("exp.howTo"))}</p><p class="path mono selectable">${esc(report.path)}</p>`,
      buttons: [
        { id: "copy", label: t("export.copy"), kind: "ghost", left: true, onClick: () => (copyText(report.path), false) },
        { id: "close", label: t("common.close"), kind: "primary" }
      ]
    });
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    S.picking = false;
  }
}
/* ═══════════════════════════ 3. ІНСПЕКТОР ═══════════════════════════ */

const ISSUE_ICON = { loader: "box", minecraft: "layers", duplicate: "layers", corrupt: "alert", dependency: "link", ram: "memory" };
function issueRow(issue) {
  const tone = issue.severity === "error" ? "bad" : "warn";
  return `<li class="issue ${tone}">
      <span class="issue-ico" aria-hidden="true">${ICONS[ISSUE_ICON[issue.kind]] || ICONS.alert}</span>
      <span class="issue-text"><b>${esc(t("ins.kind." + issue.kind, { subject: issue.subject }))}</b><small>${esc(issue.detail)}</small>${issue.file ? `<small class="mono">${esc(issue.file)}</small>` : ""}</span>
      ${issue.fixable ? `<span class="tag ok">${esc(t("ins.fixable"))}</span>` : ""}
    </li>`;
}
function inspectorBody(report) {
  const stats =
    statCell(t("ins.mods"), String(report.mods)) +
    statCell(t("ins.errors"), String(report.errors), report.errors ? "bad" : "good") +
    statCell(t("ins.warnings"), String(report.warnings), report.warnings ? "warn" : "good");
  const list = report.issues.length
    ? `<ul class="issue-list">${report.issues.map(issueRow).join("")}</ul>`
    : `<div class="ins-clean">${ICONS.check}<span><b>${esc(t("ins.clean"))}</b><small>${esc(t("ins.cleanText"))}</small></span></div>`;
  return `<div class="usage">${stats}</div>${list}<p class="hint">${esc(t("ins.backupHint"))}</p>`;
}
export function rememberHealth(id, report) {
  S.health[id] = { errors: report.errors, warnings: report.warnings, key: `${id}:${find(id)?.mods_count ?? ""}` };
  renderList();
  renderHero();
}
export async function openInspector(id = S.activeId) {
  const inst = find(id);
  if (!modded(inst) || !inst.installed) {
    setIsland("warn", t("ins.needMods"));
    return;
  }
  let report;
  try {
    setIsland("busy", t("ins.running"));
    report = await invoke("inspect_custom_instance", { instanceId: id });
    idleIsland();
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
    return;
  }
  rememberHealth(id, report);
  showInspector(inst, report);
}
function showInspector(inst, report) {
  const fixable = report.issues.some((i) => i.fixable);
  const buttons = [];
  if (report.can_rollback) buttons.push({ id: "rollback", label: t("ins.rollback"), kind: "ghost", left: true });
  buttons.push({ id: "updates", label: t("upd.open"), kind: "ghost", left: !report.can_rollback });
  buttons.push({ id: "close", label: t("common.close"), kind: fixable ? "ghost" : "primary" });
  if (fixable) buttons.push({ id: "fix", label: t("ins.fix"), kind: "primary" });
  openModal({ icon: "bug", tone: report.errors ? "danger" : "", title: t("ins.title", { name: inst.name }), html: inspectorBody(report), wide: true, kind: "inspector", buttons }).then((choice) => {
    if (choice === "fix") later(() => runAutofix(inst));
    else if (choice === "rollback") later(() => runRollback(inst));
    else if (choice === "updates") later(() => openModUpdates(inst.id));
  });
}
async function runAutofix(inst) {
  if (S.running === inst.id) return setIsland("warn", t("mods.running"));
  try {
    const result = await busy("autofix", t("ins.fixing"), () => invoke("autofix_custom_instance", { instanceId: inst.id }));
    if (!result) return;
    await refreshInstance(inst.id);
    rememberHealth(inst.id, result.report);
    setIsland("ok", t("ins.fixed", { moved: result.quarantined.length, added: result.installed.length }));
    if (result.missing.length) toast({ icon: "alert", tone: "warn", title: t("ins.missingDeps", { list: result.missing.join(", ") }), timeout: 10000 });
    showInspector(find(inst.id) || inst, result.report);
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  }
}
async function runRollback(inst) {
  if (S.running === inst.id) return setIsland("warn", t("mods.running"));
  const ok = await openModal({
    icon: "update",
    title: t("ins.rollbackTitle"),
    html: esc(t("ins.rollbackText")),
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("ins.rollback"), kind: "primary" }
    ]
  });
  if (ok !== "ok") return;
  try {
    const report = await busy("rollback", t("ins.rollingBack"), () => invoke("rollback_custom_instance", { instanceId: inst.id }));
    if (!report) return;
    await refreshInstance(inst.id);
    rememberHealth(inst.id, report);
    setIsland("ok", t("ins.rolledBack"));
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  }
}

/* ═══════════════════════════ 3. ОНОВЛЕННЯ МОДІВ ═══════════════════════════ */

function updateRow(u, index) {
  const icon = u.icon_url ? `<img src="${esc(u.icon_url)}" alt="" loading="lazy" draggable="false">` : ICONS.box;
  const changelog = u.changelog.trim() ? `<details class="upd-log"><summary>${esc(t("upd.changelog"))}</summary><div class="md">${renderMarkdown(u.changelog)}</div></details>` : "";
  return `<li class="upd">
      <label class="upd-head"><input type="checkbox" data-u="${index}" checked>
        <span class="upd-ico" aria-hidden="true">${icon}</span>
        <span class="upd-text"><b>${esc(u.title)}</b><small class="mono">${esc(u.current || "?")} → ${esc(u.latest)}${u.date ? " · " + esc(u.date) : ""}</small></span>
      </label>${changelog}
    </li>`;
}
export async function openModUpdates(id = S.activeId) {
  const inst = find(id);
  if (!modded(inst) || !inst.installed) {
    setIsland("warn", t("ins.needMods"));
    return;
  }
  let updates = [];
  let selected = [];
  const chosen = () => [...($("updList")?.querySelectorAll("input:checked") || [])].map((input) => updates[Number(input.dataset.u)]).filter(Boolean);
  const label = () => t("upd.go", { n: $("updList") ? $("updList").querySelectorAll("input:checked").length : 0 });
  const choice = openModal({
    icon: "update",
    title: t("upd.title", { name: inst.name }),
    wide: true,
    kind: "updates",
    html: `<p>${esc(t("upd.lead"))}</p><ul class="upd-list" id="updList"><li class="skeleton"></li><li class="skeleton"></li></ul><p class="form-error" id="updError" hidden></p>`,
    buttons: [
      { id: "cancel", label: t("common.close"), kind: "ghost" },
      { id: "ok", label: t("upd.go", { n: 0 }), kind: "primary", onClick: () => void (selected = chosen()) }
    ]
  });
  const okButton = el.modalActions.lastElementChild;
  okButton.disabled = true;
  const sync = () => {
    okButton.textContent = label();
    okButton.disabled = !$("updList")?.querySelector("input:checked");
  };
  $("updList")?.addEventListener("change", sync);
  try {
    updates = await invoke("check_mod_updates", { instanceId: id });
    await settled();
    const box = $("updList");
    if (box) {
      box.innerHTML = updates.length ? updates.map(updateRow).join("") : `<li class="ins-clean">${ICONS.check}<span><b>${esc(t("upd.none"))}</b><small>${esc(t("upd.noneText"))}</small></span></li>`;
      sync();
    }
  } catch (error) {
    const node = $("updError");
    if (node) {
      node.textContent = errHuman(error);
      node.hidden = false;
    }
    $("updList") && ($("updList").innerHTML = "");
  }
  if ((await choice) !== "ok" || !selected.length) return;
  if (S.running === id) return setIsland("warn", t("mods.running"));
  try {
    const result = await busy("updates", t("upd.running", { n: selected.length }), () =>
      invoke("update_mods", { instanceId: id, updates: selected.map((u) => ({ project_id: u.project_id, version_id: u.version_id, filename: u.filename })) })
    );
    if (!result) return;
    await refreshInstance(id);
    setIsland(result.failed.length ? "warn" : "ok", t("upd.done", { n: result.updated }));
    if (result.failed.length) toast({ icon: "alert", tone: "warn", title: t("upd.failed", { list: result.failed.join(", ") }), timeout: 10000 });
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  }
}

/* ═══════════════════════════ 4. ГРА З ДРУГОМ ═══════════════════════════ */

let coopOpen = false;
/** Майстер «Гра з другом» для збірки з модами. Повторний клік, поки вікно відкрите, ігнорується. */
export async function openCoopWizard(id = S.activeId) {
  if (coopOpen) return;
  const inst = find(id);
  if (!modded(inst)) {
    setIsland("warn", t("coop.needLoader"));
    return;
  }
  if (S.busy || S.updating) {
    setIsland("warn", t("coop.busy"));
    return;
  }
  coopOpen = true;
  try {
    await coopWizard(id, inst);
  } finally {
    coopOpen = false;
  }
}
async function coopWizard(id, inst) {
  // Збірку ще не встановлено: моди для гри з другом додадуться зараз, грати — після встановлення.
  const notInstalled = !inst.installed;
  const form = { mode: "lan" };
  const steps = () => `<ol class="coop-steps">${[1, 2, 3].map((n) => `<li>${esc(t(`coop.${form.mode}${n}`))}</li>`).join("")}</ol>`;
  const choice = openModal({
    icon: "users",
    title: t("coop.title"),
    wide: true,
    kind: "coop",
    html: `<p class="create-lead">${esc(t("coop.lead"))}</p>
      ${segHtml("coopMode", [["lan", t("coop.lan")], ["internet", t("coop.internet")]], form.mode)}
      <div class="coop-how" id="coopHow">${steps()}</div>
      ${checkHtml("coopOffline", t("coop.offline"), t("coop.offlineHint"))}
      ${checkHtml("coopVoice", t("coop.voice"), t("coop.voiceHint"))}
      <p class="hint">${esc(t("coop.samePack"))}</p>
      ${notInstalled ? `<p class="hint warn">${esc(t("coop.notInstalled"))}</p>` : ""}`,
    buttons: [
      { id: "share", label: t("coop.share"), kind: "ghost", left: true },
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("coop.go"), kind: "primary", onClick: () => void (form.offline = $("coopOffline").checked, form.voice = $("coopVoice").checked) }
    ]
  });
  bindSeg($("coopMode"), (value) => {
    form.mode = value;
    $("coopHow").innerHTML = steps();
  });
  const picked = await choice;
  if (picked === "share") return later(() => onExportChoose(id));
  if (picked !== "ok") return;
  const internet = form.mode === "internet";
  if (!internet && !form.offline && !form.voice) {
    setIsland(notInstalled ? "warn" : "ok", t(notInstalled ? "coop.readyInstall" : "coop.ready"));
    return;
  }
  if (S.running === id) return setIsland("warn", t("mods.running"));
  if (S.busy || S.updating) return setIsland("warn", t("coop.busy"));
  try {
    const report = await busy("coop", t("coop.installing"), () => invoke("setup_coop", { instanceId: id, internet, offlineFriend: form.offline, voice: form.voice }));
    if (!report) return;
    await refreshInstance(id);
    if (report.missing.length) setIsland("warn", t("coop.partial", { list: report.missing.join(", ") }));
    else setIsland(notInstalled ? "warn" : "ok", t(notInstalled ? "coop.doneInstall" : "coop.done"));
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  }
}

/* ═══════════════════════════ 5. ВІДЕОКАРТА І ПК ═══════════════════════════ */

const GPU_CHOICES = ["auto", "discrete", "integrated"];
/** Стандартний вибір (як у бекенді): дискретна, якщо вона є або список невідомий; інакше «Авто». */
const DEFAULT_GPU = "discrete";
function defaultGpu(specs) {
  const real = (specs?.gpus || []).filter((g) => g.kind !== "virtual");
  return !real.length || real.some((g) => g.kind === "discrete") ? DEFAULT_GPU : "auto";
}
/** Обраної відеокарти фізично немає — гра запуститься як «Авто». */
function gpuMissing(specs, value) {
  const real = (specs?.gpus || []).filter((g) => g.kind !== "virtual");
  return Boolean(real.length) && (value === "discrete" || value === "integrated") && !real.some((g) => g.kind === value);
}
function gpuHint(specs, value) {
  const found = gpuDetected(specs) || t("gpu.none");
  return gpuMissing(specs, value) ? found + " · " + t("gpu.missing", { v: t("gpu." + value) }) : found;
}
let specsCache = null;
function loadSpecs() {
  specsCache ||= invoke("get_pc_specs").catch((error) => {
    specsCache = null;
    throw error;
  });
  return specsCache;
}
function gpuNames(specs, kind) {
  return (specs?.gpus || []).filter((g) => g.kind === kind).map((g) => g.name);
}
function gpuDetected(specs) {
  const discrete = gpuNames(specs, "discrete");
  const integrated = gpuNames(specs, "integrated");
  return [discrete.length ? t("gpu.discreteIs", { name: discrete.join(", ") }) : "", integrated.length ? t("gpu.integratedIs", { name: integrated.join(", ") }) : ""].filter(Boolean).join(" · ");
}
/** Налаштування → «Відеокарта». */
export function renderGpuSetting() {
  const seg = $("gpuSeg");
  if (!seg) return;
  const mark = (value) => {
    for (const button of seg.querySelectorAll("[data-gpu]")) {
      const on = button.dataset.gpu === value;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", on);
    }
  };
  mark(S.settings?.gpu_preference || DEFAULT_GPU);
  loadSpecs()
    .then((specs) => {
      // Гравець ще не обирав сам — бекенд підлаштував вибір під знайдені адаптери (get_pc_specs).
      if (S.settings && !S.settings.gpu_user_set) S.settings.gpu_preference = defaultGpu(specs);
      const value = S.settings?.gpu_preference || DEFAULT_GPU;
      mark(value);
      const hint = $("gpuFound");
      if (hint) {
        hint.textContent = gpuHint(specs, value);
        hint.classList.toggle("warn", gpuMissing(specs, value));
      }
    })
    .catch(() => {});
}
async function saveGpu(value) {
  if (!GPU_CHOICES.includes(value)) return;
  const previous = S.settings.gpu_preference;
  const userSet = S.settings.gpu_user_set;
  S.settings.gpu_preference = value;
  S.settings.gpu_user_set = true;
  renderGpuSetting();
  try {
    await invoke("save_settings", { patch: { gpu_preference: value } });
  } catch (error) {
    S.settings.gpu_preference = previous;
    S.settings.gpu_user_set = userSet;
    renderGpuSetting();
    setIsland("error", errHuman(error));
  }
}
/** Відеокарта лише для однієї збірки. */
export async function openGpuDialog(id = S.activeId) {
  const inst = find(id);
  if (!inst?.custom) return;
  let value = inst.gpu_preference || "";
  const global = t("gpu." + (S.settings?.gpu_preference || DEFAULT_GPU));
  const choice = openModal({
    icon: "image",
    title: t("gpu.packTitle", { name: inst.name }),
    html: `<p>${esc(t("gpu.packLead"))}</p>
      ${segHtml("gpuPack", [["", t("gpu.inherit", { v: global })], ...GPU_CHOICES.map((g) => [g, t("gpu." + g)])], value)}
      <p class="hint" id="gpuPackFound">…</p><p class="hint">${esc(t("gpu.hint"))}</p>`,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("common.save"), kind: "primary" }
    ]
  });
  let specsNow = null;
  const paintFound = () => {
    const node = $("gpuPackFound");
    if (!node || !specsNow) return;
    const effective = value || S.settings?.gpu_preference || DEFAULT_GPU;
    node.textContent = gpuHint(specsNow, effective);
    node.classList.toggle("warn", gpuMissing(specsNow, effective));
  };
  bindSeg($("gpuPack"), (v) => {
    value = v;
    paintFound();
  });
  loadSpecs()
    .then((specs) => {
      specsNow = specs;
      paintFound();
    })
    .catch(() => {});
  if ((await choice) !== "ok") return;
  try {
    await invoke("set_custom_gpu", { instanceId: id, preference: value });
    inst.gpu_preference = value;
    setIsland("ok", t("gpu.saved", { name: inst.name }));
  } catch (error) {
    setIsland("error", errHuman(error));
  }
}
function specsText(specs) {
  const lines = [`OS: ${specs.os}`, `CPU: ${specs.cpu} (${specs.cores}C/${specs.threads}T${specs.cpu_mhz ? ", " + specs.cpu_mhz + " MHz" : ""})`, `RAM: ${formatRam(specs.ram_total_mb)}`];
  for (const m of specs.ram) lines.push(`  ${m.slot || "—"}: ${formatRam(m.size_mb)} ${m.kind}${m.speed_mhz ? " " + m.speed_mhz + " MHz" : ""}${m.manufacturer ? " (" + m.manufacturer + ")" : ""}`);
  for (const g of specs.gpus) lines.push(`GPU: ${g.name}${g.vram_mb ? " · " + formatRam(g.vram_mb) : ""} (${g.kind})${g.driver ? " · driver " + g.driver : ""}`);
  return lines.join("\n");
}
export function renderPcCard() {
  const box = $("pcSpecs");
  if (!box || box.dataset.done === "1") return;
  loadSpecs()
    .then((specs) => {
      box.dataset.done = "1";
      const row = (label, value) => `<dt>${esc(label)}</dt><dd>${value}</dd>`;
      const ram = specs.ram.length
        ? `<ul class="pc-list">${specs.ram.map((m) => `<li><b>${esc(formatRam(m.size_mb))}</b> ${esc(m.kind)}${m.speed_mhz ? ` · ${m.speed_mhz} MHz` : ""}<small>${esc([m.slot, m.manufacturer].filter(Boolean).join(" · "))}</small></li>`).join("")}</ul>`
        : esc(formatRam(specs.ram_total_mb));
      const gpus = specs.gpus.length
        ? `<ul class="pc-list">${specs.gpus.map((g) => `<li><b>${esc(g.name)}</b> <span class="tag">${esc(t("gpu.kind." + g.kind))}</span>${g.vram_mb ? ` · ${esc(formatRam(g.vram_mb))}` : ""}<small>${esc(g.driver ? t("pc.driver", { v: g.driver }) : "")}</small></li>`).join("")}</ul>`
        : esc(t("gpu.none"));
      box.innerHTML =
        row(t("pc.os"), esc(specs.os || "—")) +
        row(t("pc.cpu"), `${esc(specs.cpu || "—")}<small>${esc(t("pc.cores", { c: specs.cores, t: specs.threads }))}</small>`) +
        row(t("pc.ram", { total: formatRam(specs.ram_total_mb) }), ram) +
        row(t("pc.gpu"), gpus);
      $("pcCopy").disabled = false;
      $("pcCopy").onclick = async () => {
        if (await copyText(specsText(specs))) setIsland("ok", t("pc.copied"));
      };
    })
    .catch((error) => {
      box.innerHTML = `<dd class="muted">${esc(errHuman(error))}</dd>`;
    });
}

/* ═══════════════════════════ ПІДКЛЮЧЕННЯ ═══════════════════════════ */

export function initTools() {
  $("gpuSeg")?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-gpu]");
    if (button) saveGpu(button.dataset.gpu);
  });
  document.addEventListener("settings:refresh", () => {
    renderGpuSetting();
    renderPcCard();
  });
  el.healthBadge?.addEventListener("click", () => openInspector());
}
