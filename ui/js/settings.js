import { invoke } from "./api.js";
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
import { ENABLE_CURSEFORGE, S, current } from "./state.js";
import { applyTheme, markTheme, renderThemeGrid } from "./theme.js";
import { confirmDialog, errHuman, openModal, showError } from "./ui.js";
import { errText, esc, formatRam, formatSize } from "./util.js";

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
export function renderPreset() {
  for (const button of el.presetSeg.querySelectorAll("[data-preset]")) {
    const on = button.dataset.preset === S.settings.graphics_preset;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", on);
  }
  const inst = current();
  el.applyPreset.disabled = !inst?.installed || Boolean(S.busy) || S.running === inst?.id;
  el.applyPreset.textContent = inst?.installed ? t("settings.applyPreset", { name: inst.name }) : t("settings.applyPresetNone");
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
  paintSounds();
  if (!el.themeGrid.firstChild || el.themeGrid.dataset.lang !== lang) {
    renderThemeGrid(el.themeGrid, S.settings.theme);
    el.themeGrid.dataset.lang = lang;
  } else markTheme(el.themeGrid, S.settings.theme);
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
  const group = (label, list) => {
    const hosts = [...new Set(list.map(hostOf))];
    return `<div class="mirror-group"><small>${esc(label)}</small><div class="mirror-chips">${hosts
      .map((host) => `<span class="mirror${down.has(host) ? " down" : ""}" title="${esc(down.has(host) ? t("mirrors.down") : host)}"><i></i>${esc(host)}</span>`)
      .join("")}</div></div>`;
  };
  el.mirrorList.innerHTML = group(t("mirrors.content"), info.content) + group(t("mirrors.update"), info.update);
  el.mirrorCustom.textContent = t("mirrors.custom", { file: info.custom_file, format: '{"content": [...], "update": [...]}' });
}
export async function saveSettingsPatch(patch) {
  const view = await invoke("save_settings", { patch });
  if (view) S.settings = { ...S.settings, ...view };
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
export async function onThemePick(event) {
  const button = event.target.closest("[data-theme]");
  if (!button || !S.settings || button.dataset.theme === S.settings.theme) return;
  const previous = S.settings.theme;
  const next = button.dataset.theme;
  S.settings.theme = next;
  applyTheme(next);
  markTheme(el.themeGrid, next);
  try {
    await saveSettingsPatch({ theme: next });
  } catch (error) {
    S.settings.theme = previous;
    applyTheme(previous);
    markTheme(el.themeGrid, previous);
    setIsland("error", errText(error));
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

/** Підтвердження незворотної дії: кнопка активується лише після введення слова-підтвердження. */
async function strictConfirm({ title, html, ok }) {
  const word = t("danger.word");
  const matches = () => ($("dzWord")?.value || "").trim().toLocaleUpperCase() === word.toLocaleUpperCase();
  const choice = openModal({
    icon: "alert",
    tone: "danger",
    title,
    kind: "danger",
    html: `${html}<label class="dz-confirm"><span>${t("danger.typeHint", { word: esc(word) })}</span><input type="text" id="dzWord" spellcheck="false" autocomplete="off" maxlength="32"></label>`,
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
