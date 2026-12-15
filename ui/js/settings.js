import { invoke } from "./api.js";
import { loadAppearance, refreshAppearance } from "./appearance.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderHero } from "./hero.js";
import { lang, plural, t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { loadProject, renderList } from "./instances.js";
import { setIsland } from "./island.js";
import { settled } from "./motion.js";
import { renderPlay, renderRamNote } from "./play.js";
import { hideProgress } from "./progress.js";
import { ENABLE_CURSEFORGE, S, current, reduceMotion } from "./state.js";
import { confirmDialog, errHuman, openModal, showError } from "./ui.js";
import { errText, esc, formatRam, formatSize, loaderIcon } from "./util.js";

/* ═══════════════════════════ НАЛАШТУВАННЯ ═══════════════════════════ */

export function recommendedRam() {
  const inst = current();
  const base = inst?.recommended_ram_mb || 4096;
  return Math.min(Math.max(1024, base), S.maxRam);
}
export function renderRamHint() {
  const min = Number(el.ram.min);
  const max = Number(el.ram.max);
  const value = Number(el.ram.value);
  const rec = recommendedRam();
  const highFrom = Math.max(rec, Math.round(S.totalRam * 0.75));
  el.ram.style.setProperty("--fill", ((value - min) / Math.max(1, max - min)) * 100 + "%");
  el.ram.style.setProperty("--rec", Math.min(100, ((highFrom - min) / Math.max(1, max - min)) * 100) + "%");
  el.ramValue.textContent = formatRam(value);
  el.ramMin.textContent = formatRam(min);
  el.ramMax.textContent = formatRam(max);
  el.ramHint.textContent = t("settings.ramHint", { total: formatRam(Math.round(S.totalRam / 256) * 256), rec: formatRam(rec) });
  let warn = "";
  if (value > highFrom) warn = t("settings.ramHigh");
  else if (value < rec) warn = t("settings.ramLow");
  el.ramWarn.hidden = !warn;
  el.ramWarn.textContent = warn;
  el.ramRecommended.hidden = value === rec;
}
let ramSaveTimer = 0;
export function saveRam() {
  clearTimeout(ramSaveTimer);
  ramSaveTimer = setTimeout(() => {
    S.settings.ram_mb = Number(el.ram.value);
    renderRamNote();
    invoke("save_settings", { patch: { ram_mb: S.settings.ram_mb } }).catch((e) => setIsland("error", errText(e)));
  }, 250);
}
/* ───────── пресет графіки: окремо для кожної збірки ───────── */

const PRESETS = ["low", "medium", "high", "ultra"];
/** Значення списку «Для збірки», що означає стандартний пресет для збірок без власного. */
const PRESET_DEFAULT = "*";
/** Вибір у списку; `null` — стежити за активною збіркою. */
let presetFor = null;
let presetDd = null;
let presetSig = "";

const presetName = (preset) => t("preset." + (PRESETS.includes(preset) ? preset : "medium"));
const defaultPreset = () => S.settings?.graphics_preset || "medium";
/** Пресет, який діє для збірки: власний або стандартний. */
function instancePreset(inst) {
  return PRESETS.includes(inst?.graphics_preset) ? inst.graphics_preset : defaultPreset();
}
/** Збірка проєкту, якої ще немає на диску: обрати пресет саме для неї можна після встановлення. */
const presetBlocked = (inst) => Boolean(inst && !inst.installed && !inst.custom);

function presetTarget() {
  const list = S.view?.instances || [];
  const wanted = presetFor ?? (S.activeId || PRESET_DEFAULT);
  return wanted === PRESET_DEFAULT || list.some((i) => i.id === wanted) ? wanted : PRESET_DEFAULT;
}

export function renderPreset() {
  const list = S.view?.instances || [];
  if (!presetDd) {
    presetDd = new Dropdown({
      className: "dd-sm dd-rich",
      label: t("preset.for"),
      showSub: true,
      triggerBadges: false,
      minWidth: 300,
      search: true,
      searchPh: t("preset.searchBuild"),
      onChange: (value) => {
        presetFor = value;
        renderPreset();
      }
    });
    presetDd.mount($("presetTarget"));
  }
  const target = presetTarget();
  const sig = [lang, defaultPreset(), target, ...list.map((i) => [i.id, i.name, i.loader, i.graphics_preset, i.installed].join(":"))].join("|");
  if (sig !== presetSig) {
    presetSig = sig;
    presetDd.trigger.setAttribute("aria-label", t("preset.for"));
    presetDd.opts.searchPh = t("preset.searchBuild");
    presetDd.setItems(
      [
        { value: PRESET_DEFAULT, label: t("preset.defaultTarget"), sub: t("preset.defaultSub", { v: presetName(defaultPreset()) }), icon: ICONS.layers },
        ...list.map((inst) => ({
          value: inst.id,
          label: inst.name,
          sub: presetBlocked(inst)
            ? t("preset.subInstall")
            : PRESETS.includes(inst.graphics_preset)
              ? t("preset.subOwn", { v: presetName(inst.graphics_preset) })
              : t("preset.subInherit", { v: presetName(defaultPreset()) }),
          icon: loaderIcon(inst.loader),
          search: [inst.minecraft_version, inst.loader].join(" ")
        }))
      ],
      target
    );
  }

  const inst = target === PRESET_DEFAULT ? null : list.find((i) => i.id === target);
  const own = inst && PRESETS.includes(inst.graphics_preset) ? inst.graphics_preset : "";
  const value = inst ? instancePreset(inst) : defaultPreset();
  const blocked = presetBlocked(inst);
  for (const button of el.presetSeg.querySelectorAll("[data-preset]")) {
    const on = button.dataset.preset === value;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", on);
    button.disabled = blocked;
  }
  let state;
  if (!inst) state = t("preset.stateDefault");
  else if (blocked) state = t("preset.stateInstall", { name: inst.name });
  else if (own) state = t(S.running === inst.id ? "preset.stateOwnRunning" : "preset.stateOwn", { name: inst.name });
  else state = t("preset.stateInherit", { name: inst.name, v: presetName(defaultPreset()) });
  $("presetState").textContent = state;
  $("presetOwn").hidden = !own;
  $("presetReset").hidden = !own;
}

/** Зберігає пресет збірки (`""` — як стандартний) і одразу застосовує його до її options.txt. */
async function setInstancePreset(id, preset) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst) return null;
  const change = await invoke("set_instance_preset", { instanceId: id, preset });
  inst.graphics_preset = change.preset;
  const v = presetName(change.effective);
  if (!change.preset) setIsland("ok", t("preset.resetDone", { name: inst.name, v }));
  else if (change.applied) setIsland("ok", t("preset.savedApplied", { name: inst.name, v }));
  else setIsland("ok", t("preset.savedPending", { name: inst.name, v }));
  return change;
}

/** Клік по Low / Medium / High / Ultra у картці налаштувань: зберігається для обраної збірки. */
export async function onPresetPick(preset) {
  if (!PRESETS.includes(preset)) return;
  const target = presetTarget();
  if (target === PRESET_DEFAULT) {
    if (preset === S.settings.graphics_preset) return;
    const previous = S.settings.graphics_preset;
    S.settings.graphics_preset = preset;
    renderPreset();
    try {
      await invoke("save_settings", { patch: { graphics_preset: preset } });
      setIsland("ok", t("preset.defaultSaved", { v: presetName(preset) }));
    } catch (error) {
      S.settings.graphics_preset = previous;
      renderPreset();
      setIsland("error", errText(error));
    }
    return;
  }
  const inst = S.view?.instances.find((i) => i.id === target);
  if (!inst || presetBlocked(inst) || inst.graphics_preset === preset) return;
  el.presetSeg.classList.add("saving");
  try {
    await setInstancePreset(target, preset);
  } catch (error) {
    setIsland("error", errHuman(error));
  } finally {
    el.presetSeg.classList.remove("saving");
    renderPreset();
  }
}

export async function onPresetReset() {
  const target = presetTarget();
  if (target === PRESET_DEFAULT) return;
  try {
    await setInstancePreset(target, "");
  } catch (error) {
    setIsland("error", errHuman(error));
  }
  renderPreset();
}

/** Меню збірки → «Пресет графіки…»: вибір зберігається для цієї збірки одразу при кліку. */
export async function openPresetDialog(id = S.activeId) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst) return;
  const options = [["", t("preset.inheritOption", { v: presetName(defaultPreset()) })], ...PRESETS.map((p) => [p, presetName(p)])];
  const seg = `<div class="seg seg-wrap" id="pdSeg" role="radiogroup" aria-label="${esc(t("settings.graphics"))}">${options
    .map(([value, label]) => `<button type="button" role="radio" data-pd="${value}">${esc(label)}</button>`)
    .join("")}</div>`;
  const choice = openModal({
    icon: "image",
    title: t("preset.packTitle", { name: inst.name }),
    html: `<p>${esc(t("preset.packLead"))}</p>${seg}<p class="hint" id="pdState"></p><p class="hint">${esc(t("settings.presetHint"))}</p>`,
    buttons: [{ id: "done", label: t("common.done"), kind: "primary" }]
  });
  const paint = () => {
    const own = PRESETS.includes(inst.graphics_preset) ? inst.graphics_preset : "";
    for (const button of $("pdSeg")?.querySelectorAll("[data-pd]") || []) {
      const on = button.dataset.pd === own;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", String(on));
      button.disabled = presetBlocked(inst);
    }
    const node = $("pdState");
    if (node) node.textContent = presetBlocked(inst) ? t("preset.stateInstall", { name: inst.name }) : own ? t(S.running === inst.id ? "preset.stateOwnRunning" : "preset.stateOwn", { name: inst.name }) : t("preset.stateInherit", { name: inst.name, v: presetName(defaultPreset()) });
  };
  paint();
  let saving = false;
  $("pdSeg").addEventListener("click", async (event) => {
    const button = event.target.closest("[data-pd]");
    if (!button || saving || button.disabled) return;
    const value = button.dataset.pd;
    if (value === (inst.graphics_preset || "")) return;
    saving = true;
    $("pdSeg").classList.add("saving");
    try {
      await setInstancePreset(id, value);
    } catch (error) {
      setIsland("error", errHuman(error));
    } finally {
      saving = false;
      $("pdSeg")?.classList.remove("saving");
      paint();
    }
  });
  await choice;
  presetSig = "";
  if (S.tab === "settings") renderPreset();
}
const GAME_LANGS = [
  ["uk_ua", "Українська"],
  ["en_us", "English (US)"],
  ["en_gb", "English (UK)"],
  ["pl_pl", "Polski"],
  ["de_de", "Deutsch"],
  ["fr_fr", "Français"],
  ["es_es", "Español"],
  ["cs_cz", "Čeština"],
  ["be_by", "Беларуская"],
  ["ru_ru", "Русский"]
];
const gameLangDd = new Dropdown({
  className: "dd-sm",
  minWidth: 200,
  items: GAME_LANGS.map(([value, label]) => ({ value, label, sub: value })),
  onChange: (value) => {
    S.settings.game_lang = value;
    invoke("save_settings", { patch: { game_lang: value } }).catch((e) => setIsland("error", errText(e)));
  }
});
export async function refreshSettings() {
  renderRamHint();
  renderPreset();
  if (!el.gameLangDd.firstChild) gameLangDd.mount(el.gameLangDd);
  gameLangDd.trigger.setAttribute("aria-label", t("settings.gameLang"));
  gameLangDd.setValue(S.settings.game_lang);
  el.dataDir.textContent = S.settings.data_dir;
  el.resetDir.hidden = S.settings.data_dir === S.settings.default_data_dir;
  el.aboutText.textContent = t("settings.about", { v: S.launcherVersion });
  el.versionText.textContent = "v" + S.launcherVersion;
  el.autoUpdate.checked = Boolean(S.settings.auto_update_launcher);
  el.autoLaunch.checked = Boolean(S.settings.auto_launch_after_install);
  renderSysInfo();
  paintSounds();
  document.dispatchEvent(new Event("settings:refresh"));
  refreshAppearance();
  renderDanger();
  renderCurseForge();
  renderMirrors();
  // Обхід тек збірок і дзеркала — після того, як вкладка в'їхала.
  await settled();
  invoke("mirrors_info")
    .then((info) => {
      S.mirrors = info;
      renderMirrors();
    })
    .catch(() => {});
  try {
    S.disk = await invoke("list_installed");
  } catch {
    S.disk = [];
  }
  renderDisk();
}
/** «Про лаунчер»: версія та відомості про систему (для звітів адміністратору). */
function renderSysInfo() {
  const os = navigator.userAgentData?.platform || (navigator.userAgent.includes("Windows") ? "Windows" : navigator.platform || "—");
  const rows = [
    [t("set.sysVersion"), "v" + (S.launcherVersion || "—")],
    [t("set.sysOs"), os],
    [t("set.sysRam"), S.totalRam ? formatRam(S.totalRam) : "—"],
    [t("set.sysData"), S.settings.data_dir || "—"]
  ];
  const html = rows.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd class="selectable">${esc(v)}</dd></div>`).join("");
  if (el.sysInfo.innerHTML !== html) el.sysInfo.innerHTML = html;
}

/* ─── навігація по розділах налаштувань: плавний перехід і scroll-spy ─── */

const SPY_OFFSET = 72;
let spyFrame = 0;
let spyHold = 0;
let spyCurrent = "";

function settingsScroller() {
  return el.settingsMain.closest(".view");
}
function markNav(id) {
  if (!id || id === spyCurrent) return;
  spyCurrent = id;
  const link = el.settingsNav.querySelector(`a[data-target="${CSS.escape(id)}"]`);
  const section = link?.dataset.section || id;
  for (const a of el.settingsNav.querySelectorAll("a[data-target]")) {
    const on = a.dataset.target === id || a.dataset.target === section;
    a.classList.toggle("on", on);
    if (a.dataset.target === id) a.setAttribute("aria-current", "location");
    else a.removeAttribute("aria-current");
  }
}
/** Найнижчий заголовок / картка, верх якої вже пройшов верх області прокрутки. */
function spyTarget() {
  const scroller = settingsScroller();
  const top = scroller.getBoundingClientRect().top + SPY_OFFSET;
  const links = [...el.settingsNav.querySelectorAll("a[data-target]")];
  if (scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2) return links.at(-1)?.dataset.target;
  let best = links[0]?.dataset.target;
  let bestTop = -Infinity;
  for (const a of links) {
    const node = document.getElementById(a.dataset.target);
    const y = node?.getBoundingClientRect().top;
    if (y !== undefined && y <= top && y >= bestTop) {
      best = a.dataset.target;
      bestTop = y;
    }
  }
  return best;
}
function onSpyScroll() {
  if (spyFrame || Date.now() < spyHold) return;
  spyFrame = requestAnimationFrame(() => {
    spyFrame = 0;
    if (S.tab === "settings") markNav(spyTarget());
  });
}
/** Підключається один раз (main.js): одна пара слухачів на весь час роботи. */
export function initSettingsNav() {
  const scroller = settingsScroller();
  el.settingsNav.addEventListener("click", (event) => {
    const link = event.target.closest("a[data-target]");
    if (!link) return;
    event.preventDefault();
    const target = document.getElementById(link.dataset.target);
    if (!target) return;
    // Поки триває плавна прокрутка, пункт не «пробігає» проміжні розділи.
    spyHold = Date.now() + 900;
    spyCurrent = "";
    markNav(link.dataset.target);
    target.scrollIntoView({ behavior: reduceMotion.matches ? "auto" : "smooth", block: "start" });
  });
  scroller.addEventListener("scroll", onSpyScroll, { passive: true });
  scroller.addEventListener("scrollend", () => {
    spyHold = 0;
    onSpyScroll();
  });
  markNav(el.settingsNav.querySelector("a[data-target]")?.dataset.target);
}
export function renderCurseForge() {
  el.cfBlock.hidden = !ENABLE_CURSEFORGE;
  if (!ENABLE_CURSEFORGE) return;
  const s = S.settings;
  const dot = el.cfState.querySelector(".src-dot");
  const text = el.cfState.lastElementChild;
  const ready = s.curseforge_key_set || s.curseforge_key_env;
  dot.classList.toggle("ok", ready);
  text.textContent = s.curseforge_key_set ? t("settings.cfSet", { hint: s.curseforge_key_hint }) : s.curseforge_key_env ? t("settings.cfEnv") : t("settings.cfNone");
  el.cfClear.hidden = !s.curseforge_key_set;
}
function hostOf(template) {
  return String(template).replace(/^https:\/\//, "").split("/")[0];
}
function renderMirrors() {
  const info = S.mirrors;
  if (!info) {
    el.mirrorSource.textContent = "";
    el.mirrorList.innerHTML = "";
    el.mirrorCustom.textContent = "";
    return;
  }
  el.mirrorSource.textContent = t("mirrors.source." + info.source);
  const down = new Set(info.down || []);
  const chip = (host) => {
    // Ліміт api.github.com стосується лише оновлень лаунчера — дзеркала збірок лишаються «зеленими».
    const limited = host === "api.github.com" && info.api_limited_secs > 0;
    const state = down.has(host) ? "down" : limited ? "limited" : host === info.preferred ? "fast" : "";
    const title = state === "down" ? t("mirrors.down") : state === "limited" ? t("mirrors.limited", { m: Math.ceil(info.api_limited_secs / 60) }) : state === "fast" ? t("mirrors.fast") : host;
    return `<span class="mirror${state ? " " + state : ""}" title="${esc(title)}"><i></i>${esc(host)}</span>`;
  };
  const group = (label, list) => {
    const hosts = [...new Set(list.map(hostOf))];
    return `<div class="mirror-group"><small>${esc(label)}</small><div class="mirror-chips">${hosts.map(chip).join("")}</div></div>`;
  };
  const direct = (info.direct || []).map((d) => d.base);
  el.mirrorList.innerHTML = group(t("mirrors.content"), [...direct, ...info.content]) + group(t("mirrors.update"), info.update);
  el.mirrorCustom.textContent = t("mirrors.custom", { file: info.custom_file, format: '{"content": [...], "update": [...], "direct": {"owner/repo": "https://…"}}' });
}
export async function saveSettingsPatch(patch) {
  const view = await invoke("save_settings", { patch });
  // Палітру, оформлення, макет і стандартний фон ведуть appearance.js, layout.js і backdrop.js: їхня новіша зміна могла ще не дійти до бекенда.
  const { theme, appearance, layout_mode, hero_backdrop } = S.settings;
  if (view) S.settings = { ...S.settings, ...view, theme, appearance, layout_mode, hero_backdrop };
  return view;
}
let diskSig = "";

export function renderDisk() {
  const total = S.disk.reduce((sum, d) => sum + d.size_bytes, 0);
  el.installedTotal.textContent = S.disk.length ? t("settings.installedTotal", { size: formatSize(total) }) : "";
  el.deleteAll.hidden = S.disk.length === 0;
  el.deleteAll.disabled = Boolean(S.busy) || Boolean(S.running);
  // Той самий вміст — список не перебудовується.
  const sig = JSON.stringify([lang, S.disk, S.running, Boolean(S.busy), S.binding?.code || ""]);
  if (sig === diskSig && el.diskList.firstElementChild) return;
  diskSig = sig;
  if (!S.disk.length) {
    el.diskList.innerHTML = `<p class="hint">${esc(t("settings.installedEmpty"))}</p>`;
    return;
  }
  el.diskList.innerHTML = S.disk
    .map((d) => {
      const notes = [formatSize(d.size_bytes)];
      if (d.pack_version) notes.push("v" + d.pack_version);
      if (d.kept_personal) notes.push(t("settings.kept"));
      else if (!d.installed) notes.push(t("settings.partial"));
      if (d.project && S.binding && d.project.toLowerCase() !== S.binding.code.toLowerCase()) notes.push(t("settings.fromProject", { code: d.project }));
      return `<div class="disk-row" data-disk="${esc(d.id)}">
        <span><b>${esc(d.name)}</b><small>${esc(notes.join(" · "))}</small></span>
        <button class="icon-sm" type="button" data-act="folder" title="${esc(t("settings.open"))}" aria-label="${esc(t("settings.open"))}">${ICONS.folder}</button>
        <button class="icon-sm danger" type="button" data-act="delete" title="${esc(t("delete.go"))}" aria-label="${esc(t("delete.go"))}" ${S.running === d.id || S.busy ? "disabled" : ""}>${ICONS.trash}</button>
      </div>`;
    })
    .join("");
}
/** Перемикачі звуку в налаштуваннях і на екрані першого входу — одне значення в config.json. */
export function paintSounds() {
  const on = S.settings?.notification_sounds !== false;
  el.soundToggle.checked = on;
  el.obSound.checked = on;
}

export async function setSounds(on) {
  const previous = S.settings.notification_sounds;
  S.settings.notification_sounds = on;
  paintSounds();
  try {
    await invoke("save_settings", { patch: { notification_sounds: on } });
  } catch (error) {
    S.settings.notification_sounds = previous;
    paintSounds();
    setIsland("error", errText(error));
  }
}

export async function onDeleteAll() {
  if (!S.disk.length || S.busy || S.running) return;
  const total = S.disk.reduce((sum, d) => sum + d.size_bytes, 0);
  const ok = await confirmDialog({
    icon: "trash",
    tone: "danger",
    title: t("deleteAll.title"),
    html: t("deleteAll.text", { n: `<b>${plural(S.disk.length, "plural.packs")}</b>`, size: `<b>${formatSize(total)}</b>` }),
    ok: t("deleteAll.go"),
    danger: true
  });
  if (!ok || S.busy || S.running) return;
  S.busy = "danger";
  renderPlay();
  try {
    await invoke("delete_all_instances");
    setIsland("ok", t("deleteAll.done"));
    for (const inst of S.view?.instances || []) {
      inst.installed = false;
      inst.update_available = false;
      inst.local_version = "";
    }
    renderList();
    renderHero();
    S.busy = null;
    refreshSettings();
  } catch (error) {
    showError(error);
  } finally {
    S.busy = null;
    renderPlay();
    renderDisk();
  }
}
export async function changeDataDir(path) {
  const moveChoice = await openModal({
    icon: "folder",
    title: t("dir.moveTitle"),
    html: t("dir.moveText", { path: esc(path) }),
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost", left: true },
      { id: "fresh", label: t("dir.noMove"), kind: "ghost" },
      { id: "move", label: t("dir.move"), kind: "primary" }
    ]
  });
  if (!moveChoice || moveChoice === "cancel") return;
  S.busy = "dir";
  renderPlay();
  setIsland("busy", t("play.wait"));
  try {
    const result = await invoke("set_data_dir", { path, moveFiles: moveChoice === "move" });
    S.settings.data_dir = result;
    setIsland("ok", t("dir.done"));
    await loadProject({ quiet: true });
  } catch (error) {
    showError(error);
  } finally {
    S.busy = null;
    renderPlay();
    refreshSettings();
  }
}
export async function onChangeDir() {
  if (S.busy || S.running || S.picking) return;
  S.picking = true;
  let picked = null;
  try {
    picked = await invoke("pick_folder");
  } catch (error) {
    showError(error);
  } finally {
    S.picking = false;
  }
  if (picked) await changeDataDir(picked);
}
/* ═══════════════════════════ DANGER ZONE ═══════════════════════════ */

/** Підтвердження незворотної дії: кнопка активується лише після введення слова-підтвердження
 *  (за замовчуванням — «ВИДАЛИТИ»; для акаунта — власний @username, «@» і регістр не важливі). */
export async function strictConfirm({ title, html, ok, word = t("danger.word"), hint = "" }) {
  const norm = (value) => String(value || "").trim().replace(/^@/, "").toLocaleUpperCase();
  const matches = () => norm($("dzWord")?.value) === norm(word);
  const choice = openModal({
    icon: "alert",
    tone: "danger",
    title,
    kind: "danger",
    html: `${html}<label class="dz-confirm"><span>${hint || t("danger.typeHint", { word: esc(word) })}</span><input type="text" id="dzWord" spellcheck="false" autocomplete="off" maxlength="32"></label>`,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: ok,
        kind: "danger",
        onClick: () => {
          if (matches()) return;
          $("dzWord")?.classList.add("invalid");
          $("dzWord")?.focus();
          return false;
        }
      }
    ]
  });
  const input = $("dzWord");
  const confirmButton = el.modalActions.querySelector(".btn-danger-solid");
  if (confirmButton) confirmButton.disabled = true;
  input?.addEventListener("input", () => {
    input.classList.remove("invalid");
    if (confirmButton) confirmButton.disabled = !matches();
  });
  input?.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && matches()) {
      event.preventDefault();
      confirmButton?.click();
    }
  });
  input?.focus();
  return (await choice) === "ok";
}
function dangerBlocked() {
  if (S.running) {
    setIsland("warn", t("delete.running"));
    return true;
  }
  if (S.busy || S.updating) {
    setIsland("warn", t("play.wait"));
    return true;
  }
  return false;
}
export async function onDangerReset() {
  if (dangerBlocked()) return;
  const ok = await strictConfirm({ title: t("danger.resetConfirmTitle"), html: t("danger.resetConfirmText"), ok: t("danger.resetGo").replace("…", "") });
  if (!ok || dangerBlocked()) return;
  S.busy = "danger";
  renderPlay();
  renderDanger();
  setIsland("busy", t("danger.resetting"));
  try {
    await invoke("reset_launcher_data");
    setIsland("ok", t("danger.resetDone"));
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    // Стан беремо з бекенда заново: налаштування скинуто, збірок на диску більше немає.
    try {
      const info = await invoke("get_init_info");
      S.settings = info.settings;
      loadAppearance();
      el.ram.value = String(info.settings.ram_mb);
    } catch {
      /* лишаємо попередні значення */
    }
    S.busy = null;
    S.disk = [];
    hideProgress();
    await loadProject({ quiet: true });
    renderPlay();
    if (S.tab === "settings") refreshSettings();
  }
}
export async function onDangerUninstall() {
  if (dangerBlocked()) return;
  const ok = await strictConfirm({ title: t("danger.uninstallConfirmTitle"), html: t("danger.uninstallConfirmText"), ok: t("danger.uninstallGo").replace("…", "") });
  if (!ok || dangerBlocked()) return;
  S.busy = "uninstall";
  renderPlay();
  renderDanger();
  el.bootText.textContent = t("danger.uninstalling");
  el.boot.classList.remove("gone");
  try {
    await invoke("uninstall_launcher");
    // Бекенд завершить процес за мить — інтерфейс більше нічого не робить.
    el.bootText.textContent = t("danger.bye");
  } catch (error) {
    el.boot.classList.add("gone");
    S.busy = null;
    renderPlay();
    renderDanger();
    showError(error);
  }
}
function renderDanger() {
  const locked = Boolean(S.busy) || Boolean(S.running) || S.updating;
  el.dzReset.disabled = locked;
  el.dzUninstall.disabled = locked;
}
