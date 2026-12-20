import { useEffect, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import {
  ArrowRight,
  Check,
  Copy,
  Download,
  Github,
  Layers,
  Moon,
  Pin,
  ScanText,
  Search,
  ShieldCheck,
  Sparkles,
  Sun,
  Terminal,
  Video,
  Wand2,
  ZoomIn,
} from 'lucide-react';
import {
  BREW_COMMAND,
  COPY,
  RELEASE_ARM_URL,
  RELEASE_INTEL_URL,
  REPO_URL,
  type Locale,
  type ShortcutTab,
  type StageKey,
} from './i18n';
import { DOCS_UI, DOC_ORDER, type DocSlug } from './docsData';
import { DocsView } from './components/DocsView';
import { LightboxModal, type LightboxImage } from './components/LightboxModal';
import { SearchModal } from './components/SearchModal';

const STAGE_ORDER: Array<{ key: StageKey; icon: typeof Sparkles }> = [
  { key: 'snap', icon: Sparkles },
  { key: 'annotate', icon: Wand2 },
  { key: 'ocr', icon: ScanText },
  { key: 'record', icon: Video },
  { key: 'pin', icon: Pin },
];

const SHORTCUT_TABS: ShortcutTab[] = ['global', 'overlay', 'preview', 'pin'];

function detectInitialLocale(): Locale {
  if (typeof navigator === 'undefined') return 'en';
  const lang = navigator.language.toLowerCase();
  return lang.startsWith('zh') ? 'zh' : 'en';
}

function parseDocHash(): DocSlug | null {
  if (typeof window === 'undefined') return null;
  const match = window.location.hash.match(/^#\/docs(?:\/([a-z0-9-]+))?/i);
  if (!match) return null;
  const raw = (match[1] || 'install') as DocSlug;
  return DOC_ORDER.includes(raw) ? raw : 'install';
}

function detectInitialDark(): boolean {
  if (typeof window === 'undefined') return true;
  try {
    const saved = window.localStorage.getItem('apus-theme');
    if (saved === 'dark') return true;
    if (saved === 'light') return false;
  } catch {
    // Ignore storage access errors in restricted browsing contexts.
  }
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ?? true;
}

export default function App() {
  const [locale, setLocale] = useState<Locale>(detectInitialLocale);
  const [dark, setDark] = useState<boolean>(detectInitialDark);
  const [hasThemeOverride, setHasThemeOverride] = useState<boolean>(() => {
    if (typeof window === 'undefined') return false;
    try {
      const saved = window.localStorage.getItem('apus-theme');
      return saved === 'dark' || saved === 'light';
    } catch {
      return false;
    }
  });
  const [stage, setStage] = useState<StageKey>('snap');
  const [shortcutTab, setShortcutTab] = useState<ShortcutTab>('global');
  const [copied, setCopied] = useState(false);
  const [activeDoc, setActiveDoc] = useState<DocSlug | null>(parseDocHash);
  const [searchOpen, setSearchOpen] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);

  const t = COPY[locale];
  const docsUi = DOCS_UI[locale];

  useEffect(() => {
    if (typeof window === 'undefined' || hasThemeOverride || !window.matchMedia) {
      return;
    }
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent) => setDark(e.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, [hasThemeOverride]);

  const toggleTheme = () => {
    setDark((prev) => {
      const next = !prev;
      setHasThemeOverride(true);
      try {
        window.localStorage.setItem('apus-theme', next ? 'dark' : 'light');
      } catch {
        // Ignore storage write errors.
      }
      return next;
    });
  };

  useEffect(() => {
    const onHashChange = () => {
      setActiveDoc(parseDocHash());
    };
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setSearchOpen((prev) => !prev);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

  const navigateToDoc = (slug: DocSlug, sectionId?: string) => {
    window.location.hash = `#/docs/${slug}`;
    setActiveDoc(slug);
    if (sectionId) {
      window.setTimeout(() => {
        document.getElementById(sectionId)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
      }, 60);
    } else {
      window.scrollTo({ top: 0, behavior: 'smooth' });
    }
  };

  const navigateHome = () => {
    window.location.hash = '#/';
    setActiveDoc(null);
    window.scrollTo({ top: 0, behavior: 'smooth' });
  };

  useEffect(() => {
    const root = document.documentElement;
    if (dark) {
      root.classList.add('dark');
    } else {
      root.classList.remove('dark');
    }
  }, [dark]);

  useEffect(() => {
    document.documentElement.lang = locale === 'zh' ? 'zh-CN' : 'en';
  }, [locale]);

  const handleCopyBrew = async () => {
    try {
      await navigator.clipboard.writeText(BREW_COMMAND);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  };

  const activeStage = t.hero.stageTabs[stage];

  return (
    <div className="min-h-screen transition-colors duration-300">
      {/* 1. Sticky Glass Nav */}
      <header className="glass-nav sticky top-0 z-50">
        <div className="mx-auto flex h-16 max-w-6xl items-center justify-between px-4 sm:px-6">
          <a
            href="#/"
            onClick={(e) => {
              e.preventDefault();
              navigateHome();
            }}
            className="flex items-center gap-2.5 font-semibold tracking-tight"
          >
            <img
              src="./assets/icon-64.png"
              alt="Apus"
              className="h-7 w-7 rounded-lg shadow-sm"
            />
            <span className="text-[15px]">Apus</span>
          </a>

          <nav className="hidden items-center gap-5 text-sm text-[var(--text-secondary)] md:flex">
            <a
              href="#workflow"
              onClick={() => {
                if (activeDoc) setActiveDoc(null);
              }}
              className="transition hover:text-[var(--text-primary)]"
            >
              {t.nav.workflow}
            </a>
            <a
              href="#features"
              onClick={() => {
                if (activeDoc) setActiveDoc(null);
              }}
              className="transition hover:text-[var(--text-primary)]"
            >
              {t.nav.features}
            </a>
            <a
              href="#architecture"
              onClick={() => {
                if (activeDoc) setActiveDoc(null);
              }}
              className="transition hover:text-[var(--text-primary)]"
            >
              {t.nav.architecture}
            </a>
            <a
              href="#shortcuts"
              onClick={() => {
                if (activeDoc) setActiveDoc(null);
              }}
              className="transition hover:text-[var(--text-primary)]"
            >
              {t.nav.shortcuts}
            </a>
            <a
              href="#/docs/install"
              onClick={(e) => {
                e.preventDefault();
                navigateToDoc('install');
              }}
              className={`transition hover:text-[var(--text-primary)] ${
                activeDoc ? 'font-medium text-[var(--text-primary)]' : ''
              }`}
            >
              {t.nav.docs}
            </a>
            <a
              href="#download"
              onClick={() => {
                if (activeDoc) setActiveDoc(null);
              }}
              className="transition hover:text-[var(--text-primary)]"
            >
              {t.nav.download}
            </a>
          </nav>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setSearchOpen(true)}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-2.5 text-xs font-medium text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              aria-label={docsUi.searchButton}
            >
              <Search className="h-3.5 w-3.5" />
              <span className="hidden lg:inline">{docsUi.searchButton}</span>
              <kbd className="hidden rounded border border-[var(--border)] px-1 font-mono text-[10px] sm:inline">
                ⌘K
              </kbd>
            </button>

            <a
              href={REPO_URL}
              target="_blank"
              rel="noreferrer"
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 text-xs font-medium text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            >
              <Github className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">{t.nav.github}</span>
            </a>

            <button
              type="button"
              onClick={() => setLocale((prev) => (prev === 'en' ? 'zh' : 'en'))}
              className="inline-flex h-8 items-center rounded-lg border border-[var(--border)] px-2.5 text-xs font-medium text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              aria-label="Toggle language"
            >
              {locale === 'en' ? '中 / EN' : 'EN / 中'}
            </button>

            <button
              type="button"
              onClick={toggleTheme}
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--border)] text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              aria-label="Toggle theme"
            >
              {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
            </button>
          </div>
        </div>
      </header>

      <main>
        {activeDoc ? (
          <DocsView
            slug={activeDoc}
            locale={locale}
            onNavigate={navigateToDoc}
            onOpenImage={setLightboxImage}
          />
        ) : (
        <>
        {/* 2. Hero + Interactive macOS Capture Stage */}
        <section className="relative overflow-hidden pt-16 pb-20 sm:pt-24 sm:pb-28">
          <div className="grid-backdrop pointer-events-none absolute inset-0 opacity-60" />
          <div className="relative mx-auto max-w-6xl px-4 sm:px-6">
            <div className="mx-auto max-w-3xl text-center">
              <motion.div
                initial={{ opacity: 0, y: 12 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ duration: 0.4 }}
                className="mb-6 inline-flex items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-3.5 py-1 text-xs font-medium text-[var(--text-secondary)]"
              >
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                {t.hero.pill}
              </motion.div>

              <motion.h1
                initial={{ opacity: 0, y: 14 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ duration: 0.45, delay: 0.06 }}
                className="text-4xl font-semibold tracking-tight sm:text-6xl"
              >
                {t.hero.title}
                <br />
                <span className="text-[var(--text-secondary)]">{t.hero.titleAccent}</span>
              </motion.h1>

              <motion.p
                initial={{ opacity: 0, y: 14 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ duration: 0.45, delay: 0.12 }}
                className="mx-auto mt-6 max-w-2xl text-base leading-relaxed text-[var(--text-secondary)] sm:text-lg"
              >
                {t.hero.subtitle}
              </motion.p>

              <motion.div
                initial={{ opacity: 0, y: 14 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ duration: 0.45, delay: 0.18 }}
                className="mt-8 flex flex-wrap items-center justify-center gap-3"
              >
                <a
                  href={RELEASE_ARM_URL}
                  className="inline-flex h-11 items-center gap-2 rounded-xl bg-[var(--accent)] px-5 text-sm font-medium text-[var(--accent-fg)] shadow-sm transition hover:opacity-90"
                >
                  <Download className="h-4 w-4" />
                  {t.hero.downloadAppleSilicon}
                </a>
                <a
                  href={RELEASE_INTEL_URL}
                  className="inline-flex h-11 items-center gap-2 rounded-xl border border-[var(--border-strong)] px-5 text-sm font-medium transition hover:bg-[var(--bg-surface)]"
                >
                  {t.hero.downloadIntel}
                </a>
                <button
                  type="button"
                  onClick={handleCopyBrew}
                  className="inline-flex h-11 items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg-surface)] px-4 text-sm font-medium text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                >
                  {copied ? (
                    <>
                      <Check className="h-4 w-4 text-emerald-400" />
                      {t.hero.copied}
                    </>
                  ) : (
                    <>
                      <Terminal className="h-4 w-4" />
                      {t.hero.copyBrew}
                    </>
                  )}
                </button>
              </motion.div>

              <p className="mt-4 text-xs text-[var(--text-muted)]">{t.hero.licenseNote}</p>
            </div>

            {/* Interactive macOS Capture Stage */}
            <motion.div
              initial={{ opacity: 0, y: 24 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.55, delay: 0.24 }}
              className="mx-auto mt-14 max-w-5xl"
            >
              <div className="surface-card overflow-hidden rounded-2xl shadow-2xl">
                {/* macOS-style window header */}
                <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border)] px-4 py-3">
                  <div className="flex items-center gap-2">
                    <span className="h-3 w-3 rounded-full bg-zinc-500/40" />
                    <span className="h-3 w-3 rounded-full bg-zinc-500/40" />
                    <span className="h-3 w-3 rounded-full bg-zinc-500/40" />
                    <span className="ml-2 text-xs font-medium text-[var(--text-muted)]">
                      {t.hero.stageLabel}
                    </span>
                  </div>
                  <span className="rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)]">
                    {activeStage.badge}
                  </span>
                </div>

                {/* Stage Viewport */}
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: activeStage.image,
                      alt: activeStage.alt,
                      caption: activeStage.caption,
                    })
                  }
                  className="group relative block w-full bg-zinc-950/90 p-3 text-left sm:p-4"
                  aria-label={docsUi.zoomHint}
                >
                  <AnimatePresence mode="wait">
                    <motion.img
                      key={stage}
                      src={activeStage.image}
                      alt={activeStage.alt}
                      initial={{ opacity: 0, scale: 1.01 }}
                      animate={{ opacity: 1, scale: 1 }}
                      exit={{ opacity: 0, scale: 0.99 }}
                      transition={{ duration: 0.25, ease: 'easeOut' }}
                      className="mx-auto h-auto max-h-[680px] w-full rounded-xl object-contain ring-1 ring-white/10"
                    />
                  </AnimatePresence>
                  <span className="absolute right-6 bottom-6 inline-flex items-center gap-1.5 rounded-lg border border-white/15 bg-black/75 px-2.5 py-1 text-[11px] font-medium text-white opacity-0 backdrop-blur-sm transition group-hover:opacity-100">
                    <ZoomIn className="h-3.5 w-3.5" />
                    {docsUi.zoomHint}
                  </span>
                </button>

                {/* Interactive frosted-glass toolbar switcher */}
                <div className="border-t border-[var(--border)] p-4">
                  <div className="flex flex-wrap items-center justify-center gap-2">
                    {STAGE_ORDER.map(({ key, icon: Icon }) => {
                      const active = stage === key;
                      return (
                        <button
                          key={key}
                          type="button"
                          onClick={() => setStage(key)}
                          className={`relative inline-flex items-center gap-2 rounded-xl px-3.5 py-2 text-xs font-medium transition sm:text-sm ${
                            active
                              ? 'text-[var(--accent-fg)]'
                              : 'text-[var(--text-secondary)] hover:text-[var(--text-primary)]'
                          }`}
                        >
                          {active && (
                            <motion.span
                              layoutId="stage-pill"
                              transition={{ type: 'spring', stiffness: 420, damping: 32 }}
                              className="absolute inset-0 rounded-xl bg-[var(--accent)]"
                            />
                          )}
                          <Icon className="relative z-10 h-3.5 w-3.5" />
                          <span className="relative z-10">{t.hero.stageTabs[key].label}</span>
                        </button>
                      );
                    })}
                  </div>
                  <p className="mx-auto mt-3 max-w-2xl text-center text-xs leading-relaxed text-[var(--text-secondary)] sm:text-sm">
                    {activeStage.caption}
                  </p>
                </div>
              </div>
            </motion.div>
          </div>
        </section>

        {/* 3. 3-Step Workflow */}
        <section id="workflow" className="border-t border-[var(--border)] py-20 sm:py-24">
          <div className="mx-auto max-w-6xl px-4 sm:px-6">
            <div className="max-w-2xl">
              <p className="text-xs font-semibold uppercase tracking-widest text-[var(--text-muted)]">
                {t.workflow.eyebrow}
              </p>
              <h2 className="mt-2 text-3xl font-semibold tracking-tight sm:text-4xl">
                {t.workflow.title}
              </h2>
              <p className="mt-3 text-[var(--text-secondary)]">{t.workflow.subtitle}</p>
            </div>

            <div className="mt-12 grid gap-5 md:grid-cols-3">
              {t.workflow.steps.map((step, idx) => (
                <motion.div
                  key={step.num}
                  initial={{ opacity: 0, y: 16 }}
                  whileInView={{ opacity: 1, y: 0 }}
                  viewport={{ once: true, margin: '-60px' }}
                  transition={{ duration: 0.4, delay: idx * 0.08 }}
                  className="surface-card rounded-2xl p-6"
                >
                  <span className="font-mono text-xs font-semibold text-[var(--text-muted)]">
                    {step.num}
                  </span>
                  <h3 className="mt-3 text-lg font-semibold">{step.title}</h3>
                  <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                    {step.desc}
                  </p>
                </motion.div>
              ))}
            </div>
          </div>
        </section>

        {/* 4. Bento Grid Features */}
        <section id="features" className="border-t border-[var(--border)] py-20 sm:py-24">
          <div className="mx-auto max-w-6xl px-4 sm:px-6">
            <div className="max-w-2xl">
              <p className="text-xs font-semibold uppercase tracking-widest text-[var(--text-muted)]">
                {t.bento.eyebrow}
              </p>
              <h2 className="mt-2 text-3xl font-semibold tracking-tight sm:text-4xl">
                {t.bento.title}
              </h2>
              <p className="mt-3 text-[var(--text-secondary)]">{t.bento.subtitle}</p>
            </div>

            <div className="mt-12 grid gap-5 md:grid-cols-12">
              {/* Large Card: Recording Preview */}
              <article className="surface-card overflow-hidden rounded-2xl md:col-span-7">
                <div className="p-6">
                  <span className="inline-block rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)]">
                    {t.bento.cards.recording.tag}
                  </span>
                  <h3 className="mt-3 text-xl font-semibold">{t.bento.cards.recording.title}</h3>
                  <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                    {t.bento.cards.recording.desc}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: './assets/recording-preview.png',
                      alt: t.bento.cards.recording.title,
                      caption: t.bento.cards.recording.desc,
                    })
                  }
                  className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left"
                  aria-label={docsUi.zoomHint}
                >
                  <img
                    src="./assets/recording-preview.png"
                    alt={t.bento.cards.recording.title}
                    className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                  />
                  <span className="absolute right-5 bottom-5 inline-flex items-center gap-1.5 rounded-lg border border-white/15 bg-black/75 px-2 py-1 text-[10px] font-medium text-white opacity-0 backdrop-blur-sm transition group-hover:opacity-100">
                    <ZoomIn className="h-3 w-3" />
                  </span>
                </button>
              </article>

              {/* Side Card: Smart Pin */}
              <article className="surface-card overflow-hidden rounded-2xl md:col-span-5">
                <div className="p-6">
                  <span className="inline-block rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)]">
                    {t.bento.cards.pin.tag}
                  </span>
                  <h3 className="mt-3 text-xl font-semibold">{t.bento.cards.pin.title}</h3>
                  <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                    {t.bento.cards.pin.desc}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: './assets/smart-pin.png',
                      alt: t.bento.cards.pin.title,
                      caption: t.bento.cards.pin.desc,
                    })
                  }
                  className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left"
                  aria-label={docsUi.zoomHint}
                >
                  <img
                    src="./assets/smart-pin.png"
                    alt={t.bento.cards.pin.title}
                    className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                  />
                  <span className="absolute right-5 bottom-5 inline-flex items-center gap-1.5 rounded-lg border border-white/15 bg-black/75 px-2 py-1 text-[10px] font-medium text-white opacity-0 backdrop-blur-sm transition group-hover:opacity-100">
                    <ZoomIn className="h-3 w-3" />
                  </span>
                </button>
              </article>

              {/* Row 2: 3 equal cards */}
              <article className="surface-card overflow-hidden rounded-2xl md:col-span-4">
                <div className="p-5">
                  <span className="text-[11px] font-medium text-[var(--text-muted)]">
                    {t.bento.cards.snap.tag}
                  </span>
                  <h3 className="mt-1.5 text-base font-semibold">{t.bento.cards.snap.title}</h3>
                  <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)]">
                    {t.bento.cards.snap.desc}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: './assets/smart-snap-loupe.png',
                      alt: t.bento.cards.snap.title,
                      caption: t.bento.cards.snap.desc,
                    })
                  }
                  className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left"
                  aria-label={docsUi.zoomHint}
                >
                  <img
                    src="./assets/smart-snap-loupe.png"
                    alt={t.bento.cards.snap.title}
                    className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                  />
                </button>
              </article>

              <article className="surface-card overflow-hidden rounded-2xl md:col-span-4">
                <div className="p-5">
                  <span className="text-[11px] font-medium text-[var(--text-muted)]">
                    {t.bento.cards.annotate.tag}
                  </span>
                  <h3 className="mt-1.5 text-base font-semibold">{t.bento.cards.annotate.title}</h3>
                  <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)]">
                    {t.bento.cards.annotate.desc}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: './assets/annotations-toolbar.png',
                      alt: t.bento.cards.annotate.title,
                      caption: t.bento.cards.annotate.desc,
                    })
                  }
                  className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left"
                  aria-label={docsUi.zoomHint}
                >
                  <img
                    src="./assets/annotations-toolbar.png"
                    alt={t.bento.cards.annotate.title}
                    className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                  />
                </button>
              </article>

              <article className="surface-card overflow-hidden rounded-2xl md:col-span-4">
                <div className="p-5">
                  <span className="text-[11px] font-medium text-[var(--text-muted)]">
                    {t.bento.cards.ocr.tag}
                  </span>
                  <h3 className="mt-1.5 text-base font-semibold">{t.bento.cards.ocr.title}</h3>
                  <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)]">
                    {t.bento.cards.ocr.desc}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    setLightboxImage({
                      src: './assets/in-selection-ocr.png',
                      alt: t.bento.cards.ocr.title,
                      caption: t.bento.cards.ocr.desc,
                    })
                  }
                  className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left"
                  aria-label={docsUi.zoomHint}
                >
                  <img
                    src="./assets/in-selection-ocr.png"
                    alt={t.bento.cards.ocr.title}
                    className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                  />
                </button>
              </article>

              {/* Wide Card: Preferences */}
              <article className="surface-card overflow-hidden rounded-2xl md:col-span-12">
                <div className="grid items-center md:grid-cols-12">
                  <div className="p-6 md:col-span-5">
                    <span className="inline-block rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)]">
                      {t.bento.cards.preferences.tag}
                    </span>
                    <h3 className="mt-3 text-xl font-semibold">
                      {t.bento.cards.preferences.title}
                    </h3>
                    <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                      {t.bento.cards.preferences.desc}
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={() =>
                      setLightboxImage({
                        src: './assets/preferences-general.png',
                        alt: t.bento.cards.preferences.title,
                        caption: t.bento.cards.preferences.desc,
                      })
                    }
                    className="group relative block w-full border-t border-[var(--border)] bg-zinc-950/90 p-3 text-left md:col-span-7 md:border-t-0 md:border-l"
                    aria-label={docsUi.zoomHint}
                  >
                    <img
                      src="./assets/preferences-general.png"
                      alt={t.bento.cards.preferences.title}
                      className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
                    />
                  </button>
                </div>
              </article>
            </div>
          </div>
        </section>

        {/* 5. Lean Memory & Architecture */}
        <section id="architecture" className="border-t border-[var(--border)] py-20 sm:py-24">
          <div className="mx-auto max-w-6xl px-4 sm:px-6">
            <div className="max-w-2xl">
              <p className="text-xs font-semibold uppercase tracking-widest text-[var(--text-muted)]">
                {t.arch.eyebrow}
              </p>
              <h2 className="mt-2 text-3xl font-semibold tracking-tight sm:text-4xl">
                {t.arch.title}
              </h2>
              <p className="mt-3 text-[var(--text-secondary)]">{t.arch.subtitle}</p>
            </div>

            <h3 className="mt-12 text-sm font-semibold text-[var(--text-secondary)]">
              {t.arch.memoryTitle}
            </h3>
            <div className="mt-4 grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
              {t.arch.layers.map((layer) => (
                <div key={layer.title} className="surface-card rounded-2xl p-5">
                  <div className="font-mono text-2xl font-semibold tracking-tight">
                    {layer.metric}
                  </div>
                  <h4 className="mt-2 text-sm font-semibold">{layer.title}</h4>
                  <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)]">
                    {layer.desc}
                  </p>
                </div>
              ))}
            </div>

            {/* Strict DAG */}
            <div className="surface-card mt-10 rounded-2xl p-6 sm:p-8">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="flex items-center gap-2 text-lg font-semibold">
                    <Layers className="h-4 w-4 text-[var(--text-secondary)]" />
                    {t.arch.dagTitle}
                  </h3>
                  <p className="mt-1 text-sm text-[var(--text-secondary)]">{t.arch.dagSubtitle}</p>
                </div>
              </div>

              <div className="mt-8 grid items-center gap-4 md:grid-cols-[1fr_auto_1fr_auto_1fr]">
                {t.arch.crates.map((crate, idx) => (
                  <div key={crate.name} className="contents">
                    <div className="surface-subtle rounded-xl p-5">
                      <code className="font-mono text-sm font-semibold">{crate.name}</code>
                      <div className="mt-1 text-xs font-medium text-[var(--text-secondary)]">
                        {crate.role}
                      </div>
                      <p className="mt-2 text-xs leading-relaxed text-[var(--text-muted)]">
                        {crate.details}
                      </p>
                    </div>
                    {idx < t.arch.crates.length - 1 && (
                      <div className="flex justify-center text-[var(--text-muted)]">
                        <ArrowRight className="h-4 w-4 rotate-90 md:rotate-0" />
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </div>
        </section>

        {/* 6. Interactive Shortcuts Cheat Sheet */}
        <section id="shortcuts" className="border-t border-[var(--border)] py-20 sm:py-24">
          <div className="mx-auto max-w-4xl px-4 sm:px-6">
            <div className="text-center">
              <p className="text-xs font-semibold uppercase tracking-widest text-[var(--text-muted)]">
                {t.shortcuts.eyebrow}
              </p>
              <h2 className="mt-2 text-3xl font-semibold tracking-tight sm:text-4xl">
                {t.shortcuts.title}
              </h2>
              <p className="mt-3 text-[var(--text-secondary)]">{t.shortcuts.subtitle}</p>
            </div>

            <div className="mt-8 flex flex-wrap justify-center gap-2">
              {SHORTCUT_TABS.map((tab) => {
                const active = shortcutTab === tab;
                return (
                  <button
                    key={tab}
                    type="button"
                    onClick={() => setShortcutTab(tab)}
                    className={`rounded-xl border px-4 py-2 text-xs font-medium transition sm:text-sm ${
                      active
                        ? 'border-[var(--accent)] bg-[var(--accent)] text-[var(--accent-fg)]'
                        : 'border-[var(--border)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]'
                    }`}
                  >
                    {t.shortcuts.tabs[tab]}
                  </button>
                );
              })}
            </div>

            <div className="surface-card mt-6 divide-y divide-[var(--border)] rounded-2xl">
              {t.shortcuts.items[shortcutTab].map((item) => (
                <div
                  key={item.action}
                  className="flex items-center justify-between gap-4 px-5 py-4"
                >
                  <span className="text-sm text-[var(--text-primary)]">{item.action}</span>
                  <div className="flex items-center gap-1.5">
                    {item.keys.map((k) => (
                      <kbd key={k} className="macos-kbd">
                        {k}
                      </kbd>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </section>

        {/* 7. Download CTA & Minimal Footer */}
        <section id="download" className="border-t border-[var(--border)] py-20 sm:py-24">
          <div className="mx-auto max-w-4xl px-4 sm:px-6">
            <div className="surface-card rounded-3xl p-8 text-center sm:p-12">
              <img
                src="./assets/icon-192.png"
                alt="Apus"
                className="mx-auto h-16 w-16 rounded-2xl shadow-lg"
              />
              <h2 className="mt-6 text-3xl font-semibold tracking-tight sm:text-4xl">
                {t.cta.title}
              </h2>
              <p className="mx-auto mt-3 max-w-xl text-sm text-[var(--text-secondary)] sm:text-base">
                {t.cta.subtitle}
              </p>

              {/* Homebrew Copy Box */}
              <div className="mx-auto mt-8 max-w-2xl text-left">
                <div className="mb-2 text-xs font-medium text-[var(--text-muted)]">
                  {t.cta.brewLabel}
                </div>
                <div className="surface-subtle flex items-center justify-between gap-3 rounded-xl px-4 py-3">
                  <code className="overflow-x-auto font-mono text-xs whitespace-nowrap text-[var(--text-primary)]">
                    {BREW_COMMAND}
                  </code>
                  <button
                    type="button"
                    onClick={handleCopyBrew}
                    className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 text-xs font-medium transition hover:border-[var(--border-strong)]"
                  >
                    {copied ? <Check className="h-3.5 w-3.5 text-emerald-400" /> : <Copy className="h-3.5 w-3.5" />}
                    {copied ? t.hero.copied : 'Copy'}
                  </button>
                </div>
              </div>

              <div className="mt-6 flex flex-wrap items-center justify-center gap-3">
                <a
                  href={RELEASE_ARM_URL}
                  className="inline-flex h-11 items-center gap-2 rounded-xl bg-[var(--accent)] px-5 text-sm font-medium text-[var(--accent-fg)] transition hover:opacity-90"
                >
                  <Download className="h-4 w-4" />
                  {t.cta.dmgArm}
                </a>
                <a
                  href={RELEASE_INTEL_URL}
                  className="inline-flex h-11 items-center gap-2 rounded-xl border border-[var(--border-strong)] px-5 text-sm font-medium transition hover:bg-[var(--bg-surface)]"
                >
                  <Download className="h-4 w-4" />
                  {t.cta.dmgIntel}
                </a>
              </div>

              <div className="surface-subtle mx-auto mt-8 flex max-w-2xl items-start gap-3 rounded-xl p-4 text-left">
                <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />
                <div>
                  <div className="text-xs font-semibold">{t.cta.permTitle}</div>
                  <p className="mt-1 text-xs leading-relaxed text-[var(--text-secondary)]">
                    {t.cta.permDesc}
                  </p>
                </div>
              </div>
            </div>
          </div>
        </section>
        </>
        )}
      </main>

      <footer className="border-t border-[var(--border)] py-8">
        <div className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-4 px-4 text-xs text-[var(--text-muted)] sm:px-6">
          <span>{t.cta.footerNote}</span>
          <a
            href={REPO_URL}
            target="_blank"
            rel="noreferrer"
            className="transition hover:text-[var(--text-primary)]"
          >
            github.com/hengistchan/apus
          </a>
        </div>
      </footer>

      <SearchModal
        open={searchOpen}
        locale={locale}
        onClose={() => setSearchOpen(false)}
        onSelect={navigateToDoc}
      />

      <LightboxModal
        image={lightboxImage}
        onClose={() => setLightboxImage(null)}
        closeLabel={docsUi.close}
      />
    </div>
  );
}
