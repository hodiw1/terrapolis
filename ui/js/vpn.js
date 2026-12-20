import { invoke, listen } from "./api.js";
import { $ } from "./dom.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { S, activeProfile, dormant } from "./state.js";
import { closeModal, copyText, errHuman, openModal } from "./ui.js";
import { esc, formatSize } from "./util.js";

/* ═══════════════════════════ RADMIN VPN ═══════════════════════════
 * Вікно підключення до мережі Radmin VPN сервера збірки (`inst.vpn` з instances.json):
 * живий статус (програма / служба / хост сервера) кожні 2,5 с, встановлення Radmin VPN,
 * дані мережі з копіюванням і «Швидкий вхід». Для `vpn.required` — ще й перевірка перед «Грати». */

const POLL_MS = 2500;
const AUTOPLAY_S = 3;

/** Запит статусу для мережі збірки; `null` — бекенд не відповів. */
function fetchStatus(vpn) {
  return invoke("radmin_status", { hostIp: vpn?.host_ip || null, port: vpn?.port || null }).catch(() => null);
}

/** Гравець у мережі сервера: хост відповідає, а якщо IP хоста не вказано — хоча б Radmin VPN працює й підключений. */
function isConnected(vpn, st) {
  if (!st?.installed) return false;
  return vpn?.host_ip ? Boolean(st.host?.reachable) : Boolean(st.service_running && st.adapter_up);
}

/**
 * Перевірка перед «Грати»: `true` — можна запускати (VPN не потрібен, мережа є або ОС без Radmin).
 * Інакше відкриває вікно Radmin VPN у режимі очікування; `onPlay` — продовжити запуск.
 */
export async function vpnGate(inst, onPlay) {
  const vpn = inst?.vpn;
  if (!vpn?.required) return true;
  const st = await fetchStatus(vpn);
  if (st && !st.supported) return true;
  if (isConnected(vpn, st)) return true;
  openVpnWindow(inst, { gate: true, onPlay, first: st });
  return false;
}

/** Рядок статусу: крапка (ok | warn | bad | idle) і текст. */
function row(key, label) {
  return `<li class="vpn-row" id="vpnRow${key}" data-state="idle"><i aria-hidden="true"></i><span class="vpn-row-label">${esc(label)}</span><span class="vpn-row-val" id="vpnVal${key}">${esc(t("vpn.netChecking"))}</span></li>`;
}
function setRow(key, state, text) {
  const node = $("vpnRow" + key);
  if (!node) return;
  node.dataset.state = state;
  $("vpnVal" + key).textContent = text;
}

function field(id, label, value, secret) {
  const empty = !value;
  return `<div class="vpn-field">
    <span class="label">${esc(label)}</span>
    <div class="vpn-field-row">
      <input type="${secret && !empty ? "password" : "text"}" id="${id}" readonly spellcheck="false" value="${esc(empty ? (secret ? t("vpn.noPassword") : "—") : value)}"${empty ? ' class="vpn-empty"' : ""}>
      ${secret && !empty ? `<button type="button" class="btn btn-ghost btn-sm" data-vpn="reveal" aria-pressed="false">${esc(t("vpn.show"))}</button>` : ""}
      <button type="button" class="btn btn-ghost btn-sm vpn-copy" data-vpn="copy" data-target="${id}"${empty ? " disabled" : ""}>${ICONS.copy}<span>${esc(t("vpn.copy"))}</span></button>
    </div>
  </div>`;
}

/** Ім'я гравця в Radmin VPN: @username акаунта Terrapolis, інакше — нік активного профілю. */
function radminName() {
  const user = S.account?.username;
  return user ? "@" + user : activeProfile()?.nickname || "";
}

/** Кнопка з підтвердженням «Скопійовано!» на 1,6 с. */
async function copyWithFeedback(button, text) {
  const label = button.querySelector("span") || button;
  const ok = await copyText(text);
  label.textContent = t(ok ? "vpn.copied" : "vpn.copyFail");
  button.classList.toggle("done", ok);
  clearTimeout(button._vpnTimer);
  button._vpnTimer = setTimeout(() => {
    label.textContent = t("vpn.copy");
    button.classList.remove("done");
  }, 1600);
  return ok;
}

/**
 * Вікно Radmin VPN для збірки `inst`.
 * `gate` — відкрито з «Грати»: щойно мережа з'явиться — «Мережу підключено!» і автозапуск гри (`onPlay`).
 * `onPlay` — запуск гри без перевірки мережі (посилання внизу вікна, коли Radmin VPN уже встановлено).
 */
export function openVpnWindow(inst, { gate = false, onPlay = null, first = null } = {}) {
  const vpn = inst?.vpn;
  if (!vpn) return;
  const W = { inst, vpn, gate, onPlay, name: radminName(), mode: "", st: first, timer: 0, countdown: 0, busy: false, error: "", progress: null, quickStep: 0, closed: false };
  const lead = gate ? t("vpn.gate", { name: inst.name }) : vpn.required ? t("vpn.lead", { name: inst.name }) : t("vpn.leadOptional", { name: inst.name });
  const done = openModal({
    icon: "globe",
    title: t("vpn.title"),
    kind: "vpn",
    html: `<div class="vpn" id="vpnPane">
      <p class="vpn-lead${gate ? " warn" : ""}">${esc(lead)}</p>
      <ul class="vpn-status">${row("App", t("vpn.stApp"))}${row("Svc", t("vpn.stSvc"))}${row("Net", t("vpn.stNet"))}</ul>
      <p class="vpn-ip hint" id="vpnIp" hidden></p>
      <div class="vpn-ready" id="vpnReady" hidden></div>
      <div class="vpn-body" id="vpnBody"></div>
      <button type="button" class="vpn-link vpn-bypass" id="vpnBypass" data-vpn="bypass" hidden>${esc(t("vpn.bypass"))}</button>
    </div>`,
    buttons: [{ id: "close", label: t("common.close"), kind: "ghost" }]
  });
  const pane = $("vpnPane");
  pane.addEventListener("click", (event) => onPaneClick(W, event));

  let unlisten = null;
  listen("radmin-progress", (event) => {
    W.progress = event.payload;
    paintProgress(W);
  }).then((stop) => (W.closed ? stop() : (unlisten = stop)));

  const tick = async () => {
    if (W.closed) return;
    if (!dormant()) {
      const st = await fetchStatus(vpn);
      if (W.closed) return;
      if (st) W.st = st;
      paint(W);
    }
    if (!W.closed) W.timer = setTimeout(tick, POLL_MS);
  };
  if (first) paint(W);
  tick();

  done.then(() => {
    W.closed = true;
    clearTimeout(W.timer);
    clearInterval(W.countdown);
    unlisten?.();
  });
}

/** Режим тіла вікна; тіло перемальовується лише при зміні режиму (щоб не скидати «Показати» й копіювання). */
function modeOf(W) {
  const st = W.st;
  if (!st) return "loading";
  if (!st.supported) return "unsupported";
  if (st.installing || W.busy) return "installing";
  if (!st.installed) return "install";
  return "ready";
}

function paint(W) {
  const st = W.st;
  const mode = modeOf(W);
  if (mode !== W.mode) {
    W.mode = mode;
    $("vpnBody").innerHTML = bodyHtml(W, mode);
    if (mode === "installing") paintProgress(W);
  }
  if (!st) return;
  if (!st.supported) {
    for (const key of ["App", "Svc", "Net"]) setRow(key, "idle", "—");
    return;
  }
  const installing = st.installing || W.busy;
  setRow("App", st.installed ? "ok" : installing ? "warn" : "bad", t(st.installed ? "vpn.installed" : installing ? "vpn.installingSt" : "vpn.notInstalled"));
  if (!st.installed) setRow("Svc", "idle", "—");
  else if (st.service_running) setRow("Svc", "ok", t(st.ui_running ? "vpn.svcOnUi" : "vpn.svcOn"));
  else setRow("Svc", "bad", t("vpn.svcOff"));

  const connected = isConnected(W.vpn, st);
  if (!W.vpn.host_ip) setRow("Net", st.installed && connected ? "warn" : "idle", t("vpn.netNoIp"));
  else if (!st.installed) setRow("Net", "idle", "—");
  else if (st.host?.reachable) setRow("Net", "ok", st.host.method === "self" ? t("vpn.netSelf") : st.host.latency_ms ? t("vpn.netOkMs", { ms: st.host.latency_ms }) : t("vpn.netOk"));
  else if (!st.service_running || !st.adapter_up) setRow("Net", "bad", t("vpn.netAdapterOff"));
  else setRow("Net", "warn", t("vpn.netOff"));

  const ip = $("vpnIp");
  ip.hidden = !st.adapter_ip;
  if (st.adapter_ip) ip.textContent = t("vpn.yourIp", { ip: st.adapter_ip });

  if (connected && W.quickStep) {
    W.quickStep = 0;
    const quick = $("vpnQuick");
    if (quick) quick.hidden = true;
  }
  paintReady(W, connected);
  // Запасний вихід, коли брандмауер хоста блокує ping і порт: Radmin VPN є, а перевірка не проходить.
  $("vpnBypass").hidden = !(W.onPlay && W.vpn.required && st.installed && !(W.gate && connected));
}

/** «Мережу підключено!» (у режимі «Грати» — з автозапуском через 3 с). */
function paintReady(W, connected) {
  const box = $("vpnReady");
  const show = W.gate && connected;
  if (box.hidden === !show) return;
  box.hidden = !show;
  clearInterval(W.countdown);
  if (!show) return;
  let left = AUTOPLAY_S;
  box.innerHTML = `<span class="vpn-ready-ico" aria-hidden="true">${ICONS.check}</span>
    <div><b>${esc(t("vpn.connected"))}</b><small id="vpnCount">${esc(t("vpn.playIn", { n: left }))}</small></div>
    <button type="button" class="btn btn-primary btn-sm" data-vpn="play">${esc(t("vpn.playNow"))}</button>`;
  W.countdown = setInterval(() => {
    left -= 1;
    if (left <= 0) return continuePlay(W);
    const count = $("vpnCount");
    if (count) count.textContent = t("vpn.playIn", { n: left });
  }, 1000);
}

function continuePlay(W) {
  clearInterval(W.countdown);
  if (W.closed) return;
  const next = W.onPlay;
  closeModal("play");
  if (next) setTimeout(next, 220);
}

function bodyHtml(W, mode) {
  const vpn = W.vpn;
  switch (mode) {
    case "loading":
      return "";
    case "unsupported":
      return `<p class="hint warn">${esc(t("vpn.unsupported"))}</p>`;
    case "install":
    case "installing":
      return `<div class="vpn-install">
        <p>${esc(t("vpn.installLead"))}</p>
        <button type="button" class="btn btn-primary btn-lg vpn-install-btn" data-vpn="install"${mode === "installing" ? " disabled" : ""}>${ICONS.download}<span>${esc(t("vpn.install"))}</span></button>
        <div class="vpn-progress" id="vpnProgress"${mode === "installing" ? "" : " hidden"}>
          <div class="progress-track" id="vpnTrack"><div class="progress-fill" id="vpnFill"></div></div>
          <small id="vpnProgressText">${esc(t("vpn.dlStart"))}</small>
        </div>
        ${W.error ? `<div class="form-error" role="alert">${esc(W.error)}</div>` : ""}
        <button type="button" class="vpn-link" data-vpn="site">${esc(t("vpn.site"))}</button>
      </div>`;
    default:
      return `${vpn.network_name ? "" : `<p class="hint warn">${esc(t("vpn.noNetwork"))}</p>`}
        <div class="vpn-fields">
          ${field("vpnMyName", t("vpn.myName"), W.name, false)}
          <p class="hint vpn-name-hint">${esc(t(W.name ? "vpn.myNameHint" : "vpn.myNameNone"))}</p>
          ${field("vpnNetName", t("vpn.network"), vpn.network_name, false)}
          ${field("vpnNetPass", t("vpn.password"), vpn.password, true)}
        </div>
        <div class="vpn-actions">
          <button type="button" class="btn btn-ghost" data-vpn="open">${esc(t("vpn.open"))}</button>
          <button type="button" class="btn btn-primary" data-vpn="quick"${vpn.network_name ? "" : " disabled"}>${ICONS.sparkle}<span>${esc(t("vpn.quick"))}</span></button>
        </div>
        <div class="vpn-quick" id="vpnQuick" hidden></div>
        ${W.error ? `<div class="form-error" role="alert">${esc(W.error)}</div>` : ""}`;
  }
}

function paintProgress(W) {
  const p = W.progress;
  const box = $("vpnProgress");
  if (!box) return;
  box.hidden = false;
  const track = $("vpnTrack");
  const fill = $("vpnFill");
  const text = $("vpnProgressText");
  const known = p?.stage === "download" && p.total > 0;
  track.classList.toggle("indeterminate", !known);
  fill.style.transform = known ? `scaleX(${Math.min(1, p.done / p.total)})` : "";
  if (!p) text.textContent = t("vpn.dlStart");
  else if (p.stage === "download")
    text.textContent = known ? t("vpn.dl", { p: Math.floor((p.done / p.total) * 100), done: formatSize(p.done), total: formatSize(p.total) }) : t("vpn.dlStart");
  else text.textContent = t({ verify: "vpn.verify", install: "vpn.installRun", wait: "vpn.wait" }[p.stage] || "vpn.wait");
}

function rerender(W) {
  W.mode = "";
  paint(W);
}

/** Кроки «Швидкого входу»: `name` (ім'я в Radmin) → `network` (назва мережі) → `password`. У буфері — те, що вставляти зараз. */
const QUICK = {
  name: { steps: ["vpn.qName"], done: "vpn.qNameCopied", next: "vpn.qNextNetwork", icon: "globe", from: 1 },
  network: { steps: ["vpn.q1", "vpn.q2"], done: "vpn.qNetCopied", next: "vpn.qNext", icon: "key", from: 1 },
  password: { steps: ["vpn.q3"], done: "vpn.qDone", next: "", from: 3 }
};
function quickHtml(W) {
  const stage = QUICK[W.quickStep];
  // Крок з іменем іде першим — решта нумерації зсувається на 1.
  const start = W.quickStep === "name" ? 1 : stage.from + (W.name ? 1 : 0);
  const hasNext = stage.next && (W.quickStep !== "network" || Boolean(W.vpn.password));
  const next = hasNext ? `<button type="button" class="btn btn-primary btn-sm" data-vpn="next">${ICONS[stage.icon]}<span>${esc(t(stage.next))}</span></button>` : "";
  const note = `<p class="vpn-quick-done">${ICONS.check}<span>${esc(t(stage.done))}</span></p>`;
  const steps = stage.steps.map((key) => t(key, { name: W.name }));
  return `${note}<ol class="coop-steps" start="${start}">${steps.map((s) => `<li>${esc(s)}</li>`).join("")}</ol>
    <div class="vpn-quick-foot"><span class="hint"><span class="btn-spin" aria-hidden="true"></span>${esc(t("vpn.qWait"))}</span>${next}</div>`;
}

async function onPaneClick(W, event) {
  const button = event.target.closest("[data-vpn]");
  if (!button || button.disabled) return;
  const act = button.dataset.vpn;
  if (act === "copy") return copyWithFeedback(button, { vpnMyName: W.name, vpnNetName: W.vpn.network_name, vpnNetPass: W.vpn.password }[button.dataset.target] || "");
  if (act === "reveal") {
    const input = $("vpnNetPass");
    const show = input.type === "password";
    input.type = show ? "text" : "password";
    button.textContent = t(show ? "vpn.hide" : "vpn.show");
    button.setAttribute("aria-pressed", String(show));
    return;
  }
  if (act === "site") return invoke("radmin_open_site").catch(() => {});
  if (act === "play" || act === "bypass") return continuePlay(W);
  if (act === "install") return install(W);
  if (act === "open") return openRadmin(W, button);
  if (act === "quick") {
    // Буфер — ім'я гравця (або одразу назва мережі); вікно Radmin VPN — на передній план; кроки — у нашому вікні.
    W.quickStep = W.name ? "name" : "network";
    await copyText(W.quickStep === "name" ? W.name : W.vpn.network_name);
    const quick = $("vpnQuick");
    quick.innerHTML = quickHtml(W);
    quick.hidden = false;
    await openRadmin(W, button);
    return;
  }
  if (act === "next") {
    W.quickStep = W.quickStep === "name" ? "network" : "password";
    await copyText(W.quickStep === "network" ? W.vpn.network_name : W.vpn.password);
    $("vpnQuick").innerHTML = quickHtml(W);
  }
}

async function openRadmin(W, button) {
  button.classList.add("loading");
  try {
    await invoke("radmin_open");
    if (W.error) {
      W.error = "";
      rerender(W);
    }
  } catch (error) {
    W.error = errHuman(error);
    rerender(W);
  } finally {
    button.classList.remove("loading");
  }
}

async function install(W) {
  if (W.busy) return;
  W.busy = true;
  W.error = "";
  W.progress = null;
  rerender(W);
  try {
    W.st = await invoke("radmin_install");
  } catch (error) {
    W.error = errHuman(error);
  } finally {
    W.busy = false;
    if (!W.closed) {
      const st = await fetchStatus(W.vpn);
      if (st) W.st = st;
      rerender(W);
    }
  }
}
