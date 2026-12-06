import { el } from "./dom.js";
import { settled } from "./motion.js";
import { S, dormant, reduceMotion } from "./state.js";

/* ═══════════════════════════ КАРТИНКИ З РЕПОЗИТОРІЮ ═══════════════════════════ */

// Знайдену адресу пам'ятаємо між запусками (localStorage), а самі файли лежать у HTTP-кеші
// WebView. Декодовані бітмапи НЕ тримаємо: assetReady — лише перелік уже перевірених адрес,
// тож Chromium може вивантажити з ОЗП усе, чого зараз немає на екрані.
const ASSET_TTL = 6 * 60 * 60 * 1000;
const ASSET_MISS_TTL = 30 * 60 * 1000;
const assetJobs = new Map();
const assetResolved = new Map();
const assetReady = new Set();
export function storageGet(key) {
  try {
    return JSON.parse(localStorage.getItem(key) || "null");
  } catch {
    return null;
  }
}
export function storageSet(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    /* сховище недоступне — працюємо без нього */
  }
}
function loadImage(url) {
  if (assetReady.has(url)) return Promise.resolve(true);
  return new Promise((resolve) => {
    const image = new Image();
    image.decoding = "async";
    image.onload = () => {
      const done = () => {
        assetReady.add(url);
        // Посилання на Image не зберігаємо — декодований кадр звільниться разом із ним.
        image.onload = image.onerror = null;
        image.src = "";
        resolve(true);
      };
      image.decode().then(done, done);
    };
    image.onerror = () => resolve(false);
    image.src = url;
  });
}
function assetList(candidates) {
  return candidates.filter((url) => typeof url === "string" && url.startsWith("https://"));
}
function assetKey(candidates) {
  return assetList(candidates).join("|");
}
const RAW_RE = /^https:\/\/raw\.githubusercontent\.com\/([\w.-]+)\/([\w.-]+)\/([\w.-]+)\/(.+)$/;
/** Ті самі картинки з дзеркал (прямі бази, jsDelivr тощо) — якщо raw.githubusercontent.com заблоковано. */
function mirrorVariants(url) {
  const match = RAW_RE.exec(url);
  if (!match || !S.mirrors?.content) return [];
  const [, owner, repo, branch, path] = match;
  // Пряма база без плейсхолдерів (`https://terrapolis-hdteam.pages.dev`) — лише для свого репозиторію.
  const direct = (S.mirrors.direct || [])
    .filter((d) => d.owner.toLowerCase() === owner.toLowerCase() && d.repo.toLowerCase() === repo.toLowerCase() && d.branch === branch)
    .map((d) => d.base.replace(/\/+$/, "") + "/" + path);
  const templated = S.mirrors.content.map((template) =>
    template.includes("{url}")
      ? template.replace("{url}", url)
      : template.replace("{owner}", owner).replace("{repo}", repo).replace("{branch}", branch).replace(/\/+$/, "") + "/" + path
  );
  return [...direct, ...templated].filter((candidate) => candidate !== url && candidate.startsWith("https://"));
}
/** Спершу всі варіанти з основного джерела, потім — з дзеркал. */
function assetTries(list) {
  const out = [...list];
  for (const url of list) for (const mirror of mirrorVariants(url)) if (!out.includes(mirror)) out.push(mirror);
  return out;
}
/** Перша картинка зі списку, яка справді існує (решта — 404). */
export function resolveAsset(candidates) {
  const list = assetList(candidates);
  const key = list.join("|");
  if (!list.length) {
    assetResolved.set(key, null);
    return Promise.resolve(null);
  }
  if (assetJobs.has(key)) return assetJobs.get(key);
  const job = (async () => {
    const saved = storageGet("asset:" + key);
    const age = saved ? Date.now() - saved.at : Infinity;
    let url = null;
    if (saved && saved.url === "" && age < ASSET_MISS_TTL) url = null;
    else if (saved?.url && age < ASSET_TTL && (await loadImage(saved.url))) url = saved.url;
    else {
      for (const candidate of assetTries(list)) {
        if (await loadImage(candidate)) {
          url = candidate;
          break;
        }
      }
      storageSet("asset:" + key, { url: url || "", at: Date.now() });
    }
    assetResolved.set(key, url);
    return url;
  })();
  assetJobs.set(key, job);
  return job;
}
/** Одиночні фони (пріоритет №2): `image` з instances.json, далі bg.png, bg.jpg, … — як FALLBACK_BACKGROUNDS у project.rs. */
const FALLBACK_BACKGROUNDS = ["bg.png", "bg.jpg", "background.png", "background.jpg", "background.webp", "banner.png", "banner.jpg"];
/** Кадр слайд-шоу (пріоритет №1): `1.png`, `2.png`, …, `10.png`. */
const FRAME_RE = /^[1-9]\d*\.png$/;
function instanceBackgrounds(inst) {
  const base = inst?.asset_base || "";
  return [inst?.image, ...(base ? FALLBACK_BACKGROUNDS.map((name) => base + name) : [])];
}
/* ── фони збірки: серія 1.png..N.png або один фон ── */

// Серії кешуються в пам'яті (між перемиканнями вкладок і збірок) і в localStorage (між запусками):
// знайдена серія — 6 годин, «серії немає» — 30 хвилин. Окремі кадри (і їхні 404) додатково
// кешує resolveAsset, тож повторні перевірки не ходять у мережу.
const bgSeries = new Map();
function backgroundKey(inst) {
  const listed = Array.isArray(inst?.backgrounds) ? inst.backgrounds.join(",") : "?";
  return [inst?.asset_base || "", inst?.image || "", listed].join("|");
}
/**
 * Опис фонів збірки. `frames` — адреси кадрів 1.png..N.png (raw; дзеркала підставляє resolveAsset),
 * `complete` — серію вже повністю знайдено (список із GitHub API, кеш або 404 на наступному номері),
 * `fallback` — кандидати одиночного фону, якщо серії немає.
 */
function seriesFor(inst) {
  const key = backgroundKey(inst);
  let series = bgSeries.get(key);
  if (series) return series;
  const base = inst?.asset_base || "";
  const listed = Array.isArray(inst?.backgrounds) ? inst.backgrounds : null;
  series = { key, base, frames: [], complete: true, probe: false, fallback: instanceBackgrounds(inst), first: null, firstUrl: undefined, probing: null };
  if (base && listed) {
    // Папку збірки видно в GitHub API — бекенд уже обрав фони, нічого не перевіряємо навмання.
    if (listed[0] === "1.png") series.frames = listed.filter((name) => FRAME_RE.test(name)).map((name) => base + name);
    else series.fallback = [inst.image, ...listed.map((name) => base + name)];
  } else if (base) {
    // Список файлів невідомий: 1.png, 2.png, … перевіряються по черзі до першого 404.
    series.probe = true;
    const saved = storageGet("bgset:" + key);
    const fresh = saved && Array.isArray(saved.frames) && Date.now() - saved.at < (saved.frames.length ? ASSET_TTL : ASSET_MISS_TTL);
    if (fresh) series.frames = saved.frames.filter((url) => typeof url === "string" && url.startsWith(base));
    else series.complete = false;
  }
  bgSeries.set(key, series);
  return series;
}
function saveSeries(series) {
  if (series.probe && series.complete) storageSet("bgset:" + series.key, { frames: series.frames, at: Date.now() });
}
/** Перевіряє наступний номер серії (N+1).png; 404 — серія закінчилась. */
function discoverNext(series) {
  if (series.complete) return Promise.resolve();
  if (series.probing) return series.probing;
  series.probing = (async () => {
    const raw = series.base + (series.frames.length + 1) + ".png";
    if (await resolveAsset([raw])) series.frames.push(raw);
    else {
      series.complete = true;
      saveSeries(series);
    }
    series.probing = null;
  })();
  return series.probing;
}
/** Перший кадр (1.png) або одиночний фон; `null` — фону немає. Результат кешується в series. */
function firstBackground(series) {
  if (!series.first) {
    series.first = (async () => {
      if (!series.frames.length && !series.complete) await discoverNext(series);
      if (series.frames.length) {
        const url = await resolveAsset([series.frames[0]]);
        if (url) return url;
        // 1.png зник із репозиторію — серії більше немає.
        series.frames = [];
        series.complete = true;
        saveSeries(series);
      }
      return resolveAsset(series.fallback);
    })().then((url) => (series.firstUrl = url || null));
  }
  return series.first;
}
export function instanceIcons(inst) {
  return inst?.asset_base ? [inst.asset_base + "icon.png"] : [];
}
export function projectIcons() {
  if (S.view?.icon) return [S.view.icon];
  const index = S.binding?.index_url || "";
  return index.startsWith("https://") ? [index.replace(/[^/]*$/, "icon.png")] : [];
}
/** Іконка проєкту/збірки; поки картинки немає (або 404) — акуратна літера. */
export function paintAvatar(node, letter, candidates) {
  if (!node) return;
  const key = assetKey(candidates);
  node.dataset.asset = key;
  let label = node.querySelector(".av-l");
  if (!label) {
    node.textContent = "";
    label = document.createElement("span");
    label.className = "av-l";
    node.append(label);
  }
  label.textContent = letter;
  const apply = (url) => {
    if (node.dataset.asset !== key) return;
    let img = node.querySelector("img");
    if (!url) {
      img?.remove();
      node.classList.remove("has-img");
      return;
    }
    if (!img) {
      img = document.createElement("img");
      img.alt = "";
      img.draggable = false;
      node.append(img);
    }
    if (img.getAttribute("src") !== url) {
      img.classList.toggle("ready", assetReady.has(url));
      img.onload = () => img.classList.add("ready");
      img.src = url;
    }
    node.classList.add("has-img");
  };
  if (assetResolved.has(key)) apply(assetResolved.get(key));
  else {
    apply(null);
    resolveAsset(candidates).then(apply);
  }
}
/** Приглушена мініатюра фону збірки в картці списку. */
export function paintArt(node, inst) {
  if (!node) return;
  const apply = (url) => {
    if (!url || !node.isConnected) return;
    node.style.backgroundImage = 'url("' + url.replace(/["\\\n]/g, "") + '")';
    node.classList.add("ready");
  };
  // У картці — лише перший кадр серії (1.png) або одиночний фон, без слайд-шоу.
  const series = seriesFor(inst);
  if (series.firstUrl !== undefined) apply(series.firstUrl);
  else firstBackground(series).then(apply);
}
export function initial(text) {
  return (String(text || "").trim().slice(0, 1) || "T").toUpperCase();
}
/** Фони й іконки всіх збірок — заздалегідь, щоб перемикання було миттєвим. */
export function prefetchAssets() {
  resolveAsset(projectIcons());
  for (const inst of S.view?.instances || []) {
    resolveAsset(instanceIcons(inst));
    // Лише перший кадр: решту серії слайд-шоу довантажує поступово, для активної збірки.
    firstBackground(seriesFor(inst));
  }
}
/* фон Hero: два шари (подвійний буфер), перехід лише через opacity/transform */
let heroLayer = 0;
let heroUrl = null;
let heroHideTimer = 0;
/** Скільки триває кросфейд кадру (має збігатися з .hero-media.is-slideshow .hero-bg у style.css) + запас. */
const HERO_FADE_MS = 1300;
/**
 * Справжній кросфейд: новий кадр проявляється ПОВЕРХ старого, а старий шар ховається лише після
 * завершення переходу — без «провалу» в темряву посередині. Картинка до цього вже декодована (loadImage).
 */
function showHeroImage(url) {
  if (url === heroUrl) return;
  heroUrl = url;
  const layers = el.heroMedia.children;
  const previous = layers[heroLayer];
  clearTimeout(heroHideTimer);
  if (!url) {
    previous.classList.remove("ready");
    el.hero.classList.remove("has-image");
    return;
  }
  // Вікно приховане: кадр запам'ятовуємо, а малюємо вже після повернення (setHeroDormant).
  if (heroDormant) {
    el.hero.classList.add("has-image");
    return;
  }
  heroLayer ^= 1;
  const next = layers[heroLayer];
  // Шар, що повертається з-під низу, миттєво скидаємо в opacity: 0 — без зворотного переходу.
  next.classList.add("instant");
  next.classList.remove("ready", "front");
  next.style.backgroundImage = 'url("' + url.replace(/["\\\n]/g, "") + '")';
  // Перший кадр фіксує стан opacity: 0, наступний запускає перехід — без читання offsetWidth.
  requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      if (layers[heroLayer] !== next) return;
      next.classList.remove("instant");
      next.classList.add("front", "ready");
      previous.classList.remove("front");
      heroHideTimer = setTimeout(() => {
        if (layers[heroLayer] !== next) return;
        previous.classList.remove("ready");
        // Прихований шар не тримає картинку: у DOM лишаються лише поточний кадр і наступний.
        previous.style.backgroundImage = "";
      }, HERO_FADE_MS);
    })
  );
  el.hero.classList.add("has-image");
}
/* ── слайд-шоу з 1.png..N.png ── */

const SLIDE_MS = 7000;
const SLIDE_RETRY_MS = 2500;
const slide = { series: null, index: 0, timer: 0, token: 0, busy: false, ahead: null };
/** Таймер працює лише у видимому вікні, без запущеної гри і без prefers-reduced-motion. */
function slideshowAllowed() {
  return !dormant() && !S.running && !reduceMotion.matches;
}
/** Наступний кадр, заздалегідь декодований (єдиний, крім поточного на екрані). */
function holdAhead(url) {
  if (slide.ahead?.dataset.url === url) return;
  if (slide.ahead) slide.ahead.src = "";
  slide.ahead = null;
  if (!url) return;
  const image = new Image();
  image.decoding = "async";
  image.dataset.url = url;
  image.src = url;
  image.decode().catch(() => {});
  slide.ahead = image;
}
/** Вікно приховане / сон: шари Hero віддають картинки, після повернення поточний кадр — назад. */
let heroDormant = false;
function setHeroDormant(on) {
  if (on === heroDormant) return;
  heroDormant = on;
  const layers = el.heroMedia.children;
  if (on) {
    clearTimeout(heroHideTimer);
    holdAhead(null);
    for (const layer of layers) layer.style.backgroundImage = "";
    return;
  }
  const front = layers[heroLayer];
  if (heroUrl && front) {
    front.style.backgroundImage = 'url("' + heroUrl.replace(/["\\\n]/g, "") + '")';
    front.classList.remove("instant");
    front.classList.add("front", "ready");
  }
  // Другий шар міг лишитися «ready» посеред кросфейду — без картинки він має бути прихованим.
  layers[heroLayer ^ 1]?.classList.remove("ready", "front");
}
function stopSlideshow() {
  clearTimeout(slide.timer);
  slide.timer = 0;
}
function scheduleSlide(delay = SLIDE_MS) {
  stopSlideshow();
  const series = slide.series;
  if (!series || series.frames.length < 2 || !slideshowAllowed()) return;
  slide.timer = setTimeout(nextSlide, delay);
}
/** Пауза/відновлення: виклик із updateCalm (згортання вікна, гра) і зміни prefers-reduced-motion. */
export function syncSlideshow() {
  setHeroDormant(dormant());
  el.heroMedia.classList.toggle("is-slideshow", (slide.series?.frames.length || 0) >= 2);
  if (!slideshowAllowed()) stopSlideshow();
  else if (!slide.timer && !slide.busy) scheduleSlide();
}
/** Індекс наступного кадру; за потреби спершу перевіряє, чи існує (N+1).png. */
async function nextIndex(series, from) {
  const next = from + 1;
  if (next >= series.frames.length && !series.complete) await discoverNext(series);
  return next < series.frames.length ? next : 0;
}
/** Попереднє завантаження наступного кадру у фоні, поки показується поточний. */
async function preloadAhead(series, token) {
  const next = await nextIndex(series, slide.index);
  if (slide.token === token && series.frames[next] && series.frames.length >= 2) {
    const url = await resolveAsset([series.frames[next]]);
    if (slide.token === token && !dormant()) holdAhead(url);
  }
  if (slide.token === token) syncSlideshow();
}
async function nextSlide() {
  slide.timer = 0;
  const { series, token } = slide;
  if (!series || slide.busy || !slideshowAllowed()) return;
  slide.busy = true;
  try {
    await settled();
    const next = await nextIndex(series, slide.index);
    // Перехід стартує лише тоді, коли кадр уже завантажено й декодовано (new Image() у loadImage).
    const url = await resolveAsset([series.frames[next]]);
    if (slide.token !== token) return;
    slide.index = next;
    if (!url) {
      scheduleSlide(SLIDE_RETRY_MS);
      return;
    }
    if (!slideshowAllowed()) return;
    showHeroImage(url);
    preloadAhead(series, token);
    scheduleSlide();
  } finally {
    if (slide.token === token) slide.busy = false;
  }
}
export function paintHeroImage(inst) {
  if (!inst) {
    holdAhead(null);
    stopSlideshow();
    slide.series = null;
    slide.token++;
    slide.busy = false;
    syncSlideshow();
    return showHeroImage(null);
  }
  const series = seriesFor(inst);
  // Та сама збірка (перемальовування картки, оновлення стану) — слайд-шоу не перезапускаємо.
  if (slide.series === series) return syncSlideshow();
  stopSlideshow();
  holdAhead(null);
  slide.series = series;
  slide.index = 0;
  slide.busy = false;
  const token = ++slide.token;
  syncSlideshow();
  const show = (url) => {
    if (slide.token !== token) return;
    showHeroImage(url);
    if (series.frames.length) preloadAhead(series, token);
  };
  // Попередній фон лишається, доки новий не готовий: кросфейд без «провалу» в темряву.
  if (series.firstUrl !== undefined) show(series.firstUrl);
  else firstBackground(series).then(show);
}
reduceMotion.addEventListener?.("change", syncSlideshow);
