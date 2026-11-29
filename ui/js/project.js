import { invoke } from "./api.js";
import { initial, paintAvatar, projectIcons } from "./assets.js";
import { el } from "./dom.js";
import { lang, plural, t } from "./i18n.js";
import { loadProject, renderTop } from "./instances.js";
import { setIsland } from "./island.js";
import { renderMarkdown } from "./markdown.js";
import { settled } from "./motion.js";
import { loadProjectList, renderProjectList } from "./onboarding.js";
import { S } from "./state.js";
import { confirmDialog, errHuman, openModal, showError } from "./ui.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ ПРОЄКТ ═══════════════════════════ */

export function renderProject() {
  const linked = Boolean(S.binding);
  el.leaveCard.hidden = !linked;
  el.projRefresh.hidden = !linked;
  el.projMeta.hidden = !linked;
  el.projPicker.hidden = linked;
  el.switchTitle.dataset.i18n = linked ? "project.switchTitle" : "project.connectTitle";
  el.switchTitle.textContent = t(el.switchTitle.dataset.i18n);
  el.switchHint.dataset.i18n = linked ? "project.switchHint" : "project.connectHint";
  el.switchHint.textContent = t(el.switchHint.dataset.i18n);
  if (!linked) {
    // Без проєкту: пояснення + список публічних проєктів і поле для коду / owner/repo.
    el.projName.textContent = t("project.none");
    el.projState.textContent = t("project.noneSub");
    paintAvatar(el.projBrand, "T", []);
    if (!S.projectList) loadProjectList();
    else renderProjectList();
    return;
  }
  const name = S.view?.name || S.binding?.name || "—";
  el.projName.textContent = name;
  paintAvatar(el.projBrand, initial(name), projectIcons());
  el.projCode.textContent = S.binding?.code || "—";
  el.projCount.textContent = S.view ? plural(S.view.instances.filter((i) => !i.custom).length, "plural.packs") : "";
  el.projState.textContent = S.view ? (S.view.offline ? t("project.offline") : t("project.online")) : S.viewError || "";
}
export function setLoading(button, on) {
  button.classList.toggle("loading", on);
  button.disabled = on;
}
let changelogToken = 0;
export function changelogDate(iso) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString(lang === "en" ? "en-GB" : "uk-UA", { day: "2-digit", month: "short", year: "numeric" });
}
const CL_ICONS = {
  github: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 4h6v6M20 4l-9 9M19 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h4"/></svg>',
  expand: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/></svg>'
};
function changelogButton(action, label) {
  return `<button class="cl-btn" type="button" data-cl="${action}" title="${esc(label)}" aria-label="${esc(label)}">${CL_ICONS[action]}</button>`;
}
function changelogTag(item) {
  return `${item.kind === "release" ? t("cl.release") : t("cl.commit")} · ${item.tag}`;
}
function changelogMeta(item) {
  return [changelogDate(item.date), item.author].filter(Boolean).join(" · ");
}
function changelogItem(item, column, index) {
  const release = item.kind === "release";
  const body = item.body ? `<div class="cl-body">${esc(item.body)}</div>` : "";
  return `<article class="cl-item${release ? " release" : ""}" data-index="${index}"><div class="cl-top"><span class="cl-tag">${esc(changelogTag(item))}</span><span class="cl-date">${esc(changelogMeta(item))}</span></div><div class="cl-title">${esc(item.title)}</div>${body}<div class="cl-actions">${changelogButton("expand", t("cl.read"))}${changelogButton("github", t("cl.github"))}</div></article>`;
}
function changelogColumn(key, label, column) {
  let body;
  if (column.error) body = `<div class="cl-state">${esc(column.error)}</div>`;
  else if (!column.repo) body = `<div class="cl-state">${esc(t("cl.noRepo"))}</div>`;
  else if (!column.items.length) body = `<div class="cl-state">${esc(t("cl.empty"))}</div>`;
  else body = column.items.map((item, index) => changelogItem(item, key, index)).join("");
  const link = column.repo ? changelogButton("github", t("cl.github")) : "";
  return `<section class="cl-col glass" data-column="${key}"><header><div class="cl-head"><small>${esc(label)}</small><h4 class="mono selectable" title="${esc(column.repo)}">${esc(column.repo || "—")}</h4></div>${link}</header><div class="cl-list">${body}</div></section>`;
}
export function paintChangelog() {
  const data = S.changelog;
  if (!data) return;
  el.clWrap.innerHTML = `<div class="cl-grid">${changelogColumn("launcher", t("cl.launcher"), data.launcher)}${changelogColumn("project", t("cl.project"), data.project)}</div>`;
}
export async function loadChangelog() {
  const token = ++changelogToken;
  // Записи іншого проєкту не показуємо, поки вантажаться нові.
  const key = S.binding?.index_url || "";
  if (S.changelogKey !== key) S.changelog = null;
  S.changelogKey = key;
  if (S.changelog) paintChangelog();
  else el.clWrap.innerHTML = `<div class="cl-state">${esc(t("cl.loading"))}</div>`;
  try {
    const data = await invoke("load_changelog");
    await settled();
    if (token !== changelogToken) return;
    S.changelog = data;
    paintChangelog();
  } catch (error) {
    if (token === changelogToken) el.clWrap.innerHTML = `<div class="cl-state">${esc(errText(error))}</div>`;
  }
}
function openOnGithub(repo, item) {
  invoke("open_github", { repo, kind: item?.kind || "", tag: item?.tag || "" }).catch((e) => setIsland("error", errText(e)));
}
function openChangeItem(repo, item) {
  const meta = [changelogTag(item), changelogMeta(item)].filter(Boolean).join(" · ");
  openModal({
    title: item.title,
    html: `<p class="cl-meta">${esc(repo)}<br>${esc(meta)}</p><div class="md cl-full selectable">${item.body ? renderMarkdown(item.body) : `<p>${esc(t("cl.noBody"))}</p>`}</div>`,
    wide: true,
    buttons: [
      { id: "github", label: t("cl.github"), kind: "ghost", left: true, onClick: () => (openOnGithub(repo, item), false) },
      { id: "close", label: t("common.close"), kind: "primary" }
    ]
  });
}
export function onChangelogClick(event) {
  const holder = event.target.closest("[data-column]");
  if (!holder || !S.changelog) return;
  const column = S.changelog[holder.dataset.column];
  const itemEl = event.target.closest(".cl-item");
  const item = itemEl ? column.items[Number(itemEl.dataset.index)] : null;
  const action = event.target.closest("[data-cl]")?.dataset.cl;
  if (action === "github") openOnGithub(column.repo, item);
  else if (item) openChangeItem(column.repo, item);
}
export async function onSwitchProject(event) {
  event.preventDefault();
  if (el.switchSubmit.disabled) return;
  const code = el.switchCode.value.trim() || (S.binding ? "" : S.pickedProject);
  el.switchError.hidden = true;
  if (!code) {
    el.switchCode.classList.add("invalid");
    el.switchCode.focus();
    return;
  }
  setLoading(el.switchSubmit, true);
  try {
    S.binding = await invoke("connect_project", { code });
    el.switchCode.value = "";
    S.pickedProject = "";
    S.changelog = null;
    await loadProject();
    renderProject();
    setIsland("ok", t("project.switched", { name: S.binding.name || code }));
  } catch (error) {
    el.switchError.textContent = errHuman(error);
    el.switchError.hidden = false;
  } finally {
    setLoading(el.switchSubmit, false);
  }
}
export async function onLeave() {
  const name = S.view?.name || S.binding?.name || S.binding?.code || "";
  const ok = await confirmDialog({ icon: "logout", tone: "warn", title: t("project.leaveConfirm", { name }), html: t("project.leaveText"), ok: t("project.leave"), danger: true });
  if (!ok) return;
  try {
    await invoke("leave_project");
    // Лаунчер лишається відкритим: без проєкту показуються власні збірки.
    S.binding = null;
    S.changelog = null;
    S.pickedProject = "";
    await loadProject();
    renderTop();
    renderProject();
    setIsland("ok", t("project.left"));
  } catch (error) {
    showError(error);
  }
}
