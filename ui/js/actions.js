import { setAccountPane } from "./account.js";
import { invoke, once } from "./api.js";
import { $, el } from "./dom.js";
import { renderHero } from "./hero.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { loadProject, mergeInstance, openFolder, renderList, selectInstance } from "./instances.js";
import { idleIsland, setIsland } from "./island.js";
import { renderPlay } from "./play.js";
import { finishProgress, hideProgress, startProgress } from "./progress.js";
import { switchTab, updateCalm } from "./render.js";
import { refreshSettings } from "./settings.js";
import { MB, S, activeProfile, current } from "./state.js";
import { toast } from "./toast.js";
import { confirmDialog, copyText, errHuman, openModal, showError } from "./ui.js";
import { esc, formatSize, isHorizon } from "./util.js";
import { vpnGate } from "./vpn.js";

/**
 * «Грати». `options.server` — «Зайти на сервер» з менеджера серверів (автопідключення після старту).
 * `options.extras` — відповідь у вікні «Сторонні файли»: `"allow"` («Я знаю, що роблю») або `"fix"`.
 */
export async function onPlay(options = {}) {
  const server = typeof options?.server === "string" && options.server.trim() ? options.server.trim() : null;
  const extras = options?.extras === "allow" || options?.extras === "fix" ? options.extras : null;
  if (S.viewError) {
    loadProject();
    return;
  }
  const inst = current();
  if (!inst || S.busy || S.running || S.updating) return;
  if (!inst.custom && S.net === false) {
    setIsland("warn", t("play.subOfflineProject"));
    return;
  }
  if (!activeProfile()) {
    switchTab("profiles");
    setAccountPane("skins");
    el.newNick.focus();
    return;
  }
  // Сервер збірки — у мережі Radmin VPN: без підключення гра не запускається, а відкривається
  // вікно Radmin VPN; щойно мережа з'явиться, запуск продовжиться сам.
  if (inst.vpn?.required && !options?.vpnChecked) {
    const ready = await once("vpn-gate", () => vpnGate(inst, () => onPlay({ server, extras, vpnChecked: true })));
    if (!ready || current()?.id !== inst.id || S.busy || S.running || S.updating) return;
  }
  S.busy = "play";
  S.phase = "checking";
  startProgress(!inst.custom ? "play" : isHorizon(inst.loader) ? "native" : "custom");
  renderPlay();
  /** Запуск зупинено до старту JVM: у збірці проєкту знайдено сторонні файли — спитаємо гравця. */
  let paused = null;
  try {
    const result = await invoke("play", { instanceId: inst.id, server, extras });
    if (result.extras) {
      paused = result.extras;
      hideProgress();
      return;
    }
    // launched === false: «Встановити» / «Оновити» лише підготували збірку (автозапуск вимкнено).
    const launched = result.launched !== false;
    const readyText = result.first_install ? t("status.installedReady") : t("status.updatedReady");
    finishProgress(true, launched ? t("progress.launched") : readyText);
    if (launched && !S.running) S.running = inst.id;
    updateCalm();
    if (result.offline) setIsland("warn", t("status.offlinePlay"));
    else if (!launched) setIsland("ok", readyText);
    else if (result.first_install) setIsland("ok", t("status.installed"));
    if (result.debug && !debugClean(result.debug)) showDebugToast(inst, result.debug);
    const fresh = current();
    if (fresh) {
      fresh.installed = true;
      // «Я знаю, що роблю» запам'ятовано — бейдж «Модифікована»; «Виправити» — збірка знову еталонна.
      if (extras === "allow") {
        fresh.allow_extra_mods = true;
        fresh.modified = true;
        if (launched && !result.first_install) setIsland("ok", t("extras.allowed", { name: fresh.name }));
      } else if (extras === "fix") fresh.modified = false;
      if (!result.offline) {
        fresh.update_available = false;
        if (fresh.remote_version) fresh.local_version = fresh.remote_version;
      }
    }
  } catch (error) {
    finishProgress(false, errHuman(error));
    setIsland("error", errHuman(error));
    const extra = [{ id: "retry", label: t("common.retry"), kind: "ghost", onClick: () => setTimeout(() => onPlay({ server }), 220) }];
    // Без мережі встановити збірку не вийшло — підказуємо імпорт з архіву.
    if (!inst.custom && !inst.installed && S.net !== false) extra.unshift({ id: "import", label: t("menu.import"), kind: "ghost", onClick: () => setTimeout(() => onImport(inst.id), 220) });
    showError(error, extra);
  } finally {
    S.busy = null;
    S.phase = null;
    renderList();
    renderHero();
    if (paused) askExtras(inst, paused, server);
  }
}
/** Перелік сторонніх модів і ресурс-паків (шляхи `mods/…`, `resourcepacks/…`). */
function extrasLists(mods, packs) {
  const strip = (path, dir) => (path.startsWith(dir + "/") ? path.slice(dir.length + 1) : path);
  const section = (title, list, dir) =>
    list.length
      ? `<section class="dbg-sec warn"><h5><span>${esc(title)}</span><span class="count">${list.length}</span></h5><ul class="dbg-list">${list.map((path) => `<li>${esc(strip(path, dir))}</li>`).join("")}</ul></section>`
      : "";
  return `<div class="extras-lists">${section(t("extras.mods"), mods, "mods")}${section(t("extras.packs"), packs, "resourcepacks")}</div>`;
}
/** Сторонні файли в збірці проєкту, а гравець їх ще не дозволяв: «Я знаю, що роблю» / «Виправити» / «Скасувати». */
async function askExtras(inst, scan, server) {
  const choice = await openModal({
    icon: "alert",
    tone: "warn",
    title: t("extras.title", { name: inst.name }),
    html: `<p>${esc(t("extras.lead"))}</p>${extrasLists(scan.extra_mods || [], scan.extra_resourcepacks || [])}<p class="hint">${esc(t("extras.hint"))}</p>`,
    wide: true,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost", left: true },
      { id: "fix", label: t("extras.fix"), kind: "ghost" },
      { id: "allow", label: t("extras.allow"), kind: "primary" }
    ]
  });
  if (choice === "allow" || choice === "fix") setTimeout(() => onPlay({ server, extras: choice }), 220);
  else idleIsland();
}
/** Бейдж «Модифікована» / «Відновити стандартну збірку» з меню збірки. */
export function onRestore(id) {
  return onRepair(id, { restore: true });
}
/**
 * «Ремонт». Для модифікованої збірки проєкту (дозвіл «Я знаю, що роблю» або сторонні файли) —
 * «Відновити стандартну збірку»: перелік того, що буде прибрано, і скидання дозволу.
 */
export async function onRepair(id, { restore = false } = {}) {
  const inst = S.view?.instances.find((i) => i.id === (id || S.activeId));
  if (!inst || S.busy || S.running) return;
  let info = null;
  if (!inst.custom && inst.installed) {
    try {
      info = await invoke("instance_extras", { instanceId: inst.id });
    } catch {
      info = null;
    }
  }
  const extraCount = info ? info.extra_mods.length + info.extra_resourcepacks.length : 0;
  const restoring = Boolean(info && (restore || info.allowed || extraCount));
  const ok = restoring
    ? await confirmDialog({
        icon: "refresh",
        tone: "warn",
        title: t("restore.title", { name: inst.name }),
        html:
          `<p>${esc(t("restore.lead"))}</p>` +
          (extraCount ? extrasLists(info.extra_mods, info.extra_resourcepacks) + `<p class="hint">${esc(t("restore.quarantine"))}</p>` : `<p>${esc(t("restore.none"))}</p>`) +
          `<p>${t("restore.safe")}</p>`,
        ok: t("restore.go")
      })
    : await confirmDialog({ icon: "wrench", title: t("repair.title", { name: inst.name }), html: t("repair.text"), ok: t("repair.go") });
  if (!ok) return;
  if (inst.id !== S.activeId) await selectInstance(inst.id);
  // Поки гравець читав вікно (чи вантажилися деталі), могла початися інша дія.
  if (S.busy || S.running) return;
  S.busy = "repair";
  S.phase = "checking";
  startProgress("repair");
  renderPlay();
  try {
    const report = await invoke("repair_instance", { instanceId: inst.id });
    finishProgress(true, t("progress.checked"));
    const nothing = report.downloaded === 0 && report.removed === 0;
    if (restoring) setIsland("ok", t("restore.done", { name: inst.name, d: report.downloaded, r: report.removed }));
    else setIsland("ok", nothing ? t("repair.ok") : t("repair.fixed", { d: report.downloaded, r: report.removed }));
    inst.installed = true;
    if (!inst.custom) {
      // Збірка проєкту знову еталонна: дозвіл скинуто, сторонніх файлів немає.
      inst.allow_extra_mods = false;
      inst.modified = false;
    }
    inst.update_available = false;
    if (inst.remote_version) inst.local_version = inst.remote_version;
  } catch (error) {
    finishProgress(false, errHuman(error));
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    S.busy = null;
    S.phase = null;
    renderList();
    renderHero();
  }
}
async function diskUsageOf(id) {
  try {
    return await invoke("instance_disk_usage", { instanceId: id });
  } catch {
    return null;
  }
}
/** Власна збірка зникла зі списку («Забути» / «Видалити й забути») — переходимо на іншу. */
function dropInstance(id) {
  if (!S.view) return;
  S.view.instances = S.view.instances.filter((i) => i.id !== id);
  if (id === S.activeId) {
    hideProgress();
    const next = S.view.instances[0]?.id;
    S.activeId = "";
    if (next) selectInstance(next);
  }
}
function afterDelete(id) {
  if (id === S.activeId) hideProgress();
  renderList();
  renderHero();
  if (S.tab === "settings") refreshSettings();
}
/** «Забути»: власна збірка, яку ще не завантажено, зникає зі списку (з підтвердженням). */
export async function onForget(id) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst?.custom || S.busy) return;
  if (S.running === id) {
    setIsland("warn", t("delete.running"));
    return;
  }
  const usage = await diskUsageOf(id);
  const parts = [`<p>${esc(t("delete.forgetLead"))}</p>`];
  // Порожні mods/ і config/ та опис збірки важать кілобайти — попереджаємо лише про справжні файли.
  // Після «Видалити» зі збереженням світів збірка вже не завантажена, але світи лишились — кажемо прямо.
  if (usage && (usage.saves_count > 0 || usage.screenshots_count > 0)) {
    parts.push(`<p>${t("delete.forgetAllText", { worlds: usage.saves_count, shots: usage.screenshots_count })}</p>`);
  } else if (usage && (inst.mods_count > 0 || usage.total_bytes > MB)) {
    parts.push(`<p>${esc(t("delete.forgetFiles", { size: formatSize(usage.total_bytes) }))}</p>`);
  }
  if (inst.published) parts.push(`<p>${esc(t("delete.forgetShared"))}</p>`);
  const ok = await confirmDialog({ icon: "trash", tone: "danger", title: t("delete.forgetTitle", { name: inst.name }), html: parts.join(""), ok: t("delete.forgetGo"), danger: true });
  if (!ok || S.busy) return;
  try {
    await invoke("forget_instance", { instanceId: id });
    setIsland("ok", t("delete.forgotten", { name: inst.name }));
    dropInstance(id);
    afterDelete(id);
  } catch (error) {
    showError(error);
  }
}
/**
 * Завантажена власна збірка: «Видалити» (файли з диска, збірка лишається в списку)
 * або «Видалити й забути» (ще й зі списку). Для світів — друге підтвердження.
 */
async function onDeleteCustom(inst, usage) {
  const id = inst.id;
  const name = inst.name || id;
  const hasPersonal = Boolean(usage && (usage.saves_count > 0 || usage.screenshots_count > 0));
  const cell = (label, value, cellId) => `<div><small>${esc(label)}</small><b${cellId ? ` id="${cellId}"` : ""}>${esc(value)}</b></div>`;
  const freeWith = (keep) => formatSize(Math.max(0, usage.total_bytes - (keep ? usage.personal_bytes : 0)));
  const stats = usage
    ? `<div class="usage">${cell(t("delete.free"), freeWith(hasPersonal), "freeValue")}${cell(t("delete.worlds"), String(usage.saves_count))}${cell(t("delete.shots"), String(usage.screenshots_count))}</div>`
    : "";
  const keepBox = hasPersonal
    ? `<label class="check"><input type="checkbox" id="keepPersonal" checked><span>${esc(t("delete.keep"))}<small>${esc(t("delete.keepHint", { size: formatSize(usage.personal_bytes) }))}</small></span></label>`
    : "";
  let keep = false;
  const choice = openModal({
    icon: "trash",
    tone: "danger",
    title: t("delete.title", { name }),
    html: `<p>${esc(t("delete.customLead"))}</p>${stats}${keepBox}`,
    buttons: [
      { id: "forget", label: t("delete.andForget"), kind: "danger", left: true },
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("delete.go"), kind: "danger", onClick: () => void (keep = Boolean($("keepPersonal")?.checked)) }
    ]
  });
  $("keepPersonal")?.addEventListener("change", (event) => {
    const free = $("freeValue");
    if (free) free.textContent = freeWith(event.target.checked);
  });
  const picked = await choice;
  if (picked !== "ok" && picked !== "forget") return;
  const forget = picked === "forget";
  // «Видалити й забути» прибирає всю папку — світи й скріншоти теж, тож питаємо ще раз.
  if (forget && hasPersonal) {
    const sure = await confirmDialog({
      icon: "alert",
      tone: "danger",
      title: t("delete.forgetAllTitle", { name }),
      html: t("delete.forgetAllText", { worlds: usage.saves_count, shots: usage.screenshots_count }),
      ok: t("delete.andForget"),
      danger: true
    });
    if (!sure) return;
  }
  if (S.busy) return;
  try {
    await invoke("delete_instance", { instanceId: id, keepPersonal: forget ? false : keep, forget });
    if (forget) {
      setIsland("ok", t("delete.doneForgot", { name }));
      dropInstance(id);
    } else {
      setIsland("ok", keep ? t("delete.doneKept", { name }) : t("delete.doneFiles", { name }));
      const local = S.view?.instances.find((i) => i.id === id);
      if (local) {
        local.installed = false;
        local.mods_count = 0;
      }
      try {
        mergeInstance(await invoke("instance_details", { instanceId: id }));
      } catch {
        /* список оновиться під час наступної синхронізації */
      }
    }
    afterDelete(id);
  } catch (error) {
    showError(error);
  }
}
export async function onDelete(id) {
  const inst = S.view?.instances.find((i) => i.id === id) || S.disk.find((d) => d.id === id);
  if (!inst || S.busy) return;
  if (S.running === id) {
    setIsland("warn", t("delete.running"));
    return;
  }
  const custom = S.view?.instances.find((i) => i.id === id && i.custom);
  if (custom && !custom.installed) return onForget(id);
  const name = inst.name || id;
  const usage = await diskUsageOf(id);
  if (custom) return onDeleteCustom(custom, usage);
  const hasPersonal = Boolean(usage && (usage.saves_count > 0 || usage.screenshots_count > 0));
  const cell = (label, value, cellId) => '<div><small>' + esc(label) + "</small><b" + (cellId ? ' id="' + cellId + '"' : "") + ">" + esc(value) + "</b></div>";
  const freeWith = (keep) => formatSize(Math.max(0, usage.total_bytes - (keep ? usage.personal_bytes : 0)));
  const stats = usage
    ? '<div class="usage">' + cell(t("delete.free"), freeWith(hasPersonal), "freeValue") + cell(t("delete.worlds"), String(usage.saves_count)) + cell(t("delete.shots"), String(usage.screenshots_count)) + "</div>"
    : "";
  const keepBox = hasPersonal
    ? '<label class="check"><input type="checkbox" id="keepPersonal" checked><span>' + esc(t("delete.keep")) + "<small>" + esc(t("delete.keepHint", { size: formatSize(usage.personal_bytes) })) + "</small></span></label>"
    : usage
      ? "<p>" + esc(t("delete.noPersonal")) + "</p>"
      : "";
  let keep = false;
  const choice = openModal({
    icon: "trash",
    tone: "danger",
    title: t("delete.title", { name }),
    html: "<p>" + esc(t(inst.custom ? "delete.leadCustom" : "delete.lead")) + "</p>" + stats + keepBox,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("delete.go"),
        kind: "danger",
        onClick: () => {
          keep = Boolean($("keepPersonal")?.checked);
        }
      }
    ]
  });
  $("keepPersonal")?.addEventListener("change", (event) => {
    const free = $("freeValue");
    if (free) free.textContent = freeWith(event.target.checked);
  });
  if ((await choice) !== "ok" || S.busy || S.running === id) return;
  try {
    await invoke("delete_instance", { instanceId: id, keepPersonal: keep });
    setIsland("ok", keep ? t("delete.doneKept", { name }) : t("delete.done", { name }));
    const local = S.view?.instances.find((i) => i.id === id);
    if (local?.custom && !keep) {
      // Власна збірка зникає повністю — переходимо на іншу.
      S.view.instances = S.view.instances.filter((i) => i.id !== id);
      if (id === S.activeId) {
        hideProgress();
        const next = S.view.instances[0]?.id;
        S.activeId = "";
        if (next) selectInstance(next);
      }
    } else if (local) {
      local.installed = false;
      local.update_available = false;
      local.local_version = "";
    }
    if (id === S.activeId) hideProgress();
    renderList();
    renderHero();
    if (S.tab === "settings") refreshSettings();
  } catch (error) {
    showError(error);
  }
}
/* дебагер збірки проєкту */

function debugClean(report) {
  return !report.missing.length && !report.corrupt.length && !report.extra.length;
}
export function statCell(label, value, tone = "") {
  return `<div${tone ? ` class="${tone}"` : ""}><small>${esc(label)}</small><b>${esc(String(value))}</b></div>`;
}
/** Після pre-launch перевірки, якщо дебагер щось виправив, — коротке сповіщення з кнопкою «Звіт». */
function showDebugToast(inst, report) {
  toast({
    id: "debug",
    icon: "bug",
    tone: report.failed.length ? "warn" : "",
    title: t("step.debug"),
    text: report.summary,
    actions: [{ label: t("debug.report"), kind: "ghost", onClick: () => showDebugReport(inst, report) }],
    timeout: 15000
  });
}
function showDebugReport(inst, report) {
  const fixed = report.downloaded.length + report.replaced.length + report.removed.length;
  const stats = `<div class="usage">${statCell(t("debug.checked"), report.checked)}${statCell(t("debug.ok"), report.ok)}${statCell(t("debug.fixed"), fixed, fixed ? "good" : "")}${statCell(
    t("debug.failed"),
    report.failed.length,
    report.failed.length ? "bad" : ""
  )}</div>`;
  const section = (title, list, tone) =>
    list.length
      ? `<section class="dbg-sec ${tone}"><h5><span>${esc(title)}</span><span class="count">${list.length}</span></h5><ul class="dbg-list">${list.map((name) => `<li>${esc(name)}</li>`).join("")}</ul></section>`
      : "";
  // Дозволена модифікація: власні файли гравця залишено, вимкнені ним моди збірки не докачано.
  const custom = section(t("debug.kept"), report.kept || [], "warn") + section(t("debug.disabled"), report.disabled || [], "");
  const body = debugClean(report) && !(report.kept || []).length
    ? `<p class="dbg-clean">${ICONS.check}<span>${esc(t("debug.clean"))}</span></p>` + custom
    : section(t("debug.removed", { dir: report.quarantine }), report.removed, "warn") +
      section(t("debug.downloaded"), report.downloaded, "ok") +
      section(t("debug.replaced"), report.replaced, "ok") +
      section(t("debug.failedList"), report.failed, "bad") +
      custom +
      (report.offline ? `<p class="hint warn">${esc(t("debug.offline"))}</p>` : "");
  openModal({
    icon: "bug",
    tone: report.failed.length ? "warn" : "",
    title: t("debug.title", { name: inst?.name || "" }),
    html: `<p>${esc(report.summary)}</p>${stats}<div class="dbg">${body}</div>`,
    wide: true,
    buttons: [
      { id: "folder", label: t("crash.folder"), kind: "ghost", left: true, onClick: () => (openFolder(inst?.id), false) },
      { id: "close", label: t("common.close"), kind: "primary" }
    ]
  });
}
/** «Перевірити збірку (Дебагер)» з меню дій збірки. */
export async function onDebug(id) {
  const inst = S.view?.instances.find((i) => i.id === (id || S.activeId));
  if (!inst || inst.custom || !inst.installed || S.busy || S.updating || S.running === inst.id) return;
  if (inst.id !== S.activeId) await selectInstance(inst.id);
  if (S.busy || S.running === inst.id) return;
  S.busy = "debug";
  S.phase = "checking";
  startProgress("debug");
  renderPlay();
  try {
    const report = await invoke("debug_instance", { instanceId: inst.id });
    finishProgress(true, report.summary);
    setIsland(report.failed.length ? "warn" : "ok", report.summary);
    showDebugReport(inst, report);
  } catch (error) {
    finishProgress(false, errHuman(error));
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    S.busy = null;
    S.phase = null;
    renderList();
    renderHero();
  }
}
/* імпорт збірки з .zip */

function fileName(path) {
  return String(path || "").split(/[\\/]/).pop();
}
/** targetId — збірка, в яку імпортувати; порожньо — нова власна збірка з архіву. */
export async function onImport(targetId) {
  if (S.busy || S.updating) return;
  const inst = targetId ? S.view?.instances.find((i) => i.id === targetId) : null;
  if (targetId && !inst) return;
  if (targetId && S.running === targetId) {
    setIsland("warn", t("mods.running"));
    return;
  }
  if (S.picking) return;
  S.picking = true;
  let path = null;
  try {
    path = await invoke("pick_zip");
  } catch (error) {
    showError(error);
    return;
  } finally {
    S.picking = false;
  }
  if (!path || S.busy) return;
  const ok = await confirmDialog({
    icon: "archive",
    title: inst ? t("import.confirmTitle", { name: inst.name }) : t("import.newTitle"),
    html: t("import.confirmText", { file: esc(fileName(path)) }),
    ok: t("import.go")
  });
  if (!ok || S.busy) return;
  S.busy = "import";
  renderPlay();
  setIsland("busy", t("import.running"));
  try {
    const report = await invoke("import_local_pack", { zipPath: path, instanceId: targetId || null, basePath: null });
    setIsland("ok", t("import.doneTitle", { name: report.name }));
    if (report.created) {
      await loadProject({ quiet: true });
      selectInstance(report.instance_id, { save: false });
    } else {
      try {
        mergeInstance(await invoke("instance_details", { instanceId: report.instance_id }));
      } catch {
        if (inst) {
          inst.installed = true;
          inst.local_version = report.pack_version;
        }
      }
    }
    showImportReport(report);
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    S.busy = null;
    renderList();
    renderHero();
    if (S.tab === "settings") refreshSettings();
  }
}
function showImportReport(report) {
  const stats = `<div class="usage">${statCell(t("import.files"), report.files)}${statCell(t("import.verified"), report.verified, report.verified ? "good" : "")}${statCell(t("import.skipped"), report.skipped)}</div>`;
  const mismatched = report.mismatched.length
    ? `<p>${esc(t("import.mismatched"))}</p><ul class="dbg-list">${report.mismatched
        .slice(0, 40)
        .map((path) => `<li>${esc(path)}</li>`)
        .join("")}</ul>`
    : "";
  openModal({
    icon: "archive",
    title: t("import.doneTitle", { name: report.name }),
    html: `<p>${esc(t("import.ready"))}</p>${stats}${mismatched}`,
    buttons: [{ id: "close", label: t("common.close"), kind: "primary" }]
  });
}
/* експорт власної збірки в .zip */

export async function onExport(id) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst?.custom || S.busy || S.updating || S.picking) return;
  if (S.running === id) {
    setIsland("warn", t("mods.running"));
    return;
  }
  const usage = await diskUsageOf(id);
  const worldsBox = usage?.saves_count
    ? `<label class="check"><input type="checkbox" id="exportWorlds"><span>${esc(t("export.worlds"))}<small>${esc(t("export.worldsHint", { n: usage.saves_count, size: formatSize(usage.saves_bytes) }))}</small></span></label>`
    : "";
  let worlds = false;
  const choice = await openModal({
    icon: "archive",
    title: t("export.title", { name: inst.name }),
    html: `<p>${esc(t("export.lead"))}</p>${worldsBox}`,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      { id: "ok", label: t("export.go"), kind: "primary", onClick: () => void (worlds = Boolean($("exportWorlds")?.checked)) }
    ]
  });
  if (choice !== "ok" || S.busy || S.picking) return;
  S.picking = true;
  S.busy = "export";
  renderPlay();
  setIsland("busy", t("export.running"));
  try {
    const report = await invoke("export_custom_instance", { instanceId: id, includeWorlds: worlds });
    if (!report) {
      idleIsland();
      return;
    }
    setIsland("ok", t("export.done", { name: inst.name }));
    openModal({
      icon: "archive",
      title: t("export.done", { name: inst.name }),
      html: `<p>${esc(t("export.doneText", { files: report.files, size: formatSize(report.size_bytes) }))}</p><p>${esc(t("export.path"))}</p><p class="path mono selectable">${esc(report.path)}</p>`,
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
    S.busy = null;
    renderPlay();
  }
}
