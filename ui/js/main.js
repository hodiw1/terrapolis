import { initAdmin } from "./admin.js";
import { RC, applyNet, closeAccountPop, onAccSegKey, onAccountPopClick, onDeleteAccount, onLogout, onRename, openAccountPop, setAccountPane, paintRecoveryCode, refreshNet, renderAccountCard, renderNet, renderPresenceDot, resetRecoveryCode, setInvisible } from "./account.js";
import { onDebug, onDelete, onForget, onImport, onPlay, onRepair, onRestore } from "./actions.js";
import { invoke, listen, once } from "./api.js";
import { initAppearance, loadAppearance } from "./appearance.js";
import { preloadSound, testSound } from "./audio.js";
import { initBackdrop } from "./backdrop.js";
import { modCategoryCache, onModpackProgress, openContentDialog } from "./catalog.js";
import { $, el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { renderAuthorBadge, renderHero, toggleAuthor } from "./hero.js";
import { applyI18n, setCurrentLang, t } from "./i18n.js";
import { setDiagnosticActions, showCrashDiagnosis, showDiagnosedError } from "./diagnostics.js";
import { availablePacks, loadProject, openFolder, openMenu, renderList, scheduleServerPing, selectInstance, stopServerPing } from "./instances.js";
import { closeIsland, setIsland, toggleIsland } from "./island.js";
import { initLayout, openCatalogPage } from "./layout.js";
import { openManageDialog } from "./manage.js";
import { closeMenu } from "./menu.js";
import { initNickPicker } from "./quick.js";
import { whenIdle } from "./motion.js";
import { OB, markPicked, onMigrate, onObSkip, onObStep1, onObTheme, onOnboardingSubmit, onProjectPick, onRecoverClick, setObStep, showApp, showMigration, showOnboarding, userState } from "./onboarding.js";
import { onStop, renderPlay } from "./play.js";
import { applyProfiles, nickState, onAddProfile, onProfileAction, pickSkin, renderProfiles } from "./profiles.js";
import { onLauncherStatus, setProgress, setStep } from "./progress.js";
import { onChangelogClick, onLeave, onSwitchProject, renderProject, setLoading } from "./project.js";
import { moveNavIndicator, setLang, switchTab, updateCalm } from "./render.js";
import { changeDataDir, initSettingsNav, onChangeDir, onDangerReset, onDangerUninstall, onDeleteAll, onPresetPick, onPresetReset, openPresetDialog, recommendedRam, renderCurseForge, renderDisk, renderPreset, renderRamHint, saveRam, saveSettingsPatch, setSounds } from "./settings.js";
import { syncSkinView } from "./skin3d.js";
import { forgetSkin, renderHeads } from "./skins.js";
import { cleanQuery, downloadFriendPack, hideFriendSearch, loadSocial, lowercaseInput, onFriendQueryInput, onFriendsClick, pauseSocial, renderFriends, sendFriend, syncFriendTicker } from "./social.js";
import { S, current, dormant, reduceMotion } from "./state.js";
import { toast } from "./toast.js";
import { hideTip } from "./tooltip.js";
import { closeModal, confirmDialog, copyText, setErrorDiagnoser, showError } from "./ui.js";
import { initTools, onExportChoose, openCoopWizard, openCreateChooser, openGpuDialog, openImportHub, openInspector, openModUpdates } from "./tools.js";
import { checkUpdate, checkWebview, onSync, onUpdateProgress, startUpdateInstall } from "./updates.js";
import { errText, esc, formatRam } from "./util.js";
import { openIconDialog, openVisibilityDialog } from "./visibility.js";
import { openVpnWindow } from "./vpn.js";

/* ═══════════════════════════ ПОВЕДІНКА ВІКНА ═══════════════════════════ */

/** Типи <input>, у яких немає тексту для вставки — там меню ПКМ не потрібне. */
const NON_TEXT_INPUTS = new Set(["range", "checkbox", "radio", "file", "button", "submit", "reset", "image", "color", "hidden"]);
/** Текстове поле, де гравцеві зручно вставити код проєкту чи нікнейм через ПКМ. */
function isTextField(node) {
  if (!(node instanceof Element)) return false;
  if (node.closest("textarea")) return true;
  const input = node.closest("input");
  return Boolean(input) && !NON_TEXT_INPUTS.has((input.getAttribute("type") || "text").toLowerCase());
}
// Лаунчер — десктопний застосунок, а не сторінка: стандартне меню WebView2 («Назад»,
// «Перезавантажити», «Перевірити елемент») не показуємо ніде, крім текстових полів.
document.addEventListener(
  "contextmenu",
  (event) => {
    if (!isTextField(event.target)) event.preventDefault();
  },
  { capture: true }
);
/* ═══════════════════════════ ПОДІЇ ═══════════════════════════ */

function registerListeners() {
  // Усі підписки — паралельно: кожна listen() — окремий виклик у Rust.
  const subscriptions = [];
  const subscribe = (name, handler) => subscriptions.push(listen(name, handler));
  subscribe("launcher-status", (event) => {
    if (S.busy || S.updating) setIsland("busy", String(event.payload));
    onLauncherStatus(String(event.payload));
  });
  subscribe("play-step", (event) => setStep(String(event.payload)));
  subscribe("sync-progress", (event) => {
    // Оновлення лаунчера показуємо у його сповіщенні, готову збірку — в «острові» й каталозі,
    // а не в панелі збірки.
    const stage = event.payload?.stage;
    if (stage === "launcher-update") onUpdateProgress(event.payload);
    else if (stage === "modpack") onModpackProgress(event.payload);
    else setProgress(event.payload);
  });
  subscribe("play-phase", (event) => {
    S.phase = String(event.payload);
    renderPlay();
  });
  subscribe("game-state", (event) => {
    const payload = event.payload;
    if (payload.state === "running") {
      S.running = payload.instance || S.activeId;
      setIsland("ok", t("status.gameRunning"), { sticky: true });
    } else {
      S.running = null;
      if (payload.crashed) {
        setIsland("error", t("crash.title"));
        showCrash(payload);
      } else setIsland("ok", t("status.gameClosed"));
    }
    updateCalm();
    renderList();
    renderPlay();
    if (S.tab === "settings") renderDisk();
    renderPresenceDot();
    // Відкрите вікно керування збіркою оновлює кнопки «Зайти» / «Очистити».
    document.dispatchEvent(new Event("game:state"));
    if (S.tab === "profiles") renderAccountCard();
  });
  // Режим сну під час гри (Rust згортає вікно й приховує WebView2) і пробудження.
  subscribe("launcher-sleep", (event) => {
    S.asleep = Boolean(event.payload);
    onVisibility();
  });
  // Заміну коду відновлення, яка чекала на мережу, завершено у фоні.
  subscribe("recovery-rotated", (event) => {
    S.account = event.payload;
    resetRecoveryCode();
    toast({ icon: "key", title: t("ob.codeRotatedLater"), timeout: 12000 });
    if (S.tab === "profiles") renderAccountCard();
  });
  // Акаунт змінився у фоні: офлайн-створений @username зареєстровано або він виявився зайнятим.
  subscribe("account-changed", (event) => {
    S.account = event.payload;
    renderHeads();
    renderAuthorBadge(current());
    if (S.tab === "profiles") renderAccountCard();
    if (S.account?.needs_username && !el.app.hidden) showMigration();
    else if (!el.app.hidden) loadSocial({ quiet: true });
  });
  // Онлайн / офлайн (фонова перевірка мережі в Rust): офлайн збірки проєкту недоступні.
  subscribe("network-status", (event) => applyNet(Boolean(event.payload?.online)));
  subscribe("cloud-status", (event) => {
    const online = Boolean(event.payload?.online);
    const changed = S.cloudOnline !== online;
    S.cloudOnline = online;
    renderPresenceDot();
    if (S.tab === "profiles") renderAccountCard();
    if (S.tab === "friends") renderFriends();
    if (changed && online && !el.app.hidden) loadSocial({ quiet: true });
  });
  return Promise.all(subscriptions);
}
function showCrash(payload) {
  showCrashDiagnosis(payload);
}
/** Дії вікна діагностики: «Полагодити», ОЗП з рекомендованим значенням, папка даних, папка збірки. */
function registerDiagnostics() {
  setDiagnosticActions({
    repair: (id) => onRepair(id),
    folder: (id) => openFolder(id),
    settings: () => switchTab("settings"),
    ram: (mb) => {
      switchTab("settings");
      if (!mb) return;
      const value = Math.min(Math.max(mb, Number(el.ram.min)), Number(el.ram.max));
      el.ram.value = String(value);
      renderRamHint();
      saveRam();
      toast({ icon: "check", title: t("diag.ramSet", { ram: formatRam(value) }), timeout: 6000 });
      el.ram.scrollIntoView?.({ block: "center", behavior: reduceMotion.matches ? "auto" : "smooth" });
    }
  });
  setErrorDiagnoser(showDiagnosedError);
}
function bindEvents() {
  el.topSync.addEventListener("click", onSync);
  document.addEventListener("click", (event) => {
    const goto = event.target.closest("[data-goto]");
    if (goto && !el.app.hidden) {
      switchTab(goto.dataset.goto);
      return;
    }
    const tab = event.target.closest("[data-tab]");
    if (tab) {
      if (tab.dataset.tab === "catalog") openCatalogPage();
      else switchTab(tab.dataset.tab);
      return;
    }
    if (!event.target.closest("#instMenu, #heroMenu, [data-more]")) closeMenu();
    if (!el.accountPop.hidden && !event.target.closest("#accountPop") && !event.target.closest("#topProfile")) closeAccountPop();
    if (!el.friendSearch.hidden && !event.target.closest("#friendSearch") && !event.target.closest("#friendForm")) hideFriendSearch();
  });
  // У фазі перехоплення: картка згортається й тоді, коли кнопка сама обробляє свій клік.
  document.addEventListener("pointerdown", (event) => event.target.closest("#islandWrap") || closeIsland(), true);

  el.island.addEventListener("click", toggleIsland);
  el.obSoundTest.addEventListener("click", testSound);
  el.soundTest.addEventListener("click", testSound);
  el.obSound.addEventListener("change", () => setSounds(el.obSound.checked));
  el.soundToggle.addEventListener("change", () => setSounds(el.soundToggle.checked));
  el.sponsorLink.addEventListener("click", () => once("sponsor", () => invoke("open_sponsor").catch((error) => setIsland("error", errText(error)))));

  el.instList.addEventListener("click", (event) => {
    const more = event.target.closest("[data-more]");
    if (more) {
      event.stopPropagation();
      openMenu(more, more.dataset.more);
      return;
    }
    const get = event.target.closest('[data-act="get-pack"]');
    if (get) {
      const pack = availablePacks().find((p) => p.id === get.closest("[data-avail]")?.dataset.avail);
      if (pack) downloadFriendPack(pack.id, pack.name, pack.owner, get);
      return;
    }
    if (event.target.closest('[data-act="reload"]')) {
      loadProject();
      return;
    }
    if (event.target.closest('[data-act="create"]')) {
      openCreateChooser();
      return;
    }
    if (event.target.closest('[data-act="import-new"]')) {
      openImportHub();
      return;
    }
    if (event.target.closest('[data-act="modpacks"]')) {
      openContentDialog("", "modpack");
      return;
    }
    const card = event.target.closest(".inst-card");
    if (card) selectInstance(card.dataset.id);
  });

  // Правий клік по картці — те саме меню, що й ⋮.
  el.instList.addEventListener("contextmenu", (event) => {
    const card = event.target.closest(".inst-card");
    if (card) openMenu(card, card.dataset.id, { x: event.clientX, y: event.clientY });
  });
  $("packAdd").addEventListener("click", openCreateChooser);

  el.instList.addEventListener("keydown", (event) => {
    const card = event.target.closest(".inst-card");
    if (!card) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      selectInstance(card.dataset.id);
    } else if (/^Arrow(Up|Down|Left|Right)$/.test(event.key)) {
      // Список вертикальний у «Класиці» й горизонтальний у «Переоформленому» — працюють обидві пари.
      event.preventDefault();
      // Картки, приховані фільтром рейки, стрілки минають.
      const cards = [...el.instList.querySelectorAll(".inst-card")].filter((node) => node.offsetParent);
      const index = cards.indexOf(card) + (/Down|Right/.test(event.key) ? 1 : -1);
      cards[index]?.focus();
    }
  });

  el.instMenu.addEventListener("click", (event) => {
    const button = event.target.closest("[data-act]");
    if (!button || button.disabled) return;
    const id = S.menuFor;
    closeMenu();
    const act = button.dataset.act;
    if (act === "folder") openFolder(id);
    else if (act === "mods") openContentDialog(id);
    else if (act === "repair") onRepair(id);
    else if (act === "debug") onDebug(id);
    else if (act === "restore") onRestore(id);
    else if (act === "import") onImport(id);
    else if (act === "visibility") openVisibilityDialog(id);
    else if (act === "icon") openIconDialog(id);
    else if (act === "author") toggleAuthor(id);
    else if (act === "export") onExportChoose(id);
    else if (act === "inspect") openInspector(id);
    else if (act === "updates") openModUpdates(id);
    else if (act === "coop") openCoopWizard(id);
    else if (act === "gpu") openGpuDialog(id);
    else if (act === "graphics") openPresetDialog(id);
    else if (act === "manage") openManageDialog(id, "servers");
    else if (act === "console") openManageDialog(id, "console");
    else if (act === "forget") onForget(id);
    else if (act === "delete") onDelete(id);
  });

  el.play.addEventListener("click", () => S.running || onPlay());
  el.stopBtn.addEventListener("click", onStop);
  el.repairBtn.addEventListener("click", () => onRepair());
  $("badgeModified").addEventListener("click", () => onRestore());
  el.modsBtn.addEventListener("click", () => openContentDialog());
  el.coopBtn.addEventListener("click", () => openCoopWizard(S.activeId));
  $("vpnBtn").addEventListener("click", () => openVpnWindow(current(), { onPlay: () => onPlay({ vpnChecked: true }) }));
  initTools();
  initNickPicker();
  initAdmin();
  $("manageBtn").addEventListener("click", () => openManageDialog(S.activeId, "servers"));
  $("consoleBtn").addEventListener("click", () => openManageDialog(S.activeId, "console"));
  el.folderBtn.addEventListener("click", () => openFolder());
  el.importBtn.addEventListener("click", () => onImport(S.activeId));
  el.deleteBtn.addEventListener("click", () => onDelete(S.activeId));

  el.obStep1.addEventListener("submit", onObStep1);
  el.obThemes.addEventListener("click", onObTheme);
  el.obBack.addEventListener("click", () => !OB.busy && setObStep(1));
  el.obSkip.addEventListener("click", onObSkip);
  el.obForm.addEventListener("submit", onOnboardingSubmit);
  el.obCode.addEventListener("input", () => {
    el.obCode.classList.remove("invalid");
    el.obError.hidden = true;
    if (el.obCode.value.trim() && S.pickedProject) {
      S.pickedProject = "";
      markPicked();
    }
  });
  el.obProjects.addEventListener("click", (event) => {
    el.obError.hidden = true;
    onProjectPick(event, el.obCode);
  });
  el.projPicker.addEventListener("click", (event) => {
    el.switchError.hidden = true;
    onProjectPick(event, el.switchCode);
  });
  el.obNick.addEventListener("input", () => {
    el.obError1.hidden = true;
    OB.nickTouched = el.obNick.value.trim().length > 0;
    nickState(el.obNick, el.obNickHint, "ob.nickHint");
  });
  // Перший ігровий нік за замовчуванням збігається з @username (поки гравець не змінив його сам).
  el.obUser.addEventListener("input", () => {
    // Ігровий нік може мати великі літери — беремо його з того, що набрано, до автозаміни.
    const typed = el.obUser.value;
    lowercaseInput(el.obUser);
    el.obError1.hidden = true;
    userState(el.obUser, el.obUserHint, "ob.userHint");
    if (!OB.nickTouched) {
      el.obNick.value = typed.trim().replace(/^@/, "").slice(0, 16);
      nickState(el.obNick, el.obNickHint, "ob.nickHint");
    }
  });
  el.obMigrate.addEventListener("submit", onMigrate);
  el.migUser.addEventListener("input", () => {
    lowercaseInput(el.migUser);
    el.migError.hidden = true;
    userState(el.migUser, el.migHint, "mig.hint");
  });

  el.topProfile.addEventListener("click", (event) => {
    event.stopPropagation();
    openAccountPop();
  });
  el.accountPop.addEventListener("click", onAccountPopClick);
  el.acInvisible.addEventListener("change", (event) => setInvisible(event.target.checked));
  // Windows повідомила про зміну мережі — перевіряємо одразу, не чекаючи фонового циклу.
  window.addEventListener("online", () => refreshNet(true));
  window.addEventListener("offline", () => refreshNet(true));
  el.logoutBtn.addEventListener("click", onLogout);
  // Вкладка «Акаунт»: підрозділи «Нікнейми та скіни» / «Керування акаунтом».
  el.accSeg.addEventListener("click", (event) => {
    const button = event.target.closest("[data-acc]");
    if (button) setAccountPane(button.dataset.acc);
  });
  el.accSeg.addEventListener("keydown", onAccSegKey);
  el.renameForm.addEventListener("submit", onRename);
  el.renameInput.addEventListener("input", () => {
    const clean = el.renameInput.value.toLowerCase().replace(/[^a-z0-9_@]/g, "");
    if (clean !== el.renameInput.value) el.renameInput.value = clean;
    el.renameHint.classList.remove("error");
  });
  el.deleteAccountBtn.addEventListener("click", onDeleteAccount);
  // Довгий статус на головній кнопці обрізається трикрапкою (панель дій — в один рядок):
  // повний текст показуємо в підказці, лише коли його справді обрізано.
  el.play.addEventListener("pointerover", () => {
    const cut = [el.playLabel, el.playSub].some((node) => node.textContent && node.scrollWidth > node.clientWidth + 1);
    const text = [el.playLabel.textContent, el.playSub.textContent].filter(Boolean).join(" · ");
    if (cut) el.play.dataset.tip = text;
    else delete el.play.dataset.tip;
  });
  el.obRecoverBtn.addEventListener("click", onRecoverClick);
  el.acCodeShow.addEventListener("click", () => {
    RC.shown = !RC.shown;
    paintRecoveryCode();
  });
  el.acCodeCopy.addEventListener("click", async () => {
    if (!RC.code) return;
    if (await copyText(RC.code)) toast({ icon: "key", title: t("account.recoveryCopied"), timeout: 5000 });
  });
  // «Згенерувати новий»: новий токен у Supabase і config.json, старий код більше не працює.
  el.acCodeNew.addEventListener("click", async () => {
    if (RC.rotating) return;
    const ok = await confirmDialog({ icon: "key", title: t("account.recoveryNewTitle"), html: esc(t("account.recoveryNewText")), ok: t("account.recoveryNew") });
    if (!ok) return;
    RC.rotating = true;
    paintRecoveryCode();
    try {
      RC.code = await invoke("regenerate_recovery_code");
      RC.seq++;
      RC.shown = true;
      toast({ icon: "key", title: t("account.recoveryNewDone"), timeout: 7000 });
    } catch (error) {
      showError(error);
    } finally {
      RC.rotating = false;
      paintRecoveryCode();
    }
  });
  el.friendForm.addEventListener("submit", (event) => {
    event.preventDefault();
    sendFriend(cleanQuery(el.friendQuery.value));
  });
  el.friendQuery.addEventListener("input", onFriendQueryInput);
  el.friendQuery.addEventListener("focus", onFriendQueryInput);
  el.friendSearch.addEventListener("click", (event) => {
    const item = event.target.closest("[data-user]");
    if (item && !item.disabled) sendFriend(item.dataset.user);
  });
  document.querySelector('[data-view="friends"]').addEventListener("click", onFriendsClick);
  el.obLang.addEventListener("click", (event) => {
    const button = event.target.closest("[data-lang]");
    if (button) setLang(button.dataset.lang);
  });

  el.addProfileForm.addEventListener("submit", onAddProfile);
  el.newNick.addEventListener("input", () => nickState(el.newNick, el.newNickHint, "profiles.nickRule"));
  el.profileList.addEventListener("click", (event) => {
    const row = event.target.closest(".profile-row");
    if (!row) return;
    const action = event.target.closest("[data-act]")?.dataset.act;
    onProfileAction(row, action);
  });
  el.profileList.addEventListener("keydown", (event) => {
    const row = event.target.closest(".profile-row");
    if (row && event.target === row && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      onProfileAction(row, "select");
    }
  });
  el.skinUpload.addEventListener("click", () => S.activeProfile && pickSkin(S.activeProfile));
  el.skinReset.addEventListener("click", async () => {
    const id = S.activeProfile;
    if (!id) return;
    try {
      forgetSkin(id);
      applyProfiles(await invoke("clear_skin", { profileId: id }));
      renderProfiles();
    } catch (error) {
      setIsland("error", errText(error));
    }
  });
  el.switchForm.addEventListener("submit", onSwitchProject);
  el.switchCode.addEventListener("input", () => {
    el.switchCode.classList.remove("invalid");
    el.switchError.hidden = true;
    if (el.switchCode.value.trim() && S.pickedProject) {
      S.pickedProject = "";
      markPicked();
    }
  });
  el.leaveBtn.addEventListener("click", onLeave);
  el.clWrap.addEventListener("click", onChangelogClick);
  el.projRefresh.addEventListener("click", async () => {
    setLoading(el.projRefresh, true);
    await loadProject();
    renderProject();
    setLoading(el.projRefresh, false);
  });

  el.ram.addEventListener("input", renderRamHint);
  el.ram.addEventListener("change", saveRam);
  el.ramRecommended.addEventListener("click", () => {
    el.ram.value = String(recommendedRam());
    renderRamHint();
    saveRam();
  });
  // Пресет графіки зберігається для збірки, обраної в картці, одразу при кліку.
  el.presetSeg.addEventListener("click", (event) => {
    const button = event.target.closest("[data-preset]");
    if (button && !button.disabled) onPresetPick(button.dataset.preset);
  });
  $("presetReset").addEventListener("click", onPresetReset);
  document.addEventListener("game:state", () => {
    if (S.tab === "settings") renderPreset();
  });
  el.uiLangSeg.addEventListener("click", (event) => {
    const button = event.target.closest("[data-lang]");
    if (button) setLang(button.dataset.lang);
  });
  el.autoUpdate.addEventListener("change", async () => {
    const on = el.autoUpdate.checked;
    try {
      await saveSettingsPatch({ auto_update_launcher: on });
      setIsland("ok", t(on ? "update.autoOn" : "update.autoOff"));
      // Увімкнули автооновлення, а нова версія вже відома — ставимо її одразу.
      if (on && S.update?.available && !S.busy && !S.running) startUpdateInstall();
    } catch (error) {
      el.autoUpdate.checked = !on;
      setIsland("error", errText(error));
    }
  });
  // Оптимізація скінів (конфіг CustomSkinLoader), кнопка «Консоль гри» на головному екрані
  // і LAN без ліцензії (вбудований Java-агент для «Відкрити для мережі»).
  for (const [inputId, key, on, off] of [
    ["skinOpt", "skin_optimization", "set.skinOptOn", "set.skinOptOff"],
    ["showConsole", "show_console", "set.consoleOn", "set.consoleOff"],
    ["offlineLan", "allow_offline_lan", "set.offlineLanOn", "set.offlineLanOff"]
  ]) {
    $(inputId).addEventListener("change", async (event) => {
      const value = event.target.checked;
      try {
        await saveSettingsPatch({ [key]: value });
        setIsland("ok", t(value ? on : off));
        renderHero();
      } catch (error) {
        event.target.checked = !value;
        setIsland("error", errText(error));
      }
    });
  }
  document.addEventListener("settings:refresh", () => {
    $("skinOpt").checked = S.settings?.skin_optimization !== false;
    $("showConsole").checked = Boolean(S.settings?.show_console);
    $("offlineLan").checked = S.settings?.allow_offline_lan !== false;
  });
  el.autoLaunch.addEventListener("change", async () => {
    const on = el.autoLaunch.checked;
    try {
      await saveSettingsPatch({ auto_launch_after_install: on });
      setIsland("ok", t(on ? "settings.autoLaunchOn" : "settings.autoLaunchOff"));
    } catch (error) {
      el.autoLaunch.checked = !on;
      setIsland("error", errText(error));
    }
  });
  initSettingsNav();
  initAppearance();
  initLayout();
  initBackdrop();
  el.checkUpdateBtn.addEventListener("click", async () => {
    setLoading(el.checkUpdateBtn, true);
    S.updateDismissed = false;
    await checkUpdate({ manual: true });
    setLoading(el.checkUpdateBtn, false);
  });
  el.cfForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const key = el.cfKey.value.trim();
    if (!key) {
      el.cfKey.classList.add("invalid");
      el.cfKey.focus();
      return;
    }
    try {
      await saveSettingsPatch({ curseforge_api_key: key });
      el.cfKey.value = "";
      el.cfKey.classList.remove("invalid");
      modCategoryCache.delete("curseforge");
      renderCurseForge();
      setIsland("ok", t("settings.cfSaved"));
    } catch (error) {
      el.cfKey.classList.add("invalid");
      setIsland("error", errText(error));
    }
  });
  el.cfKey.addEventListener("input", () => el.cfKey.classList.remove("invalid"));
  el.cfClear.addEventListener("click", async () => {
    try {
      await saveSettingsPatch({ curseforge_api_key: "" });
      modCategoryCache.delete("curseforge");
      renderCurseForge();
      setIsland("ok", t("settings.cfCleared"));
    } catch (error) {
      setIsland("error", errText(error));
    }
  });
  el.changeDir.addEventListener("click", onChangeDir);
  el.openDir.addEventListener("click", () => invoke("open_data_folder").catch((e) => setIsland("error", errText(e))));
  el.resetDir.addEventListener("click", () => changeDataDir(S.settings.default_data_dir));
  el.diskList.addEventListener("click", (event) => {
    const row = event.target.closest("[data-disk]");
    const action = event.target.closest("[data-act]")?.dataset.act;
    if (!row || !action) return;
    if (action === "delete") onDelete(row.dataset.disk);
    else if (action === "folder") openFolder(row.dataset.disk);
  });
  el.deleteAll.addEventListener("click", onDeleteAll);
  el.dzReset.addEventListener("click", onDangerReset);
  el.dzUninstall.addEventListener("click", onDangerUninstall);

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (Dropdown.current) Dropdown.closeAll();
    else if (!el.modal.hidden) closeModal(null);
    else if (closeIsland()) el.island.focus();
    else if (!el.accountPop.hidden) {
      closeAccountPop();
      el.topProfile.focus();
    } else if (!el.friendSearch.hidden) hideFriendSearch();
    else closeMenu();
  });
  window.addEventListener("resize", () => {
    closeMenu();
    closeAccountPop();
    Dropdown.closeAll();
    hideTip();
    const active = el.nav.querySelector(".nav-item.on");
    requestAnimationFrame(() => moveNavIndicator(active, false));
  });
  el.instList.addEventListener("scroll", closeMenu, { passive: true });
  document.addEventListener("visibilitychange", onVisibility);
}
/** Приховане вікно або режим сну: жодних таймерів, анімацій, WebGL і фонових запитів;
 *  після повернення — усе відновлюється одразу, зі свіжими даними. */
let wasDormant = false;
function onVisibility() {
  const asleep = dormant();
  updateCalm();
  syncFriendTicker();
  syncSkinView();
  if (asleep === wasDormant) return;
  wasDormant = asleep;
  if (asleep) {
    Dropdown.closeAll();
    hideTip();
    stopServerPing();
    pauseSocial();
    return;
  }
  if (el.app.hidden) return;
  if (S.tab === "home") scheduleServerPing(true);
  loadSocial({ quiet: true });
}
async function init() {
  bindEvents();
  registerDiagnostics();
  // До першого кадру — лише локальне й паралельно: підписки на події, config.json і список
  // збірок із диска. Мережа (GitHub, Supabase, пінг серверів) працює вже після показу вікна.
  const [listeners, infoResult, cachedResult] = await Promise.allSettled([registerListeners(), invoke("get_init_info"), invoke("load_project_cached")]);
  if (infoResult.status === "rejected") throw infoResult.reason;
  if (listeners.status === "rejected") console.error(listeners.reason);
  const info = infoResult.value;
  const cached = cachedResult.status === "fulfilled" ? cachedResult.value : null;
  S.launcherVersion = info.launcher_version;
  S.totalRam = info.total_ram_mb;
  S.maxRam = info.max_ram_mb;
  S.settings = info.settings;
  S.profiles = info.profiles;
  S.activeProfile = info.active_profile;
  S.binding = info.project;
  S.activeId = info.active_instance;
  S.running = info.game_running;
  S.account = info.account;
  setCurrentLang(info.settings.ui_lang);
  loadAppearance();

  el.ram.min = "1024";
  el.ram.max = String(Math.max(1280, info.max_ram_mb));
  el.ram.step = "256";
  el.ram.value = String(info.settings.ram_mb);
  applyI18n();
  renderNet();
  updateCalm();
  // Шаблони дзеркал — щоб фони й іконки збірок вантажились і тоді, коли GitHub заблоковано.
  invoke("mirrors_info")
    .then((mirrors) => {
      S.mirrors = mirrors;
    })
    .catch(() => {});

  // Новий гравець — повний майстер; гравець v0.4.0 (є ніки, немає @username) — лише вікно
  // вибору @username, після якого одразу звичний інтерфейс з усіма збірками й ніками.
  if (!info.onboarded) showOnboarding();
  else if (info.account?.needs_username) showMigration();
  else showApp(cached);
  // Далі — фон: нічого з цього інтерфейс не чекає.
  refreshNet(false);
  checkUpdate();
  checkWebview();
  // Звук — у вільну хвилинку. WebGL-персонажа тут не «прогріваємо»: створення контексту —
  // одна неподільна задача, яка заморозила б уже відкритий інтерфейс; він з'являється лише
  // коли гравець відкриє «Акаунт».
  whenIdle(preloadSound);
}
init().catch((error) => {
  el.boot.classList.add("gone");
  el.app.hidden = false;
  setIsland("error", errText(error));
});
