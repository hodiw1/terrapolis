import { el } from "./dom.js";
import { DICT, lang, t } from "./i18n.js";
import { ERROR_MS, isIslandOpen, setIsland, setIslandLive } from "./island.js";
import { dismiss, flip, liftIn, reveal, siblings } from "./motion.js";
import { schedulePlay } from "./play.js";
import { MB, S } from "./state.js";

/* ═══════════════════════════ ЗБІРКИ ═══════════════════════════ */

/* ═══════════════════════════ ПАНЕЛЬ ПРОГРЕСУ ═══════════════════════════ */

const STEPS = ["manifest", "files", "debug", "minecraft", "java", "loader", "libraries", "assets", "launch"];
const STEP_OF_STAGE = {
  verify: "files",
  download: "files",
  debug: "debug",
  "debug-download": "debug",
  client: "minecraft",
  java: "java",
  horizon: "loader",
  prepare: "loader",
  libraries: "libraries",
  assets: "assets"
};
const BYTE_STAGES = new Set(["client", "java", "horizon", "download", "debug-download", "launcher-update"]);
/** Етапи, які лише звіряють файли. */
const CHECK_STAGES = new Set(["verify", "debug"]);
/** Дії, що показують свої етапи (S.run); решта — лише смужку. */
const RUN_ACTIONS = new Set(["play", "repair", "debug"]);
const LOG_LIMIT = 120;
let progressHideTimer = 0;
function stageText(stage) {
  return DICT[lang]["stage." + stage] ? t("stage." + stage) : t("play.checking");
}
function decimal(value, digits = 1) {
  const text = value.toFixed(digits);
  return lang === "uk" ? text.replace(".", ",") : text;
}
function formatDuration(ms) {
  const sec = ms / 1000;
  if (sec < 60) return decimal(sec, sec < 10 ? 1 : 0) + " " + t("unit.sec");
  return Math.floor(sec / 60) + " " + t("unit.min") + " " + Math.round(sec % 60) + " " + t("unit.sec");
}
export function megabytes(bytes) {
  return decimal(bytes / MB, bytes >= 100 * MB ? 0 : 1);
}
/* ═══ плавна поява/зникнення панелі прогресу ═══ */

function setProgressStatus(text) {
  if (el.progressStatus.textContent === text) return;
  el.progressStatus.textContent = text;
  liftIn(el.progressStatus);
}
function showProgress() {
  const panel = el.progress;
  // Панель саме згортається від попередньої дії — повертаємо її на місце.
  if (!panel.hidden) return reveal(panel);
  flip(siblings(panel), () => reveal(panel));
}
function resetProgressPanel() {
  el.progress.classList.remove("simple", "failed", "finished");
  el.progressFill.style.transform = "scaleX(0)";
}
function stepsFor(mode) {
  if (mode === "repair") return STEPS.filter((step) => step !== "debug" && step !== "launch");
  if (mode === "debug") return ["debug"];
  // Власні збірки дебагер не чіпає.
  if (mode === "custom") return STEPS.filter((step) => step !== "debug");
  // Horizon (Rust): без Java, бібліотек і клієнтського .jar.
  if (mode === "native") return ["loader", "launch"];
  return STEPS;
}
/** Почати показ етапів: mode = "play" | "custom" | "native" | "repair" | "debug". */
export function startProgress(mode) {
  clearTimeout(progressHideTimer);
  S.run = {
    steps: stepsFor(mode),
    step: "",
    stepStart: performance.now(),
    start: performance.now(),
    done: new Set(),
    failed: "",
    finished: false,
    stage: "",
    status: "",
    percent: 0,
    measured: false,
    speed: 0,
    sample: null
  };
  S.percent = 0;
  el.progressLog.replaceChildren();
  el.progress.classList.remove("simple", "failed", "finished");
  showProgress();
  el.progressFile.textContent = " ";
  el.progressAmount.textContent = "";
  el.progressStatus.textContent = t("progress.starting");
  setBar(null);
  renderSteps();
}
/** Відсоток на смужці або null, коли лічильника немає. */
let shownPercent = null;
function stepState(run, name) {
  if (run.failed === name) return "failed";
  if (run.done.has(name)) return "done";
  return name === run.step ? "active" : "";
}
/** Коротко, що саме триває, — напис капсули. */
function liveLabel(stage) {
  if (stage === "prepare") return t("stage.prepare");
  if (shownPercent === null) return S.run?.step === "launch" ? t("step.launch") : t("progress.starting");
  return t(CHECK_STAGES.has(stage) ? "island.checking" : "island.downloading");
}
/** Той самий прогрес в острові — його видно з будь-якої вкладки. `stage` — для дій без етапів. */
function paintLive(stage = "") {
  const run = S.run;
  setIslandLive({
    percent: shownPercent,
    label: liveLabel(run ? run.stage : stage),
    title: el.progressStage.textContent,
    file: (shownPercent !== null && el.progressFile.textContent.trim()) || run?.status || "",
    amount: el.progressAmount.textContent,
    steps: run ? run.steps.map((name) => ({ state: stepState(run, name), title: t("step." + name) })) : [],
    index: run ? Math.max(1, run.steps.indexOf(run.step) + 1) : 0,
    failed: Boolean(run?.failed)
  });
}
function setBar(percent) {
  shownPercent = percent;
  const indeterminate = percent === null;
  const wasIndeterminate = el.progressTrack.classList.contains("indeterminate");
  el.progressTrack.classList.toggle("indeterminate", indeterminate);
  if (indeterminate) {
    el.progressFill.style.transform = "";
    el.progressPercent.textContent = "";
    return;
  }
  // З «бігунка» — одразу на потрібний відсоток, без перетікання з анімації.
  if (wasIndeterminate) el.progressFill.style.transition = "none";
  el.progressFill.style.transform = "scaleX(" + percent / 100 + ")";
  if (wasIndeterminate) {
    void el.progressFill.offsetWidth;
    el.progressFill.style.transition = "";
  }
  el.progressPercent.textContent = Math.floor(percent) + "%";
}
export function renderSteps() {
  const run = S.run;
  if (!run) return;
  const index = run.steps.indexOf(run.step);
  el.progressSteps.style.setProperty("--steps", run.steps.length);
  // Ті самі вузли — змінюються лише класи та підказки.
  if (el.progressSteps.children.length !== run.steps.length) {
    el.progressSteps.replaceChildren(...run.steps.map(() => document.createElement("li")));
  }
  run.steps.forEach((name, i) => {
    const state = stepState(run, name);
    const node = el.progressSteps.children[i];
    if (node.className !== state) node.className = state;
    node.title = t("step." + name);
  });
  if (run.failed) el.progressStage.textContent = t("progress.failedAt", { step: t("step." + run.failed) });
  else if (index < 0) el.progressStage.textContent = t("progress.starting");
  else el.progressStage.textContent = t("progress.step", { n: index + 1, total: run.steps.length }) + " · " + t("step." + run.step);
  // Завершену роботу острів уже підсумував: зміна мови не повертає її етапів.
  if (!run.finished) paintLive();
}
function addLog(text, kind = "") {
  const run = S.run;
  if (!run) return;
  const item = document.createElement("li");
  if (kind) item.className = kind;
  const time = document.createElement("span");
  time.className = "tm";
  time.textContent = "+" + formatDuration(performance.now() - run.start);
  item.append(time, document.createTextNode(text));
  el.progressLog.append(item);
  while (el.progressLog.childElementCount > LOG_LIMIT) el.progressLog.firstElementChild.remove();
  el.progressLog.scrollTop = el.progressLog.scrollHeight;
}
function completeStep(name) {
  const run = S.run;
  if (!name || run.done.has(name)) return;
  run.done.add(name);
  addLog("✓ " + t("step." + name) + " · " + formatDuration(performance.now() - run.stepStart), "ok");
}
export function setStep(name) {
  const run = S.run;
  if (!run || run.finished || name === run.step) return;
  const next = run.steps.indexOf(name);
  if (next < 0 || next < run.steps.indexOf(run.step)) return;
  completeStep(run.step);
  // Етапи, які бекенд пропустив (наприклад, без завантажувача), теж готові.
  for (const earlier of run.steps.slice(0, next)) run.done.add(earlier);
  run.step = name;
  run.counts = null;
  run.stepStart = performance.now();
  run.measured = false;
  run.stage = "";
  run.status = "";
  run.sample = null;
  run.speed = 0;
  el.progressFile.textContent = " ";
  el.progressAmount.textContent = "";
  setBar(null);
  renderSteps();
  schedulePlay();
}
function amountText(payload) {
  const run = S.run;
  if (!BYTE_STAGES.has(payload.stage)) {
    return payload.total ? payload.current + " / " + payload.total + " " + t("unit.files") : "";
  }
  let text = megabytes(payload.current) + " / " + megabytes(payload.total) + " " + t("unit.mb");
  if (!run) return text;
  const now = performance.now();
  if (!run.sample || payload.current < run.sample.bytes) run.sample = { at: now, bytes: payload.current };
  const elapsed = now - run.sample.at;
  if (elapsed >= 600) {
    const instant = ((payload.current - run.sample.bytes) / elapsed) * 1000;
    run.speed = run.speed ? run.speed * 0.7 + instant * 0.3 : instant;
    run.sample = { at: now, bytes: payload.current };
  }
  if (run.speed > 1024 && payload.current < payload.total) {
    text += " · " + decimal(run.speed / MB) + " " + t("unit.mbps");
    text += " · " + t("progress.left", { time: formatDuration(((payload.total - payload.current) / run.speed) * 1000) });
  }
  return text;
}
/** Панель попередньої (завершеної чи невдалої) роботи не заважає показати поступ нової дії без етапів. */
function dropFinishedRun() {
  if (!S.run?.finished || !S.busy || RUN_ACTIONS.has(S.busy)) return;
  clearTimeout(progressHideTimer);
  S.run = null;
  resetProgressPanel();
}
export function setProgress(payload) {
  const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
  S.percent = percent;
  dropFinishedRun();
  const run = S.run;
  if (!run) {
    // Оновлення лаунчера чи інша дія без етапів — лише смужка.
    el.progress.classList.add("simple");
    showProgress();
    el.progressStage.textContent = stageText(payload.stage);
    setBar(percent);
    el.progressFile.textContent = payload.file || " ";
    el.progressAmount.textContent = amountText(payload);
    paintLive(payload.stage);
    return;
  }
  if (run.finished) return;
  const owner = STEP_OF_STAGE[payload.stage];
  if (owner) setStep(owner);
  if (run.stage !== payload.stage) {
    run.stage = payload.stage;
    run.sample = null;
    run.speed = 0;
  }
  run.measured = true;
  run.percent = percent;
  run.counts = { current: payload.current, total: payload.total };
  setBar(percent);
  el.progressFile.textContent = payload.file || " ";
  el.progressAmount.textContent = amountText(payload);
  paintLive();
  schedulePlay();
}
export function onLauncherStatus(text) {
  const run = S.run;
  if (!run || run.finished) return;
  setProgressStatus(text);
  addLog(text);
  run.status = text;
  // Після 100% триває робота без лічильника (розпакування, інсталятор) — «бігунок».
  if (run.measured && run.percent >= 100) {
    run.measured = false;
    setBar(null);
    el.progressAmount.textContent = "";
  }
  paintLive();
}
/** Панель завершеної роботи зникає сама; помилку не ховаємо, доки читають її журнал чи картку острова. */
function hideLater(run, ms) {
  clearTimeout(progressHideTimer);
  progressHideTimer = setTimeout(() => {
    if (S.run !== run) return;
    if (run.failed && (el.progress.querySelector("details[open]") || isIslandOpen())) hideLater(run, ERROR_MS / 3);
    else hideProgress();
  }, ms);
}
export function finishProgress(ok, text) {
  const run = S.run;
  if (!run) return hideProgress();
  run.finished = true;
  if (ok) {
    completeStep(run.step);
    for (const name of run.steps) run.done.add(name);
    run.step = run.steps[run.steps.length - 1];
    el.progress.classList.add("finished");
    setBar(100);
    el.progressFile.textContent = " ";
    el.progressAmount.textContent = formatDuration(performance.now() - run.start);
    setProgressStatus(text);
    addLog("✓ " + text, "ok");
    renderSteps();
    setIslandLive(null);
    setIsland("ok", text, { quiet: true });
    hideLater(run, 2600);
    return;
  }
  run.failed = run.step || run.steps[0];
  el.progress.classList.add("failed");
  if (!run.measured) setBar(0);
  setProgressStatus(text);
  addLog("✕ " + text, "err");
  renderSteps();
  // Етап із помилкою лишається в картці острова, доки видно саму помилку.
  paintLive();
  setIsland("error", text, { quiet: true });
  hideLater(run, ERROR_MS);
}
export function hideProgress() {
  clearTimeout(progressHideTimer);
  S.run = null;
  S.percent = 0;
  const panel = el.progress;
  setIslandLive(null);
  if (panel.hidden) return resetProgressPanel();
  // Спершу панель плавно опускається й зникає, потім решта Hero м'яко сідає на місце.
  dismiss(
    panel,
    () =>
      flip(siblings(panel), () => {
        panel.hidden = true;
        resetProgressPanel();
      }),
    260
  );
}
