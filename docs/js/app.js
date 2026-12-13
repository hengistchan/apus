import { TRANSLATIONS, detectInitialLang, getNested, formatTemplate } from './i18n.js';

const REPO = 'hengistchan/captr';
const RELEASES_PAGE_URL = `https://github.com/${REPO}/releases/latest`;
const ALL_RELEASES_URL = `https://github.com/${REPO}/releases`;
const RELEASE_API_URL = `https://api.github.com/repos/${REPO}/releases/latest`;
const REPO_API_URL = `https://api.github.com/repos/${REPO}`;
const UNGH_RELEASE_URL = `https://ungh.cc/repos/${REPO}/releases/latest`;
const UNGH_REPO_URL = `https://ungh.cc/repos/${REPO}`;

const RELEASE_CACHE_KEY = 'captr-release-cache-v1';
const REPO_CACHE_KEY = 'captr-repo-cache-v1';
const CACHE_TTL_MS = 10 * 60 * 1000; // 10 minutes

const state = {
  lang: detectInitialLang(),
  theme: 'light',
  shortcutFilter: 'all',
  platform: {
    os: 'unknown', // 'macos' | 'windows' | 'linux' | 'ios' | 'android' | 'unknown'
    osLabel: 'Desktop',
    arch: 'unknown', // 'arm64' | 'x64' | 'unknown'
  },
  release: {
    status: 'loading', // 'loading' | 'ok' | 'fallback'
    tag: null,
    publishedAt: null,
    arm64Url: RELEASES_PAGE_URL,
    arm64Size: null,
    x64Url: RELEASES_PAGE_URL,
    x64Size: null,
    checksumsUrl: RELEASES_PAGE_URL,
  },
  stars: null,
};

function t(key, vars) {
  const dict = TRANSLATIONS[state.lang] || TRANSLATIONS.en;
  const val = getNested(dict, key);
  if (typeof val === 'string') {
    return vars ? formatTemplate(val, vars) : val;
  }
  return val;
}

function formatBytes(bytes) {
  if (!bytes || typeof bytes !== 'number') return '';
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatDate(iso) {
  if (!iso) return '';
  try {
    const d = new Date(iso);
    return new Intl.DateTimeFormat(state.lang === 'zh-CN' ? 'zh-CN' : 'en-US', {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
    }).format(d);
  } catch (_) {
    return iso.slice(0, 10);
  }
}

/* ---------------- Theme ---------------- */
function detectInitialTheme() {
  try {
    const saved = localStorage.getItem('captr-theme');
    if (saved === 'dark' || saved === 'light') return saved;
  } catch (_) {
    // Ignore storage errors.
  }
  return window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

function applyTheme(theme, persist = false) {
  state.theme = theme;
  document.documentElement.setAttribute('data-theme', theme);
  const sunIcon = document.getElementById('icon-sun');
  const moonIcon = document.getElementById('icon-moon');
  if (sunIcon && moonIcon) {
    sunIcon.style.display = theme === 'dark' ? 'block' : 'none';
    moonIcon.style.display = theme === 'dark' ? 'none' : 'block';
  }
  if (persist) {
    try {
      localStorage.setItem('captr-theme', theme);
    } catch (_) {
      // Ignore storage errors.
    }
  }
}

/* ---------------- Platform & Architecture Detection ---------------- */
function detectWebGLGpu() {
  try {
    const canvas = document.createElement('canvas');
    const gl = canvas.getContext('webgl') || canvas.getContext('experimental-webgl');
    if (!gl) return '';
    const debugInfo = gl.getExtension('WEBGL_debug_renderer_info');
    if (!debugInfo) return '';
    return String(gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) || '');
  } catch (_) {
    return '';
  }
}

async function detectPlatformAndArch() {
  const ua = navigator.userAgent || '';
  const platformStr = (navigator.platform || '').toLowerCase();
  let os = 'unknown';
  let osLabel = 'Desktop';
  let arch = 'unknown';

  // Chromium High-Entropy User-Agent Client Hints
  if (navigator.userAgentData && typeof navigator.userAgentData.getHighEntropyValues === 'function') {
    try {
      const hints = await navigator.userAgentData.getHighEntropyValues(['architecture', 'platform']);
      const hp = String(hints.platform || '').toLowerCase();
      const ha = String(hints.architecture || '').toLowerCase();
      if (hp.includes('mac')) {
        os = 'macos';
        osLabel = 'macOS';
      } else if (hp.includes('win')) {
        os = 'windows';
        osLabel = 'Windows';
      } else if (hp.includes('android')) {
        os = 'android';
        osLabel = 'Android';
      } else if (hp.includes('linux')) {
        os = 'linux';
        osLabel = 'Linux';
      }

      if (ha === 'arm' || ha === 'arm64' || ha === 'aarch64') {
        arch = 'arm64';
      } else if (ha === 'x86' || ha === 'x86_64' || ha === 'x64') {
        arch = 'x64';
      }
    } catch (_) {
      // Fall through to UA + WebGL heuristics.
    }
  }

  // Fallback OS detection via UA / navigator.platform
  if (os === 'unknown') {
    if (/iphone|ipad|ipod/i.test(ua)) {
      os = 'ios';
      osLabel = 'iOS / iPadOS';
    } else if (/android/i.test(ua)) {
      os = 'android';
      osLabel = 'Android';
    } else if (/mac os x|macintosh/i.test(ua) || platformStr.includes('mac')) {
      os = 'macos';
      osLabel = 'macOS';
    } else if (/windows/i.test(ua) || platformStr.includes('win')) {
      os = 'windows';
      osLabel = 'Windows';
    } else if (/linux|x11/i.test(ua) || platformStr.includes('linux')) {
      os = 'linux';
      osLabel = 'Linux';
    }
  }

  // Safari / Firefox on macOS: inspect WebGL renderer for Apple Silicon vs Intel GPU
  if (os === 'macos' && arch === 'unknown') {
    const renderer = detectWebGLGpu();
    if (/apple\s*m\d|apple\s*gpu/i.test(renderer)) {
      arch = 'arm64';
    } else if (/intel/i.test(renderer)) {
      arch = 'x64';
    }
  }

  state.platform = { os, osLabel, arch };
}

/* ---------------- GitHub API with sessionStorage Cache & Safe Fallback ---------------- */
function readSessionCache(key) {
  try {
    const raw = sessionStorage.getItem(key);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed.ts !== 'number' || Date.now() - parsed.ts > CACHE_TTL_MS) {
      return null;
    }
    return parsed.data;
  } catch (_) {
    return null;
  }
}

function writeSessionCache(key, data) {
  try {
    sessionStorage.setItem(key, JSON.stringify({ ts: Date.now(), data }));
  } catch (_) {
    // Ignore quota or privacy mode errors.
  }
}

async function fetchLatestRelease() {
  const cached = readSessionCache(RELEASE_CACHE_KEY);
  if (cached) {
    applyReleaseData(cached);
    return;
  }

  try {
    const res = await fetch(RELEASE_API_URL, {
      headers: { Accept: 'application/vnd.github+json' },
    });
    if (res.ok) {
      const data = await res.json();
      if (data && data.tag_name) {
        writeSessionCache(RELEASE_CACHE_KEY, data);
        applyReleaseData(data);
        return;
      }
    }
  } catch (_) {
    // Fall through to rate-limit-free edge cache (`ungh.cc`).
  }

  try {
    const edgeRes = await fetch(UNGH_RELEASE_URL, {
      headers: { Accept: 'application/json' },
    });
    if (!edgeRes.ok) {
      setReleaseFallback();
      return;
    }
    const edgeJson = await edgeRes.json();
    const rel = edgeJson && edgeJson.release;
    if (!rel || typeof rel.tag !== 'string' || !rel.tag) {
      setReleaseFallback();
      return;
    }
    const tag = rel.tag;
    const dlBase = `https://github.com/${REPO}/releases/download/${encodeURIComponent(tag)}`;
    const synthesized = {
      tag_name: tag,
      published_at: rel.publishedAt || rel.createdAt || null,
      assets: [
        {
          name: `Captr-${tag}-macos-arm64.dmg`,
          browser_download_url: `${dlBase}/Captr-${encodeURIComponent(tag)}-macos-arm64.dmg`,
          size: null,
        },
        {
          name: `Captr-${tag}-macos-x64.dmg`,
          browser_download_url: `${dlBase}/Captr-${encodeURIComponent(tag)}-macos-x64.dmg`,
          size: null,
        },
        {
          name: 'SHA256SUMS.txt',
          browser_download_url: `${dlBase}/SHA256SUMS.txt`,
          size: null,
        },
      ],
    };
    writeSessionCache(RELEASE_CACHE_KEY, synthesized);
    applyReleaseData(synthesized);
  } catch (_) {
    setReleaseFallback();
  }
}

function applyReleaseData(data) {
  const assets = Array.isArray(data.assets) ? data.assets : [];
  const arm64 = assets.find((a) => /-macos-arm64\.dmg$/i.test(a.name || ''));
  const x64 = assets.find((a) => /-macos-x64\.dmg$/i.test(a.name || ''));
  const checksums = assets.find((a) => /SHA256SUMS\.txt$/i.test(a.name || ''));

  state.release = {
    status: 'ok',
    tag: data.tag_name,
    publishedAt: data.published_at || null,
    arm64Url: arm64 ? arm64.browser_download_url : RELEASES_PAGE_URL,
    arm64Size: arm64 ? arm64.size : null,
    x64Url: x64 ? x64.browser_download_url : RELEASES_PAGE_URL,
    x64Size: x64 ? x64.size : null,
    checksumsUrl: checksums ? checksums.browser_download_url : RELEASES_PAGE_URL,
  };
  renderDynamicReleaseUI();
}

function setReleaseFallback() {
  state.release = {
    status: 'fallback',
    tag: null,
    publishedAt: null,
    arm64Url: RELEASES_PAGE_URL,
    arm64Size: null,
    x64Url: RELEASES_PAGE_URL,
    x64Size: null,
    checksumsUrl: RELEASES_PAGE_URL,
  };
  renderDynamicReleaseUI();
}

async function fetchRepoStars() {
  const cached = readSessionCache(REPO_CACHE_KEY);
  if (cached && typeof cached.stargazers_count === 'number') {
    state.stars = cached.stargazers_count;
    renderStarCount();
    return;
  }

  // Prefer rate-limit-free `ungh.cc` edge cache first, falling back to `api.github.com`.
  try {
    const edgeRes = await fetch(UNGH_REPO_URL, {
      headers: { Accept: 'application/json' },
    });
    if (edgeRes.ok) {
      const edgeData = await edgeRes.json();
      const stars = edgeData && edgeData.repo && edgeData.repo.stars;
      if (typeof stars === 'number') {
        writeSessionCache(REPO_CACHE_KEY, { stargazers_count: stars });
        state.stars = stars;
        renderStarCount();
        return;
      }
    }
  } catch (_) {
    // Fall back to GitHub REST API below.
  }

  try {
    const res = await fetch(REPO_API_URL, {
      headers: { Accept: 'application/vnd.github+json' },
    });
    if (!res.ok) return;
    const data = await res.json();
    if (data && typeof data.stargazers_count === 'number') {
      writeSessionCache(REPO_CACHE_KEY, { stargazers_count: data.stargazers_count });
      state.stars = data.stargazers_count;
      renderStarCount();
    }
  } catch (_) {
    // Silent graceful degradation.
  }
}

function renderStarCount() {
  const el = document.getElementById('nav-star-count');
  if (!el) return;
  if (typeof state.stars === 'number' && state.stars > 0) {
    el.textContent = state.stars >= 1000 ? `${(state.stars / 1000).toFixed(1)}k` : String(state.stars);
  } else {
    el.textContent = '';
  }
}

/* ---------------- Dynamic UI Rendering ---------------- */
function renderDynamicReleaseUI() {
  const { os, osLabel, arch } = state.platform;
  const rel = state.release;
  const isIntelMac = os === 'macos' && arch === 'x64';
  const isNonMac = os !== 'macos' && os !== 'unknown';

  // Hero Eyebrow Version Badge
  const eyebrowEl = document.getElementById('hero-eyebrow');
  if (eyebrowEl) {
    eyebrowEl.textContent = rel.tag
      ? t('hero.eyebrowWithVersion', { version: rel.tag })
      : t('hero.eyebrowFallback');
  }

  // Non-macOS notice banner
  const nonMacBanner = document.getElementById('non-mac-banner');
  const nonMacBody = document.getElementById('non-mac-body');
  if (nonMacBanner && nonMacBody) {
    nonMacBanner.hidden = !isNonMac;
    if (isNonMac) {
      nonMacBody.textContent = t('hero.nonMacNoticeBody', { os: osLabel });
    }
  }

  // Primary Download CTA
  const primaryBtn = document.getElementById('hero-primary-download');
  const primaryLabel = document.getElementById('hero-primary-label');
  const primaryBadge = document.getElementById('hero-primary-badge');
  const altLink = document.getElementById('hero-alt-download');
  const checksumsLink = document.getElementById('hero-checksums-link');
  const detectedLabel = document.getElementById('hero-detected-platform');

  if (primaryBtn && primaryLabel && primaryBadge) {
    if (rel.status === 'fallback') {
      primaryBtn.href = RELEASES_PAGE_URL;
      primaryLabel.textContent = isIntelMac ? t('hero.downloadX64') : t('hero.downloadArm64');
      primaryBadge.textContent = t('hero.recommendedTag');
      primaryBadge.hidden = isNonMac;
    } else if (isIntelMac) {
      primaryBtn.href = rel.x64Url;
      primaryLabel.textContent = `${t('hero.downloadX64')}${rel.tag ? ` (${rel.tag})` : ''}`;
      primaryBadge.textContent = t('hero.recommendedTag');
      primaryBadge.hidden = false;
    } else {
      primaryBtn.href = rel.arm64Url;
      primaryLabel.textContent = `${t('hero.downloadArm64')}${rel.tag ? ` (${rel.tag})` : ''}`;
      primaryBadge.textContent = t('hero.recommendedTag');
      primaryBadge.hidden = isNonMac;
    }
  }

  if (altLink) {
    if (isIntelMac) {
      altLink.href = rel.arm64Url;
      altLink.textContent = t('hero.otherArchX64');
    } else {
      altLink.href = rel.x64Url;
      altLink.textContent = t('hero.otherArchArm64');
    }
  }

  if (checksumsLink) {
    checksumsLink.href = rel.checksumsUrl;
  }

  if (detectedLabel) {
    if (os === 'macos' && arch === 'arm64') {
      detectedLabel.textContent = t('hero.detectedArm64');
      detectedLabel.hidden = false;
    } else if (os === 'macos' && arch === 'x64') {
      detectedLabel.textContent = t('hero.detectedX64');
      detectedLabel.hidden = false;
    } else if (os === 'macos') {
      detectedLabel.textContent = t('hero.detectedMacUnknown');
      detectedLabel.hidden = false;
    } else {
      detectedLabel.hidden = true;
    }
  }

  // Install DMG Tab Cards
  const dmgStatus = document.getElementById('dmg-release-meta');
  const dmgFallback = document.getElementById('dmg-fallback-alert');
  const armCard = document.getElementById('dmg-card-arm64');
  const x64Card = document.getElementById('dmg-card-x64');
  const armRec = document.getElementById('dmg-rec-arm64');
  const x64Rec = document.getElementById('dmg-rec-x64');
  const armLink = document.getElementById('dmg-link-arm64');
  const x64Link = document.getElementById('dmg-link-x64');
  const armSize = document.getElementById('dmg-size-arm64');
  const x64Size = document.getElementById('dmg-size-x64');
  const dmgChecksums = document.getElementById('dmg-checksums-link');

  if (dmgStatus) {
    if (rel.status === 'ok' && rel.tag) {
      dmgStatus.textContent = t('install.dmgReleaseMeta', {
        version: rel.tag,
        date: formatDate(rel.publishedAt),
      });
    } else if (rel.status === 'loading') {
      dmgStatus.textContent = t('install.dmgLoading');
    } else {
      dmgStatus.textContent = '';
    }
  }

  if (dmgFallback) {
    dmgFallback.hidden = rel.status !== 'fallback';
  }

  if (armCard && x64Card && armRec && x64Rec) {
    const recArm = !isIntelMac && !isNonMac;
    const recX64 = isIntelMac;
    armCard.classList.toggle('recommended', recArm);
    x64Card.classList.toggle('recommended', recX64);
    armRec.hidden = !recArm;
    x64Rec.hidden = !recX64;
  }

  if (armLink) armLink.href = rel.arm64Url;
  if (x64Link) x64Link.href = rel.x64Url;
  if (armSize) armSize.textContent = rel.arm64Size ? formatBytes(rel.arm64Size) : 'arm64 .dmg';
  if (x64Size) x64Size.textContent = rel.x64Size ? formatBytes(rel.x64Size) : 'x64 .dmg';
  if (dmgChecksums) dmgChecksums.href = rel.checksumsUrl;
}

/* ---------------- Shortcuts Table ---------------- */
function renderShortcutsTable() {
  const tbody = document.getElementById('shortcuts-tbody');
  if (!tbody) return;
  const items = t('shortcuts.items') || [];
  const filtered =
    state.shortcutFilter === 'all'
      ? items
      : items.filter((item) => item.cat === state.shortcutFilter);

  tbody.innerHTML = '';
  for (const item of filtered) {
    const tr = document.createElement('tr');

    const tdCtx = document.createElement('td');
    const pill = document.createElement('span');
    pill.className = 'shortcut-ctx-pill';
    pill.textContent = item.ctx;
    tdCtx.appendChild(pill);

    const tdAction = document.createElement('td');
    tdAction.textContent = item.action;
    if (item.note) {
      const note = document.createElement('span');
      note.className = 'shortcut-note';
      note.textContent = item.note;
      tdAction.appendChild(note);
    }

    const tdKeys = document.createElement('td');
    tdKeys.className = 'keys-cell';

    const buildCombo = (keys) => {
      const span = document.createElement('span');
      span.className = 'key-combo';
      for (const k of keys) {
        const kbd = document.createElement('kbd');
        kbd.textContent = k;
        span.appendChild(kbd);
      }
      return span;
    };

    tdKeys.appendChild(buildCombo(item.keys));
    if (item.altKeys) {
      const sep = document.createElement('span');
      sep.className = 'key-or';
      sep.textContent = '/';
      tdKeys.appendChild(sep);
      tdKeys.appendChild(buildCombo(item.altKeys));
    }

    tr.appendChild(tdCtx);
    tr.appendChild(tdAction);
    tr.appendChild(tdKeys);
    tbody.appendChild(tr);
  }
}

/* ---------------- i18n Application ---------------- */
function applyLanguage(lang, persist = false) {
  state.lang = lang === 'zh-CN' ? 'zh-CN' : 'en';
  document.documentElement.lang = state.lang;
  document.title = t('meta.title');

  const metaDesc = document.querySelector('meta[name="description"]');
  if (metaDesc) metaDesc.setAttribute('content', t('meta.description'));

  document.querySelectorAll('[data-i18n]').forEach((el) => {
    const key = el.getAttribute('data-i18n');
    const val = t(key);
    if (typeof val === 'string') {
      el.textContent = val;
    }
  });

  document.querySelectorAll('[data-i18n-aria]').forEach((el) => {
    const key = el.getAttribute('data-i18n-aria');
    const val = t(key);
    if (typeof val === 'string') {
      el.setAttribute('aria-label', val);
    }
  });

  const langBtn = document.getElementById('lang-toggle');
  if (langBtn) {
    langBtn.textContent = state.lang === 'zh-CN' ? 'EN' : '中文';
  }

  // Reset copy button labels to current language unless actively showing copied state
  document.querySelectorAll('.copy-btn').forEach((btn) => {
    const span = btn.querySelector('.copy-label');
    if (span && !btn.classList.contains('copied')) {
      span.textContent = t('hero.copyBtn');
    }
  });

  renderShortcutsTable();
  renderDynamicReleaseUI();

  if (persist) {
    try {
      localStorage.setItem('captr-lang', state.lang);
    } catch (_) {
      // Ignore storage errors.
    }
  }
}

/* ---------------- Clipboard Copy ---------------- */
async function copyText(text) {
  if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch (_) {
      // Fall back to textarea copy below.
    }
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch (_) {
    return false;
  }
}

function wireCopyButtons() {
  document.querySelectorAll('.copy-btn').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const targetId = btn.getAttribute('data-copy-target');
      const target = targetId ? document.getElementById(targetId) : null;
      const text = target ? target.textContent.trim() : '';
      if (!text) return;

      await copyText(text);
      const label = btn.querySelector('.copy-label');
      btn.classList.add('copied');
      if (label) label.textContent = t('hero.copiedBtn');

      if (btn._copyTimer) clearTimeout(btn._copyTimer);
      btn._copyTimer = setTimeout(() => {
        btn.classList.remove('copied');
        if (label) label.textContent = t('hero.copyBtn');
      }, 2200);
    });
  });
}

/* ---------------- Tabs (Install & Shortcuts) ---------------- */
function wireInstallTabs() {
  const buttons = document.querySelectorAll('[data-install-tab]');
  const panels = document.querySelectorAll('[data-install-panel]');
  buttons.forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = btn.getAttribute('data-install-tab');
      buttons.forEach((b) => b.setAttribute('aria-selected', String(b === btn)));
      panels.forEach((p) => {
        p.hidden = p.getAttribute('data-install-panel') !== target;
      });
    });
  });
}

function wireShortcutFilters() {
  const buttons = document.querySelectorAll('[data-shortcut-filter]');
  buttons.forEach((btn) => {
    btn.addEventListener('click', () => {
      state.shortcutFilter = btn.getAttribute('data-shortcut-filter') || 'all';
      buttons.forEach((b) => b.setAttribute('aria-selected', String(b === btn)));
      renderShortcutsTable();
    });
  });
}

/* ---------------- Lightbox ---------------- */
function wireLightbox() {
  const modal = document.getElementById('lightbox');
  const modalImg = document.getElementById('lightbox-img');
  const modalCaption = document.getElementById('lightbox-caption');
  const closeBtn = document.getElementById('lightbox-close');
  if (!modal || !modalImg || !closeBtn) return;

  const close = () => {
    modal.hidden = true;
    modalImg.src = '';
    document.body.style.overflow = '';
  };

  document.querySelectorAll('[data-lightbox-src]').forEach((trigger) => {
    trigger.addEventListener('click', () => {
      const src = trigger.getAttribute('data-lightbox-src');
      const img = trigger.querySelector('img');
      if (!src) return;
      modalImg.src = src;
      modalImg.alt = img ? img.alt : '';
      if (modalCaption) {
        const capKey = trigger.getAttribute('data-lightbox-caption-i18n');
        modalCaption.textContent = capKey ? t(capKey) : (img ? img.alt : '');
      }
      modal.hidden = false;
      document.body.style.overflow = 'hidden';
      closeBtn.focus();
    });
  });

  closeBtn.addEventListener('click', close);
  modal.addEventListener('click', (e) => {
    if (e.target === modal) close();
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && !modal.hidden) close();
  });
}

/* ---------------- Mobile Nav ---------------- */
function wireMobileNav() {
  const btn = document.getElementById('mobile-menu-btn');
  const drawer = document.getElementById('mobile-nav-drawer');
  if (!btn || !drawer) return;

  btn.addEventListener('click', () => {
    const isOpen = drawer.classList.toggle('open');
    btn.setAttribute('aria-expanded', String(isOpen));
  });

  drawer.querySelectorAll('a').forEach((link) => {
    link.addEventListener('click', () => {
      drawer.classList.remove('open');
      btn.setAttribute('aria-expanded', 'false');
    });
  });
}

/* ---------------- Boot ---------------- */
async function init() {
  applyTheme(detectInitialTheme(), false);
  applyLanguage(state.lang, false);

  const langToggle = document.getElementById('lang-toggle');
  if (langToggle) {
    langToggle.addEventListener('click', () => {
      applyLanguage(state.lang === 'zh-CN' ? 'en' : 'zh-CN', true);
    });
  }

  const themeToggle = document.getElementById('theme-toggle');
  if (themeToggle) {
    themeToggle.addEventListener('click', () => {
      applyTheme(state.theme === 'dark' ? 'light' : 'dark', true);
    });
  }

  // Follow system theme changes when user hasn't manually overridden
  if (window.matchMedia) {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onMqChange = (e) => {
      try {
        if (!localStorage.getItem('captr-theme')) {
          applyTheme(e.matches ? 'dark' : 'light', false);
        }
      } catch (_) {
        // Ignore storage errors.
      }
    };
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', onMqChange);
    }
  }

  wireCopyButtons();
  wireInstallTabs();
  wireShortcutFilters();
  wireLightbox();
  wireMobileNav();

  await detectPlatformAndArch();
  renderDynamicReleaseUI();

  // Fire GitHub API lookups in parallel with safe fallback
  fetchLatestRelease();
  fetchRepoStars();
}

init();
