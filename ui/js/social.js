import { renderAccountCard, renderCloudChip, renderPresenceDot } from "./account.js";
import { invoke, once } from "./api.js";
import { storageGet, storageSet } from "./assets.js";
import { addCustomInstance } from "./create.js";
import { $, el } from "./dom.js";
import { renderHero } from "./hero.js";
import { lang, t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { availablePacks, loadProject, renderList, renderTop, selectInstance } from "./instances.js";
import { setIsland } from "./island.js";
import { settled } from "./motion.js";
import { renderPlay } from "./play.js";
import { setLoading } from "./project.js";
import { switchTab } from "./render.js";
import { drawHead, loadNickHead } from "./skins.js";
import { S, USER_RE, dormant } from "./state.js";
import { toast } from "./toast.js";
import { closeModal, confirmDialog, errHuman, openModal, showError } from "./ui.js";
import { esc, formatSize, loaderName } from "./util.js";

/* ═══════════════════════════ ДРУЗІ ═══════════════════════════ */

let socialTimer = 0;
let socialSeq = 0;
let tickerTimer = 0;
let friendsSig = "";
let searchTimer = 0;
let searchSeq = 0;
/** Друзі оновлюються кожні 15 с у вкладці «Друзі» і раз на хвилину у фоні (бейдж заявок). */
function socialDelay() {
  if (S.tab === "friends") return 15000;
  // Чекаємо на відповідь друга щодо збірки — перевіряємо частіше, щоб вона з'явилася швидше.
  const waiting = (S.social?.friends || []).some((f) => (f.packs || []).some((p) => p.access === "pending"));
  return waiting ? 20000 : 60000;
}
function scheduleSocial(delay = socialDelay()) {
  clearTimeout(socialTimer);
  // У прихованому вікні не опитуємо: після повернення visibilitychange запросить свіжий знімок.
  socialTimer = el.app.hidden || dormant() ? 0 : setTimeout(() => loadSocial({ quiet: true }), delay);
}
export function pauseSocial() {
  clearTimeout(socialTimer);
  socialTimer = 0;
}
export function startSocial() {
  scheduleSocial(1500);
}
export function stopSocial() {
  clearTimeout(socialTimer);
  socialTimer = 0;
  socialSeq++;
  syncFriendTicker();
}
export async function loadSocial({ quiet = false } = {}) {
  if (el.app.hidden || !S.account?.username) return;
  const my = ++socialSeq;
  if (!quiet && S.tab === "friends") renderFriends();
  // Фонове опитування не стартує й не перемальовує посеред анімації.
  await settled();
  if (my !== socialSeq) return;
  let snap;
  try {
    snap = await invoke("social_snapshot");
  } catch (error) {
    snap = { online: false, pending: false, error: errHuman(error), data: null };
  }
  await settled();
  if (my !== socialSeq) return;
  if (snap.online && snap.data) {
    const known = S.social ? new Set(availablePacks().map((p) => p.id)) : null;
    S.social = snap.data;
    S.socialAt = performance.now();
    S.cloudOnline = true;
    announceApproved(known);
  } else if (!snap.pending) S.cloudOnline = false;
  renderFriendsBadge();
  renderPresenceDot();
  // Схвалена збірка одразу з'являється у списку збірок.
  if (S.view && !S.viewError) renderList();
  if (S.tab === "friends") renderFriends();
  if (S.tab === "profiles") renderAccountCard();
  scheduleSocial();
}
/** Друг щойно схвалив запит (а не збірка, доступна ще з минулого запуску). */
function announceApproved(known) {
  if (!known) return;
  for (const pack of availablePacks()) {
    if (!known.has(pack.id)) toast({ id: "pack-" + pack.id, icon: "download", tone: "accent", title: t("friends.approved", { pack: pack.name, user: pack.owner }), timeout: 9000 });
  }
}

/* червона крапка: вхідні заявки та запити, які гравець ще не бачив */

const seenKey = () => "tp.seen." + (S.account?.account_id || "");
// Повторний запит тієї самої людини має новий created_at — і знову позначається крапкою.
const requestKeys = (list, kind) => (list || []).map((r) => kind + r.id + "@" + r.created_at);
const allRequestKeys = () => [...requestKeys(S.social?.incoming, "f"), ...requestKeys(S.social?.pack_requests, "p")];

export function markRequestsSeen() {
  if (!S.social) return;
  storageSet(seenKey(), allRequestKeys());
  renderFriendsBadge();
}

export function renderFriendsBadge() {
  const stored = storageGet(seenKey());
  const seen = new Set(Array.isArray(stored) ? stored : []);
  const unseen = (list, kind) => requestKeys(list, kind).some((key) => !seen.has(key));
  const friends = unseen(S.social?.incoming, "f");
  const packs = unseen(S.social?.pack_requests, "p");
  const any = friends || packs;
  // Анімація «bump» стартує сама щоразу, коли крапка з'являється з display: none.
  el.friendsBadge.hidden = !any;
  el.popFriendsDot.hidden = !any;
  el.incomingDot.hidden = !friends;
  el.accessDot.hidden = !packs;
}
/* живий таймер гри */

export function syncFriendTicker() {
  const on = S.tab === "friends" && !el.app.hidden && !dormant();
  if (on && !tickerTimer) tickerTimer = setInterval(tickTimers, 1000);
  else if (!on && tickerTimer) {
    clearInterval(tickerTimer);
    tickerTimer = 0;
  }
}
/** Поточний час сервера: server_now зі знімка + скільки минуло локально (без розсинхрону годинників). */
function serverNowMs() {
  const base = Date.parse(S.social?.server_now || "");
  return (Number.isNaN(base) ? Date.now() : base) + (performance.now() - S.socialAt);
}
function playTime(sec) {
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (h) return t("time.hm", { h, m });
  if (m) return t("time.m", { m });
  return t("time.s", { s: sec });
}
function stopwatch(sec) {
  const h = Math.floor(sec / 3600);
  const m = String(Math.floor((sec % 3600) / 60)).padStart(2, "0");
  const s = String(sec % 60).padStart(2, "0");
  return h ? `${h}:${m}:${s}` : `${m}:${s}`;
}
function agoText(iso) {
  const at = Date.parse(iso || "");
  if (Number.isNaN(at)) return "";
  const min = Math.max(0, Math.floor((serverNowMs() - at) / 60000));
  if (min < 1) return t("time.justNow");
  if (min < 60) return t("time.minAgo", { n: min });
  if (min < 1440) return t("time.hourAgo", { n: Math.floor(min / 60) });
  return t("time.dayAgo", { n: Math.floor(min / 1440) });
}
/** Вузли живих таймерів — збираються один раз після перебудови списку, а не щосекунди. */
let timers = [];

function collectTimers() {
  timers = [...el.friendList.querySelectorAll("[data-since]")].map((node) => ({
    since: Number(node.dataset.since),
    text: node.querySelector("[data-timer-text]"),
    clock: node.querySelector("[data-timer-clock]")
  }));
}

function tickTimers() {
  const now = serverNowMs();
  for (const timer of timers) {
    const sec = Math.max(0, Math.floor((now - timer.since) / 1000));
    timer.text.textContent = t("friends.timer", { time: playTime(sec) });
    timer.clock.textContent = stopwatch(sec);
  }
}
/* дії зі збірками друзів */

function localShared(packId) {
  return S.view?.instances.find((i) => i.custom && i.shared_from === packId) || null;
}
function sameProject(code) {
  return Boolean(S.binding && code && S.binding.code.toLowerCase() === String(code).toLowerCase());
}
/** Що можна зробити зі спільною збіркою друга (з урахуванням доступу та вже завантаженої копії). */
function sharedAction(packId, access) {
  const local = localShared(packId);
  if (local) return { act: "open-local", local: local.id, label: t("friends.openPack"), icon: "play", primary: true };
  if (access === "public" || access === "approved") return { act: "download", label: t("friends.download"), icon: "download", primary: true };
  if (access === "pending") return { act: "pending", label: t("friends.requestSent"), icon: "clock", disabled: true };
  if (access === "denied") return { act: "request", label: t("friends.denied"), icon: "hand" };
  return { act: "request", label: t("friends.requestAccess"), icon: "hand" };
}
/** Кнопка під статусом друга, який зараз у грі. */
function friendAction(f) {
  if (f.status !== "playing") return null;
  if (f.pack_type === "project") {
    if (!f.project_code) return null;
    if (sameProject(f.project_code)) return { act: "open-project", label: t("friends.openPack"), icon: "play", primary: true };
    return { act: "join", label: t("friends.joinProject"), icon: "link", primary: true };
  }
  if (!f.shared_pack_id || f.pack_type === "custom_private") return null;
  return sharedAction(f.shared_pack_id, f.access);
}
function actionButton(action) {
  if (!action) return "";
  const cls = action.primary ? "btn-primary" : "btn-ghost";
  const local = action.local ? ` data-local="${esc(action.local)}"` : "";
  return `<button class="btn ${cls} btn-sm fr-act" type="button" data-fact="${action.act}"${local}${action.disabled ? " disabled" : ""}><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${ICONS[action.icon] || ""}${esc(action.label)}</span></button>`;
}
function activityText(f) {
  if (f.pack_type === "project") return t("friends.playingProject", { pack: f.pack_name || "—", project: f.project_name || f.project_code || "—" });
  if (f.pack_type === "custom_private" || !f.pack_name) return t("friends.playingPrivate");
  return t("friends.playingPack", { pack: f.pack_name });
}
/** Наступний renderFriends перебудує список (змінилася мова чи набір локальних копій). */
export function resetFriendsSig() {
  friendsSig = "";
}

function friendRow(f, index, animate) {
  const status = ["playing", "online"].includes(f.status) ? f.status : "offline";
  let line;
  if (status === "playing") {
    line = esc(activityText(f)) + (f.character ? ` <span class="fr-as">${esc(t("friends.playingAs", { nick: f.character }))}</span>` : "");
  } else if (status === "online") line = esc(t("st.online"));
  else line = esc(t("st.offline")) + (f.last_seen ? " · " + esc(t("friends.lastSeen", { ago: agoText(f.last_seen) })) : "");
  const since = status === "playing" ? Date.parse(f.started_at || "") : NaN;
  const timer = Number.isNaN(since)
    ? ""
    : `<span class="fr-timer" data-since="${since}"><i aria-hidden="true">${ICONS.clock}</i><b data-timer-text></b><span class="mono" data-timer-clock></span></span>`;
  const packs = f.packs || [];
  const packsBtn = packs.length
    ? `<button class="icon-sm fr-packs" type="button" data-fact="packs" title="${esc(t("friends.packs", { n: packs.length }))}" aria-label="${esc(t("friends.packs", { n: packs.length }))}">${ICONS.layers}<b>${packs.length}</b></button>`
    : "";
  return `<div class="friend-row st-${status}${animate ? " enter" : ""}" data-friend="${esc(f.user_id)}" style="animation-delay:${Math.min(index, 8) * 30}ms">
    <span class="fr-avatar"><canvas class="head" data-fhead="${esc(f.username)}" data-fnick="${esc(friendNick(f))}" width="40" height="40" aria-hidden="true"></canvas><i class="fr-dot" aria-hidden="true"></i></span>
    <span class="fr-body">
      <span class="fr-name"><b>@${esc(f.username)}</b><span class="fr-pill">${esc(t("st." + status))}</span></span>
      <small class="fr-line">${line}</small>
      ${timer}
    </span>
    <span class="row-actions">${actionButton(friendAction(f))}${packsBtn}<button class="icon-sm danger" type="button" data-fact="remove" title="${esc(t("friends.remove"))}" aria-label="${esc(t("friends.remove"))}">${ICONS.trash}</button></span>
  </div>`;
}
function personRow(attrs, username, sub, buttons) {
  return `<div class="fr-req" ${attrs}><canvas class="head" data-fhead="${esc(username)}" width="32" height="32" aria-hidden="true"></canvas><span class="fr-req-text"><b>@${esc(username)}</b><small>${sub}</small></span><span class="row-actions">${buttons}</span></div>`;
}
function smallButton(attr, value, label, kind = "ghost") {
  return `<button class="btn btn-${kind} btn-sm" type="button" ${attr}="${value}"><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${esc(label)}</span></button>`;
}
/** Останній ігровий нік друга (пам'ятаємо й після виходу з гри — аватар не «блимає» літерою). */
const NICKS_KEY = "tp.friendNicks";
let knownNicks = null;
function friendNick(f) {
  knownNicks ??= storageGet(NICKS_KEY) || {};
  const nick = String(f.character || "").trim();
  if (nick && /^[A-Za-z0-9_]{3,16}$/.test(nick) && knownNicks[f.user_id] !== nick) {
    knownNicks[f.user_id] = nick;
    storageSet(NICKS_KEY, knownNicks);
  }
  return nick || knownNicks[f.user_id] || "";
}
/** Літера одразу, а голова скіна — з кешу IndexedDB (миттєво) або з кешу текстур лаунчера. */
function paintHeads(root) {
  for (const canvas of root.querySelectorAll("canvas[data-fhead]")) {
    drawHead(canvas, null, canvas.dataset.fhead, canvas.width);
    const nick = canvas.dataset.fnick;
    if (!nick) continue;
    loadNickHead(nick).then((head) => {
      if (head && canvas.isConnected && canvas.dataset.fnick === nick) drawHead(canvas, head, nick, canvas.width);
    });
  }
}
function friendsState(message, retry) {
  return `<div class="fr-empty">${ICONS.users}<p>${esc(message)}</p>${retry ? `<button class="btn btn-ghost btn-sm" type="button" data-fact="retry">${esc(t("friends.retry"))}</button>` : ""}</div>`;
}
export function renderFriends() {
  renderCloudChip();
  const data = S.social;
  const synced = Boolean(S.account?.synced);
  el.friendQuery.disabled = !synced;
  el.friendAdd.disabled = !synced;
  if (!data) {
    for (const block of [el.incomingBlock, el.accessBlock, el.outgoingBlock]) block.hidden = true;
    el.friendsCount.textContent = "0";
    friendsSig = "";
    requestsSig = "";
    timers = [];
    el.friendList.innerHTML = !synced
      ? friendsState(t("friends.pendingState", { user: S.account?.username || "—" }), false)
      : S.cloudOnline === false
        ? friendsState(t("friends.offlineState"), true)
        : `<div class="fr-empty fr-loading"><span class="spinner"></span><p>${esc(t("friends.loading"))}</p></div>`;
    return;
  }
  const incoming = data.incoming || [];
  const access = data.pack_requests || [];
  const outgoing = data.outgoing || [];
  const friends = data.friends || [];

  // Списки заявок перебудовуються лише при зміні — інакше фоновий знімок знову «оживив» би
  // кнопки, запит яких ще летить.
  const nextRequests = JSON.stringify([lang, incoming, access, outgoing]);
  if (nextRequests !== requestsSig) {
    requestsSig = nextRequests;
    paintRequests(incoming, access, outgoing);
  }
  renderFriendsBadge();

  el.friendsCount.textContent = String(friends.length);
  patchFriendList(friends);
  el.friendList.classList.toggle("stale", S.cloudOnline === false);
  tickTimers();
}

let requestsSig = "";
/** user_id → { html, node }: перемальовуються лише рядки, що змінилися (таймери тікають окремо). */
const friendRows = new Map();

function patchFriendList(friends) {
  if (!friends.length) {
    friendRows.clear();
    timers = [];
    if (friendsSig !== "empty:" + lang) {
      friendsSig = "empty:" + lang;
      el.friendList.innerHTML = friendsState(t("friends.empty"), false);
    }
    return;
  }
  // Поява з анімацією — лише коли список будується з нуля.
  const fresh = !friendsSig || friendsSig.startsWith("empty:");
  if (fresh) friendRows.clear();
  friendsSig = "rows";
  let changed = fresh;
  const nodes = friends.map((f, index) => {
    const html = friendRow(f, index, false);
    const cached = friendRows.get(f.user_id);
    if (cached?.html === html && cached.node.isConnected) return cached.node;
    const template = document.createElement("template");
    template.innerHTML = fresh ? friendRow(f, index, true) : html;
    const node = template.content.firstElementChild;
    paintHeads(node);
    friendRows.set(f.user_id, { html, node });
    changed = true;
    return node;
  });
  const sameOrder = el.friendList.children.length === nodes.length && nodes.every((node, i) => el.friendList.children[i] === node);
  if (!sameOrder) el.friendList.replaceChildren(...nodes);
  if (changed || !sameOrder) collectTimers();
}

function paintRequests(incoming, access, outgoing) {
  el.incomingBlock.hidden = !incoming.length;
  el.incomingCount.textContent = String(incoming.length);
  el.incomingList.innerHTML = incoming
    .map((r) => personRow(`data-req="${esc(r.id)}"`, r.username, esc(t("friends.wantsFriend")), smallButton("data-ract", "accept", t("friends.accept"), "primary") + smallButton("data-ract", "decline", t("friends.decline"))))
    .join("");
  el.accessBlock.hidden = !access.length;
  el.accessCount.textContent = String(access.length);
  el.accessList.innerHTML = access
    .map((r) => personRow(`data-preq="${esc(r.id)}" data-pack-name="${esc(r.pack_name)}" data-user="${esc(r.username)}"`, r.username, esc(t("friends.wantsAccess", { pack: r.pack_name })), smallButton("data-pact", "allow", t("friends.allow"), "primary") + smallButton("data-pact", "deny", t("friends.deny"))))
    .join("");
  el.outgoingBlock.hidden = !outgoing.length;
  el.outgoingList.innerHTML = outgoing
    .map((r) => personRow(`data-friend="${esc(r.user_id)}" data-user="${esc(r.username)}"`, r.username, esc(t("friends.waiting")), smallButton("data-fact", "cancel", t("friends.cancel"))))
    .join("");
  for (const list of [el.incomingList, el.accessList, el.outgoingList]) paintHeads(list);
}
function friendById(id) {
  return (S.social?.friends || []).find((f) => f.user_id === id) || null;
}
/** Друг грає у збірку проєкту, який уже підключено: відкрити саме її. */
async function openFriendInstance(id) {
  let found = id && S.view?.instances.some((i) => i.id === id);
  if (id && !found) {
    setIsland("busy", t("friends.packMissing"));
    await loadProject({ quiet: true });
    found = S.view?.instances.some((i) => i.id === id);
  }
  switchTab("home");
  if (found) selectInstance(id);
}
/** «Увійти в проєкт»: підтвердження → connect_project(project_code) → відкрити збірку друга. */
/** Код проєкту від друга — лише безпечні символи (сервер перевіряє те саме). */
const PROJECT_CODE_RE = /^[A-Za-z0-9_./-]{1,120}$/;
async function joinFriendProject(f) {
  if (!PROJECT_CODE_RE.test(f.project_code || "")) {
    setIsland("error", t("friends.badProject"));
    return;
  }
  if (sameProject(f.project_code)) {
    openFriendInstance(f.instance_id);
    return;
  }
  const name = f.project_name || f.project_code;
  const replace = S.binding && !sameProject(f.project_code) ? `<p>${esc(t("friends.joinReplace", { cur: S.binding.name || S.binding.code }))}</p>` : "";
  const ok = await confirmDialog({
    icon: "link",
    title: t("friends.joinTitle", { name }),
    html: `<p>${t("friends.joinText", { user: esc(f.username), pack: esc(f.pack_name || "—"), name: esc(name), code: esc(f.project_code) })}</p>${replace}`,
    ok: t("friends.joinGo")
  });
  if (!ok) return;
  setIsland("busy", t("ob.checking"));
  try {
    S.binding = await invoke("connect_project", { code: f.project_code });
    S.changelog = null;
    S.pickedProject = "";
    await loadProject();
    renderTop();
    setIsland("ok", t("friends.joined", { name: S.binding.name || name }));
    openFriendInstance(f.instance_id);
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  }
}
/** «Завантажити збірку» друга: доступ перевіряє сервер, встановлення — як готової збірки. */
export async function downloadFriendPack(packId, name, owner, button) {
  if (S.busy || S.updating) {
    setIsland("warn", t("play.wait"));
    return;
  }
  // Збірка друга може містити моди не з Modrinth/CurseForge (файли в архіві) — лише від тих, кому довіряєш.
  S.busy = "confirm";
  const ok = await confirmDialog({
    icon: "download",
    title: t("friends.trustTitle", { name: name || "…", user: owner }),
    html: esc(t("friends.trustText", { user: owner })),
    ok: t("friends.download")
  });
  S.busy = null;
  if (!ok || S.busy || S.updating) return;
  S.busy = "modpack";
  S.modpackName = name || "…";
  if (button) setLoading(button, true);
  renderPlay();
  setIsland("busy", t("friends.downloading", { name: S.modpackName }));
  try {
    const result = await invoke("download_friend_pack", { packId });
    addCustomInstance(result.instance);
    setIsland("ok", t("friends.downloaded", { name: result.report.name, user: owner }));
    switchTab("home");
    selectInstance(result.instance.id, { save: false });
  } catch (error) {
    setIsland("error", errHuman(error));
    showError(error);
  } finally {
    S.busy = null;
    S.modpackName = "";
    if (button?.isConnected) setLoading(button, false);
    renderList();
    renderHero();
    friendsSig = "";
    if (S.tab === "friends") renderFriends();
  }
}
async function requestPackAccess(packId, name, button) {
  if (button) setLoading(button, true);
  try {
    await invoke("request_pack_access", { packId });
    setIsland("ok", t("friends.accessAsked", { pack: name || "…" }));
    await loadSocial({ quiet: true });
  } catch (error) {
    setIsland("error", errHuman(error));
    if (button?.isConnected) setLoading(button, false);
  }
}
/** Дія зі спільною збіркою (рядок друга або вікно «Збірки друга»). */
function runPackAction(act, { packId, name, owner, local, button }) {
  if (act === "open-local") {
    switchTab("home");
    selectInstance(local);
  } else if (act === "download") downloadFriendPack(packId, name, owner, button);
  else if (act === "request") requestPackAccess(packId, name, button);
}
function openFriendPacks(f) {
  const rows = (f.packs || [])
    .map((p) => {
      const meta = [p.minecraft_version ? "Minecraft " + p.minecraft_version : "", loaderName(p.loader), t("vis." + p.visibility), p.size_bytes ? formatSize(p.size_bytes) : ""].filter(Boolean).join(" · ");
      return `<div class="fp-row" data-pack="${esc(p.id)}" data-name="${esc(p.name)}"><span class="fp-ico">${ICONS[p.visibility === "public" ? "globe" : "hand"]}</span><span class="fp-text"><b>${esc(p.name)}</b><small>${esc(meta)}</small></span>${actionButton(sharedAction(p.id, p.access))}</div>`;
    })
    .join("");
  openModal({
    icon: "layers",
    title: t("friends.packsTitle", { user: f.username }),
    html: `<p>${esc(t("friends.packsLead"))}</p><div class="fp-list" id="fpList">${rows}</div>`,
    wide: true,
    buttons: [{ id: "close", label: t("common.close"), kind: "primary" }]
  });
  $("fpList")?.addEventListener("click", (event) => {
    const button = event.target.closest("[data-fact]");
    const row = event.target.closest("[data-pack]");
    if (!button || !row || button.disabled) return;
    const act = button.dataset.fact;
    const options = { packId: row.dataset.pack, name: row.dataset.name, owner: f.username, local: button.dataset.local, button };
    if (act === "request") {
      runPackAction(act, options);
      button.disabled = true;
      button.querySelector(".btn-text").textContent = t("friends.requestSent");
      return;
    }
    closeModal("close");
    setTimeout(() => runPackAction(act, { ...options, button: null }), 200);
  });
}
export async function onFriendsClick(event) {
  const target = event.target;
  if (target.closest('[data-fact="retry"]')) {
    S.cloudOnline = null;
    renderFriends();
    loadSocial();
    return;
  }
  // Заявки в друзі.
  const req = target.closest("[data-req]");
  const ract = target.closest("[data-ract]");
  if (req && ract && !ract.disabled) {
    for (const node of req.querySelectorAll("button")) node.disabled = true;
    setLoading(ract, true);
    const accept = ract.dataset.ract === "accept";
    await once("friend-request:" + req.dataset.req, async () => {
      try {
        await invoke("respond_friend_request", { requestId: req.dataset.req, accept });
        const user = req.querySelector("b")?.textContent.replace(/^@/, "") || "";
        setIsland("ok", accept ? t("friends.accepted", { user }) : t("friends.declined"));
      } catch (error) {
        setIsland("error", errHuman(error));
      }
      // Перемалювати рядки навіть коли знімок не змінився (помилка) — кнопки знову активні.
      requestsSig = "";
      await loadSocial({ quiet: true });
    });
    return;
  }
  // Запити на доступ до моїх збірок.
  const preq = target.closest("[data-preq]");
  const pact = target.closest("[data-pact]");
  if (preq && pact && !pact.disabled) {
    for (const node of preq.querySelectorAll("button")) node.disabled = true;
    setLoading(pact, true);
    const approve = pact.dataset.pact === "allow";
    await once("pack-request:" + preq.dataset.preq, async () => {
      try {
        await invoke("respond_pack_request", { requestId: preq.dataset.preq, approve });
        setIsland("ok", approve ? t("friends.accessGranted", { user: preq.dataset.user, pack: preq.dataset.packName }) : t("friends.accessDenied", { user: preq.dataset.user }));
      } catch (error) {
        setIsland("error", errHuman(error));
      }
      requestsSig = "";
      await loadSocial({ quiet: true });
    });
    return;
  }
  const button = target.closest("[data-fact]");
  const row = target.closest("[data-friend]");
  if (!button || !row || button.disabled) return;
  const act = button.dataset.fact;
  if (act === "cancel") {
    setLoading(button, true);
    await once("friend:" + row.dataset.friend, async () => {
      try {
        await invoke("remove_friend", { friendId: row.dataset.friend });
      } catch (error) {
        setIsland("error", errHuman(error));
      }
      requestsSig = "";
      await loadSocial({ quiet: true });
    });
    return;
  }
  const f = friendById(row.dataset.friend);
  if (!f) return;
  if (act === "remove") {
    const ok = await confirmDialog({ icon: "trash", tone: "danger", title: t("friends.removeTitle", { user: f.username }), html: esc(t("friends.removeText")), ok: t("friends.remove"), danger: true });
    if (!ok) return;
    await once("friend:" + f.user_id, async () => {
      try {
        await invoke("remove_friend", { friendId: f.user_id });
        setIsland("ok", t("friends.removed", { user: f.username }));
      } catch (error) {
        setIsland("error", errHuman(error));
      }
      await loadSocial({ quiet: true });
    });
  } else if (act === "packs") openFriendPacks(f);
  else if (act === "join") joinFriendProject(f);
  else if (act === "open-project") openFriendInstance(f.instance_id);
  else runPackAction(act, { packId: f.shared_pack_id, name: f.pack_name, owner: f.username, local: button.dataset.local, button });
}
/* пошук і додавання друзів */

export function hideFriendSearch() {
  searchSeq++;
  el.friendSearch.hidden = true;
  el.friendSearch.innerHTML = "";
}
export function cleanQuery(value) {
  return String(value || "").trim().replace(/^@/, "").toLowerCase();
}
/** @username — лише нижній регістр: великі літери замінюються одразу під час введення (курсор не стрибає). */
export function lowercaseInput(input) {
  const value = input.value;
  const lower = value.toLowerCase();
  if (value === lower) return;
  const { selectionStart, selectionEnd } = input;
  input.value = lower;
  try {
    input.setSelectionRange(selectionStart, selectionEnd);
  } catch {
    /* поле без виділення */
  }
}
export function onFriendQueryInput() {
  lowercaseInput(el.friendQuery);
  clearTimeout(searchTimer);
  el.friendQuery.classList.remove("invalid");
  el.friendHint.classList.remove("error");
  el.friendHint.textContent = t("friends.addHint");
  const query = cleanQuery(el.friendQuery.value);
  if (query.length < 2 || !/^[A-Za-z0-9_]+$/.test(query)) {
    hideFriendSearch();
    return;
  }
  searchTimer = setTimeout(() => runFriendSearch(query), 280);
}
async function runFriendSearch(query) {
  const my = ++searchSeq;
  let list;
  try {
    list = await invoke("search_users", { query });
  } catch {
    list = null;
  }
  if (my !== searchSeq || cleanQuery(el.friendQuery.value) !== query) return;
  if (!Array.isArray(list)) {
    hideFriendSearch();
    return;
  }
  el.friendSearch.innerHTML = list.length
    ? list
        .map((u) => {
          const addable = u.relation === "none" || u.relation === "incoming";
          const tag = u.relation === "none" ? `<i class="fs-add">${ICONS.userPlus}</i>` : `<span class="tag">${esc(t("rel." + u.relation))}</span>`;
          return `<button type="button" class="fs-item" data-user="${esc(u.username)}"${addable ? "" : " disabled"}><canvas class="head" data-fhead="${esc(u.username)}" width="28" height="28" aria-hidden="true"></canvas><b>@${esc(u.username)}</b>${tag}</button>`;
        })
        .join("")
    : `<div class="fs-empty">${esc(t("friends.noResults"))}</div>`;
  paintHeads(el.friendSearch);
  el.friendSearch.hidden = false;
}
let sendingFriend = false;
export async function sendFriend(username) {
  // Enter у полі та клік по кнопці / підказці — лише один запит за раз.
  if (sendingFriend) return;
  if (!USER_RE.test(username)) {
    el.friendQuery.classList.add("invalid");
    el.friendHint.classList.add("error");
    el.friendHint.textContent = t("ob.userBad");
    el.friendQuery.focus();
    return;
  }
  hideFriendSearch();
  sendingFriend = true;
  setLoading(el.friendAdd, true);
  try {
    const result = await invoke("send_friend_request", { username });
    const key = { sent: "friends.sent", accepted: "friends.accepted", already_friends: "friends.already", already_sent: "friends.alreadySent" }[result?.status] || "friends.sent";
    setIsland("ok", t(key, { user: username }));
    el.friendQuery.value = "";
    await loadSocial({ quiet: true });
  } catch (error) {
    el.friendQuery.classList.add("invalid");
    el.friendHint.classList.add("error");
    el.friendHint.textContent = errHuman(error);
  } finally {
    sendingFriend = false;
    setLoading(el.friendAdd, false);
    el.friendAdd.disabled = !S.account?.synced;
  }
}
