import { invoke } from "./api.js";
import { $, el } from "./dom.js";
import { t } from "./i18n.js";
import { loadProject } from "./instances.js";
import { syncNavTips } from "./layout.js";
import { moveNavIndicator, switchTab } from "./render.js";
import { drawHead, loadNickHead } from "./skins.js";
import { S } from "./state.js";
import { toast } from "./toast.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ АДМІН-ПАНЕЛЬ ПРОЄКТУ ═══════════════════════════
 * Видимість збірок проєкту для кожного учасника (`access.rs`, RPC `admin_*` у docs/supabase_schema.sql).
 * Пункт меню бачить лише адмін активного проєкту; права перевіряє ще й база. */

const A = {
  /** Відповідь admin_get_project_panel: default_mode, default_allowed_packs, members. */
  panel: null,
  /** Для якого проєкту завантажено panel (інший проєкт — завантажуємо заново). */
  key: "",
  loading: false,
  error: "",
  /** Незбережені правила за замовчуванням. */
  mode: "blacklist",
  defaults: new Set(),
  dirty: false,
  savingDefaults: false,
  query: "",
  /** user_id учасників, для яких зараз іде збереження. */
  busy: new Set(),
  /** user_id, у якого відкрито меню дій. */
  menu: ""
};

const projectKey = () => (S.binding?.code || "").toLowerCase();
export const isProjectAdmin = () => Boolean(S.binding && S.view?.has_project && S.view.role === "admin");

/** Збірки проєкту (адмін бачить усі; власні збірки сюди не потрапляють). */
function projectPacks() {
  return (S.view?.instances || []).filter((i) => !i.custom).map((i) => ({ id: i.id, name: i.name || i.id }));
}

/** Пункт «Адмін-панель» у сайдбарі: повністю прихований (display: none), якщо гравець не адмін. */
export function syncAdminNav() {
  const nav = $("navAdmin");
  if (!nav) return;
  const on = isProjectAdmin();
  if (nav.hidden === !on) return;
  nav.hidden = !on;
  if (projectKey() !== A.key) resetPanel();
  syncNavTips();
  if (!on && S.tab === "admin") switchTab("home", false);
  else requestAnimationFrame(() => moveNavIndicator(el.nav.querySelector(".nav-item.on"), false));
}
function resetPanel() {
  A.panel = null;
  A.key = "";
  A.error = "";
  A.dirty = false;
  A.menu = "";
}

export function renderAdmin() {
  if (!isProjectAdmin()) return;
  if (projectKey() !== A.key) resetPanel();
  if (!A.panel && !A.loading && !A.error) loadPanel();
  paint();
}
async function loadPanel() {
  A.loading = true;
  A.error = "";
  paint();
  const key = projectKey();
  try {
    const panel = await invoke("admin_project_panel");
    if (key !== projectKey()) return;
    A.panel = panel;
    A.key = key;
    if (!A.dirty) {
      A.mode = panel.default_mode === "whitelist" ? "whitelist" : "blacklist";
      A.defaults = new Set(panel.default_allowed_packs || []);
    }
  } catch (error) {
    A.error = errText(error);
  } finally {
    A.loading = false;
    if (S.tab === "admin") paint();
  }
}

/* ─── що бачить учасник ─── */

/** Збережений режим проєкту (а не незбережена правка у верхньому блоці). */
const savedMode = () => (A.panel?.default_mode === "whitelist" ? "whitelist" : "blacklist");

function visibleFor(member) {
  const ids = projectPacks().map((p) => p.id);
  if (member.role === "admin") return new Set(ids);
  const whitelist = savedMode() === "whitelist";
  if (member.custom_override) {
    const allowed = member.allowed_packs || [];
    const denied = member.denied_packs || [];
    return new Set(ids.filter((id) => (whitelist ? allowed.includes(id) : !denied.includes(id))));
  }
  if (!whitelist) return new Set(ids);
  const defaults = A.panel?.default_allowed_packs || [];
  return new Set(ids.filter((id) => defaults.includes(id)));
}

/* ─── малювання ─── */

const CHECK = `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>`;

function chip(pack, on, attrs = "", disabled = false) {
  return `<button type="button" class="pack-chip${on ? " on" : ""}" data-pack="${esc(pack.id)}" aria-pressed="${on}"${disabled ? " disabled" : ""} ${attrs}><i class="pack-check">${CHECK}</i><span>${esc(pack.name)}</span></button>`;
}

function lastSeen(value) {
  const at = Date.parse(value || "");
  if (!Number.isFinite(at)) return "";
  const minutes = Math.max(0, Math.round((Date.now() - at) / 60000));
  if (minutes < 2) return t("admin.seenNow");
  if (minutes < 60) return t("admin.seenMin", { n: minutes });
  const hours = Math.round(minutes / 60);
  if (hours < 48) return t("admin.seenHours", { n: hours });
  return t("admin.seenDays", { n: Math.round(hours / 24) });
}

function memberCard(member, packs) {
  const id = member.user_id;
  const admin = member.role === "admin";
  const self = id === S.account?.account_id;
  const busy = A.busy.has(id);
  const visible = visibleFor(member);
  const access = admin ? t("admin.accessAll") : member.custom_override ? t("admin.accessCustom") : t("admin.accessDefault");
  const seen = lastSeen(member.last_seen);
  const chips = packs.length
    ? packs.map((p) => chip(p, visible.has(p.id), "", admin || busy)).join("")
    : `<span class="hint">${esc(t("admin.noPacks"))}</span>`;
  const menuOpen = A.menu === id;
  return `<div class="member${busy ? " saving" : ""}" data-user="${esc(id)}">
    <div class="member-top">
      <canvas class="head" data-fhead="${esc(member.username)}" data-fnick="${esc(member.avatar_skin || "")}" width="36" height="36" aria-hidden="true"></canvas>
      <div class="member-info">
        <div class="member-line"><b>@${esc(member.username)}</b>${self ? `<span class="tag">${esc(t("admin.you"))}</span>` : ""}
          <span class="tag${admin ? " ok" : ""}">${esc(t(admin ? "admin.roleAdmin" : "admin.roleMember"))}</span>
          <span class="tag${member.custom_override && !admin ? " upd" : ""}">${esc(access)}</span></div>
        ${seen ? `<small class="muted">${esc(seen)}</small>` : ""}
      </div>
      <div class="row-actions member-actions">
        ${admin ? "" : `<button class="btn btn-ghost btn-sm" type="button" data-act="all"${busy ? " disabled" : ""}>${esc(t("admin.allowAll"))}</button>
        <button class="btn btn-ghost btn-sm" type="button" data-act="none"${busy ? " disabled" : ""}>${esc(t("admin.denyAll"))}</button>
        <button class="btn btn-ghost btn-sm" type="button" data-act="reset"${busy || !member.custom_override ? " disabled" : ""}>${esc(t("admin.useDefault"))}</button>`}
        <button class="btn btn-ghost btn-sm member-more" type="button" data-act="menu" aria-expanded="${menuOpen}" aria-label="${esc(t("admin.actions"))}" title="${esc(t("admin.actions"))}">⋯</button>
      </div>
    </div>
    <div class="member-menu"${menuOpen ? "" : " hidden"}>
      <button class="btn btn-sm ${admin ? "btn-danger" : "btn-ghost"}" type="button" data-act="role"${busy ? " disabled" : ""}>${esc(t(admin ? "admin.revokeAdmin" : "admin.makeAdmin"))}</button>
    </div>
    <div class="pack-chips">${chips}</div>
    ${admin ? `<span class="hint">${esc(t("admin.adminSeesAll"))}</span>` : ""}
  </div>`;
}

function paint() {
  const root = $("adminWrap");
  if (!root || S.tab !== "admin") return;
  const state = $("adminState");
  const content = $("adminContent");
  const packs = projectPacks();
  if (!A.panel) {
    content.hidden = true;
    state.hidden = false;
    state.classList.toggle("form-error", Boolean(A.error));
    state.textContent = A.error ? A.error : t("admin.loading");
    return;
  }
  content.hidden = false;
  state.hidden = !A.error;
  state.classList.toggle("form-error", Boolean(A.error));
  state.textContent = A.error;

  // Верхній блок — правила за замовчуванням.
  for (const button of $("adminModes").querySelectorAll("[data-mode]")) {
    const on = button.dataset.mode === A.mode;
    button.classList.toggle("on", on);
    button.setAttribute("aria-checked", String(on));
  }
  const whitelist = A.mode === "whitelist";
  const defaults = $("adminDefaultPacks");
  defaults.classList.toggle("off", !whitelist);
  defaults.innerHTML = packs.length
    ? packs.map((p) => chip(p, !whitelist || A.defaults.has(p.id), "", !whitelist || A.savingDefaults)).join("")
    : `<span class="hint">${esc(t("admin.noPacks"))}</span>`;
  $("adminDefaultsHint").textContent = whitelist
    ? A.defaults.size
      ? t("admin.whitelistHint")
      : t("admin.whitelistEmpty")
    : t("admin.blacklistHint");
  $("adminDefaultsHint").classList.toggle("warn-text", whitelist && !A.defaults.size);
  const save = $("adminSaveDefaults");
  save.disabled = !A.dirty || A.savingDefaults;
  save.classList.toggle("loading", A.savingDefaults);

  // Нижній блок — учасники.
  const members = A.panel.members || [];
  const query = A.query.trim().replace(/^@/, "").toLowerCase();
  const shown = query ? members.filter((m) => String(m.username || "").toLowerCase().includes(query)) : members;
  $("adminCount").textContent = String(members.length);
  const list = $("adminMembers");
  list.innerHTML = shown.length
    ? shown.map((m) => memberCard(m, packs)).join("")
    : `<p class="hint">${esc(t(query ? "admin.noMatch" : "admin.noMembers"))}</p>`;
  paintHeads(list);
}

function paintHeads(root) {
  for (const canvas of root.querySelectorAll("canvas[data-fhead]")) {
    drawHead(canvas, null, canvas.dataset.fhead, 36);
    const nick = canvas.dataset.fnick;
    if (!nick) continue;
    loadNickHead(nick).then((head) => {
      if (head && canvas.isConnected && canvas.dataset.fnick === nick) drawHead(canvas, head, nick, 36);
    });
  }
}

/* ─── дії ─── */

const findMember = (id) => (A.panel?.members || []).find((m) => m.user_id === id);

function fail(error) {
  toast({ id: "admin", icon: "alert", tone: "warn", title: t("admin.title"), text: errText(error), timeout: 7000 });
}
function saved(text) {
  toast({ id: "admin", icon: "check", tone: "accent", title: t("admin.title"), text, timeout: 3500 });
}

async function saveDefaults() {
  if (A.savingDefaults) return;
  A.savingDefaults = true;
  paint();
  const packs = projectPacks()
    .map((p) => p.id)
    .filter((id) => A.defaults.has(id));
  try {
    const result = await invoke("admin_set_project_defaults", { mode: A.mode, packs });
    A.panel.default_mode = result?.default_mode || A.mode;
    A.panel.default_allowed_packs = result?.default_allowed_packs || packs;
    A.dirty = false;
    saved(t("admin.defaultsSaved"));
  } catch (error) {
    fail(error);
  } finally {
    A.savingDefaults = false;
    paint();
  }
}

/** Зберігає видимість учасника: `visible` — набір id збірок, які він бачитиме; null — «Як за замовчуванням». */
async function saveMember(member, visible) {
  const id = member.user_id;
  if (A.busy.has(id)) return;
  const before = { custom_override: member.custom_override, allowed_packs: member.allowed_packs, denied_packs: member.denied_packs };
  const ids = projectPacks().map((p) => p.id);
  const custom = visible !== null;
  const allowed = custom ? ids.filter((p) => visible.has(p)) : [];
  // Обидва списки узгоджені, тож права однакові і в whitelist, і в blacklist режимі проєкту.
  const denied = custom ? ids.filter((p) => !visible.has(p)) : [];
  // Миттєвий відгук: картка оновлюється одразу, а при помилці повертається назад.
  Object.assign(member, { custom_override: custom, allowed_packs: allowed, denied_packs: denied });
  A.busy.add(id);
  paint();
  try {
    const result = await invoke("admin_set_member_packs", { userId: id, customOverride: custom, allowed, denied });
    if (result) Object.assign(member, result);
    saved(t(custom ? "admin.memberSaved" : "admin.memberReset", { user: member.username }));
  } catch (error) {
    Object.assign(member, before);
    fail(error);
  } finally {
    A.busy.delete(id);
    paint();
  }
}

async function toggleRole(member) {
  const id = member.user_id;
  if (A.busy.has(id)) return;
  const role = member.role === "admin" ? "member" : "admin";
  A.busy.add(id);
  paint();
  try {
    await invoke("admin_set_member_role", { userId: id, role });
    member.role = role;
    A.menu = "";
    saved(t(role === "admin" ? "admin.madeAdmin" : "admin.revokedAdmin", { user: member.username }));
    // Зняв права з себе — панель зникає, а список збірок оновлюється вже з правами гравця.
    if (id === S.account?.account_id && role !== "admin") {
      if (S.view) S.view.role = "member";
      syncAdminNav();
      loadProject({ quiet: true });
    }
  } catch (error) {
    fail(error);
  } finally {
    A.busy.delete(id);
    paint();
  }
}

export function initAdmin() {
  $("adminModes").addEventListener("click", (event) => {
    const button = event.target.closest("[data-mode]");
    if (!button || button.dataset.mode === A.mode) return;
    A.mode = button.dataset.mode;
    A.dirty = true;
    paint();
  });
  $("adminDefaultPacks").addEventListener("click", (event) => {
    const button = event.target.closest("[data-pack]");
    if (!button || button.disabled || A.mode !== "whitelist") return;
    const id = button.dataset.pack;
    if (A.defaults.has(id)) A.defaults.delete(id);
    else A.defaults.add(id);
    A.dirty = true;
    paint();
  });
  $("adminSaveDefaults").addEventListener("click", saveDefaults);
  $("adminReload").addEventListener("click", () => {
    A.error = "";
    A.dirty = false;
    loadPanel();
  });
  $("adminSearch").addEventListener("input", (event) => {
    A.query = event.target.value;
    paint();
  });
  $("adminMembers").addEventListener("click", (event) => {
    const card = event.target.closest(".member");
    const member = card && findMember(card.dataset.user);
    if (!member) return;
    const pack = event.target.closest("[data-pack]");
    if (pack) {
      if (pack.disabled || member.role === "admin") return;
      const visible = visibleFor(member);
      if (visible.has(pack.dataset.pack)) visible.delete(pack.dataset.pack);
      else visible.add(pack.dataset.pack);
      saveMember(member, visible);
      return;
    }
    const act = event.target.closest("[data-act]")?.dataset.act;
    if (act === "all") saveMember(member, new Set(projectPacks().map((p) => p.id)));
    else if (act === "none") saveMember(member, new Set());
    else if (act === "reset") saveMember(member, null);
    else if (act === "role") toggleRole(member);
    else if (act === "menu") {
      A.menu = A.menu === member.user_id ? "" : member.user_id;
      paint();
    }
  });
}
