import { invoke } from "./api.js";
import { lang, t } from "./i18n.js";
import { S } from "./state.js";
import { copyText, openModal, showPlainError } from "./ui.js";
import { errText, esc, formatRam } from "./util.js";

/* ═══════════════════════════ ДІАГНОСТИКА ПОМИЛОК І КРАШІВ ═══════════════════════════
 * Бекенд (src-tauri/src/diagnostics.rs) повертає структурований звіт:
 * {category, title, summary, probable_cause, fix_steps[], culprit_mod_or_file, raw_excerpt,
 *  severity, can_repair, action, suggested_ram_mb}; тексти — {uk, en}.
 */

/** Дії головних кнопок (реєструє main.js, щоб не тягнути сюди actions.js / settings.js). */
let actions = {};
export function setDiagnosticActions(next) {
  actions = next || {};
}

/** Текст поточною мовою інтерфейсу. */
function pick(text) {
  if (!text) return "";
  return (lang === "en" ? text.en : text.uk) || text.uk || text.en || "";
}

function diagHtml(d) {
  const steps = (d.fix_steps || []).map((step) => `<li>${esc(pick(step))}</li>`).join("");
  const cause = pick(d.probable_cause);
  const culprit = d.culprit_mod_or_file
    ? `<div class="diag-row diag-culprit"><small>${esc(t("diag.culprit"))}</small><code class="selectable">${esc(d.culprit_mod_or_file)}</code></div>`
    : "";
  const ram = d.suggested_ram_mb ? `<p class="diag-ram">${esc(t("diag.ramHint", { ram: formatRam(d.suggested_ram_mb) }))}</p>` : "";
  const log = d.raw_excerpt
    ? `<details class="err-details diag-log"><summary>${esc(t("diag.log"))}</summary><pre class="selectable">${esc(d.raw_excerpt)}</pre></details>`
    : "";
  return `<div class="diag" data-severity="${esc(d.severity || "error")}">
    <p class="diag-summary">${esc(pick(d.summary))}</p>
    ${cause ? `<div class="diag-row"><small>${esc(t("diag.cause"))}</small><p>${esc(cause)}</p></div>` : ""}
    ${culprit}
    ${steps ? `<div class="diag-row"><small>${esc(t("diag.steps"))}</small><ol class="diag-steps">${steps}</ol></div>` : ""}
    ${ram}
    ${log}
  </div>`;
}

/** Повний текстовий звіт для буфера обміну (помилки лаунчера; для крашу — `crash_report` бекенда). */
export function diagnosisReport(d, raw = "") {
  const lines = [`=== ${pick(d.title)} [${d.category}] ===`, `${t("diag.what")}: ${pick(d.summary)}`];
  const cause = pick(d.probable_cause);
  if (cause) lines.push(`${t("diag.cause")}: ${cause}`);
  if (d.culprit_mod_or_file) lines.push(`${t("diag.culprit")}: ${d.culprit_mod_or_file}`);
  if (d.fix_steps?.length) {
    lines.push(`${t("diag.steps")}:`);
    d.fix_steps.forEach((step, index) => lines.push(`  ${index + 1}. ${pick(step)}`));
  }
  lines.push(`Launcher: v${S.launcherVersion || "?"}`);
  if (d.raw_excerpt) lines.push("--- log ---", d.raw_excerpt);
  if (raw && raw !== d.raw_excerpt) lines.push("--- error ---", raw);
  return lines.join("\n");
}

function installed(id) {
  return Boolean(S.view?.instances?.find((inst) => inst.id === id)?.installed);
}

/** Кнопка головної дії за діагнозом: «Полагодити», «ОЗП», «Папка даних». */
function primaryAction(d, instanceId) {
  if (d.action === "ram" && actions.ram) {
    const label = d.suggested_ram_mb ? t("diag.setRam", { ram: formatRam(d.suggested_ram_mb) }) : t("diag.openRam");
    return { id: "ram", label, kind: "primary", onClick: () => void setTimeout(() => actions.ram(d.suggested_ram_mb), 200) };
  }
  if (d.can_repair && actions.repair && instanceId && installed(instanceId)) {
    return { id: "repair", label: t("diag.repair"), kind: "primary", onClick: () => void setTimeout(() => actions.repair(instanceId), 220) };
  }
  if (d.action === "data_folder" && actions.settings) {
    return { id: "folder", label: t("diag.dataFolder"), kind: "primary", onClick: () => void setTimeout(() => actions.settings(), 200) };
  }
  return null;
}

/**
 * Вікно діагностики: що сталося, ймовірна причина, проблемний мод/файл, кроки,
 * згорнутий технічний лог, «Скопіювати звіт» і «Полагодити / Repair» (коли `can_repair`).
 */
export function showDiagnosis(d, { raw = "", instanceId = null, report = null, extra = [] } = {}) {
  const primary = primaryAction(d, instanceId);
  const buttons = [
    {
      id: "copy",
      label: t("diag.copy"),
      kind: "ghost",
      left: true,
      onClick: async (button) => {
        try {
          const text = report ? await report() : diagnosisReport(d, raw);
          if (await copyText(text)) button.textContent = t("crash.copied");
        } catch (error) {
          button.textContent = errText(error);
        }
        return false;
      }
    },
    ...extra,
    { id: "close", label: t("common.close"), kind: primary ? "ghost" : "primary" }
  ];
  if (primary) buttons.push(primary);
  return openModal({
    icon: "alert",
    tone: d.severity === "warning" ? "warn" : "danger",
    title: pick(d.title) || t("error.title"),
    html: diagHtml(d),
    buttons,
    wide: true,
    kind: "diag"
  });
}

/** Помилка лаунчера → діагноз бекенда; невпізнане (`generic`) — звичайне вікно помилки. */
export async function showDiagnosedError(error, extra) {
  const raw = errText(error);
  let d = null;
  try {
    d = await invoke("diagnose_error", { message: raw });
  } catch {
    d = null;
  }
  if (!d || d.category === "generic") return showPlainError(error, extra);
  return showDiagnosis(d, { raw, instanceId: S.activeId, extra });
}

/** Гра завершилась із помилкою: діагноз із події `game-state` (або з диска). */
export async function showCrashDiagnosis(payload) {
  const id = payload.instance || S.activeId;
  let d = payload.diagnosis || null;
  if (!d) {
    try {
      d = await invoke("diagnose_crash", { instanceId: id });
    } catch {
      d = null;
    }
  }
  const folder = actions.folder ? [{ id: "folder", label: t("crash.folder"), kind: "ghost", onClick: () => (actions.folder(id), false) }] : [];
  if (!d) {
    return openModal({
      icon: "alert",
      tone: "danger",
      title: t("crash.title"),
      html: `<p>${esc(t("crash.lead"))}</p><p>${t("crash.generic")}</p>`,
      buttons: [...folder, { id: "close", label: t("common.close"), kind: "primary" }]
    });
  }
  return showDiagnosis(d, { instanceId: id, report: () => invoke("crash_report", { instanceId: id }), extra: folder });
}
