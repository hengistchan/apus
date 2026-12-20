import { useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Check,
  Copy,
  ExternalLink,
  Info,
  Lightbulb,
  Menu,
  X,
  ZoomIn,
} from 'lucide-react';
import {
  DOCS,
  DOCS_UI,
  DOC_GROUPS,
  DOC_ORDER,
  type DocBlock,
  type DocSlug,
} from '../docsData';
import { REPO_URL, type Locale } from '../i18n';
import type { LightboxImage } from './LightboxModal';

interface DocsViewProps {
  slug: DocSlug;
  locale: Locale;
  onNavigate: (slug: DocSlug, sectionId?: string) => void;
  onOpenImage: (img: LightboxImage) => void;
}

function CopyableCodeBlock({
  code,
  lang,
  copyLabel,
  copiedLabel,
}: {
  code: string;
  lang?: string;
  copyLabel: string;
  copiedLabel: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      setCopied(false);
    }
  };

  return (
    <div className="surface-subtle overflow-hidden rounded-xl">
      <div className="flex items-center justify-between border-b border-[var(--border)] px-3.5 py-2">
        <span className="font-mono text-[11px] uppercase tracking-wider text-[var(--text-muted)]">
          {lang || 'code'}
        </span>
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] transition hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
        >
          {copied ? <Check className="h-3 w-3 text-emerald-400" /> : <Copy className="h-3 w-3" />}
          {copied ? copiedLabel : copyLabel}
        </button>
      </div>
      <pre className="overflow-x-auto p-4 font-mono text-xs leading-relaxed text-[var(--text-primary)]">
        <code>{code}</code>
      </pre>
    </div>
  );
}

function renderBlock(
  block: DocBlock,
  key: number,
  ui: (typeof DOCS_UI)[Locale],
  onOpenImage: (img: LightboxImage) => void,
) {
  switch (block.type) {
    case 'p':
      return (
        <p key={key} className="text-sm leading-7 text-[var(--text-secondary)] sm:text-[15px]">
          {block.text}
        </p>
      );

    case 'callout': {
      const Icon =
        block.variant === 'tip'
          ? Lightbulb
          : block.variant === 'warning'
            ? AlertTriangle
            : Info;
      const accentClass =
        block.variant === 'tip'
          ? 'border-emerald-500/30 bg-emerald-500/5 text-emerald-400'
          : block.variant === 'warning'
            ? 'border-amber-500/30 bg-amber-500/5 text-amber-400'
            : 'border-sky-500/30 bg-sky-500/5 text-sky-400';

      return (
        <div key={key} className={`rounded-xl border p-4 ${accentClass}`}>
          <div className="flex items-center gap-2 text-xs font-semibold">
            <Icon className="h-4 w-4 shrink-0" />
            <span>{block.title}</span>
          </div>
          <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)] sm:text-sm">
            {block.body}
          </p>
        </div>
      );
    }

    case 'code':
      return (
        <CopyableCodeBlock
          key={key}
          code={block.code}
          lang={block.lang}
          copyLabel={ui.copy}
          copiedLabel={ui.copied}
        />
      );

    case 'list': {
      const Tag = block.ordered ? 'ol' : 'ul';
      return (
        <Tag
          key={key}
          className={`space-y-2 pl-5 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-[15px] ${
            block.ordered ? 'list-decimal' : 'list-disc'
          }`}
        >
          {block.items.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </Tag>
      );
    }

    case 'table':
      return (
        <div key={key} className="surface-card overflow-x-auto rounded-xl">
          <table className="w-full border-collapse text-left text-xs sm:text-sm">
            <thead>
              <tr className="border-b border-[var(--border)] bg-[var(--bg-surface)]">
                {block.headers.map((header) => (
                  <th
                    key={header}
                    className="px-4 py-2.5 font-semibold text-[var(--text-primary)]"
                  >
                    {header}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border)]">
              {block.rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {row.map((cell, cIdx) => (
                    <td
                      key={cIdx}
                      className={`px-4 py-2.5 leading-relaxed ${
                        cIdx === 0
                          ? 'font-medium text-[var(--text-primary)]'
                          : 'text-[var(--text-secondary)]'
                      }`}
                    >
                      {cell}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );

    case 'shortcuts':
      return (
        <div key={key} className="surface-card divide-y divide-[var(--border)] rounded-xl">
          {block.items.map((item) => (
            <div key={item.action} className="flex items-center justify-between gap-4 px-4 py-3">
              <span className="text-sm text-[var(--text-primary)]">{item.action}</span>
              <div className="flex shrink-0 items-center gap-1.5">
                {item.keys.map((k) => (
                  <kbd key={k} className="macos-kbd">
                    {k}
                  </kbd>
                ))}
              </div>
            </div>
          ))}
        </div>
      );

    case 'image':
      return (
        <figure key={key} className="space-y-2">
          <button
            type="button"
            onClick={() =>
              onOpenImage({ src: block.src, alt: block.alt, caption: block.caption })
            }
            className="group relative block w-full overflow-hidden rounded-2xl border border-[var(--border)] bg-zinc-950/90 p-3 text-left transition hover:border-[var(--border-strong)]"
            aria-label={ui.zoomHint}
          >
            <img
              src={block.src}
              alt={block.alt}
              className="h-auto w-full rounded-lg object-contain ring-1 ring-white/10"
            />
            <span className="absolute right-5 bottom-5 inline-flex items-center gap-1.5 rounded-lg border border-white/15 bg-black/75 px-2.5 py-1 text-[11px] font-medium text-white opacity-0 backdrop-blur-sm transition group-hover:opacity-100">
              <ZoomIn className="h-3.5 w-3.5" />
              {ui.zoomHint}
            </span>
          </button>
          {block.caption && (
            <figcaption className="text-center text-xs text-[var(--text-muted)]">
              {block.caption}
            </figcaption>
          )}
        </figure>
      );
  }
}

export function DocsView({ slug, locale, onNavigate, onOpenImage }: DocsViewProps) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const ui = DOCS_UI[locale];
  const page = DOCS[locale][slug] ?? DOCS[locale].install;

  const currentIdx = DOC_ORDER.indexOf(page.slug);
  const prevSlug = currentIdx > 0 ? DOC_ORDER[currentIdx - 1] : null;
  const nextSlug = currentIdx < DOC_ORDER.length - 1 ? DOC_ORDER[currentIdx + 1] : null;

  const sidebarContent = (
    <nav className="space-y-6 text-sm" aria-label={ui.docsLabel}>
      {DOC_GROUPS.map((group) => (
        <div key={group.id}>
          <div className="mb-2 px-2.5 text-[11px] font-semibold uppercase tracking-wider text-[var(--text-muted)]">
            {group.title[locale]}
          </div>
          <ul className="space-y-0.5">
            {group.items.map((itemSlug) => {
              const item = DOCS[locale][itemSlug];
              const active = itemSlug === page.slug;
              return (
                <li key={itemSlug}>
                  <button
                    type="button"
                    onClick={() => {
                      onNavigate(itemSlug);
                      setMobileMenuOpen(false);
                    }}
                    className={`w-full rounded-lg px-2.5 py-1.5 text-left text-[13px] transition ${
                      active
                        ? 'bg-[var(--accent)] font-medium text-[var(--accent-fg)]'
                        : 'text-[var(--text-secondary)] hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]'
                    }`}
                  >
                    {item.title}
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      ))}
    </nav>
  );

  return (
    <div className="mx-auto max-w-7xl px-4 py-8 sm:px-6 lg:py-12">
      {/* Mobile sidebar toggle */}
      <div className="mb-6 flex items-center justify-between lg:hidden">
        <button
          type="button"
          onClick={() => setMobileMenuOpen((prev) => !prev)}
          className="inline-flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2 text-xs font-medium text-[var(--text-primary)]"
        >
          {mobileMenuOpen ? <X className="h-4 w-4" /> : <Menu className="h-4 w-4" />}
          {ui.menu}
        </button>
        <a
          href="#/"
          className="text-xs font-medium text-[var(--text-secondary)] transition hover:text-[var(--text-primary)]"
        >
          ← {ui.backToHome}
        </a>
      </div>

      {mobileMenuOpen && (
        <div className="surface-card mb-6 rounded-2xl p-4 lg:hidden">{sidebarContent}</div>
      )}

      <div className="grid gap-10 lg:grid-cols-[240px_minmax(0,1fr)_200px]">
        {/* Left Grouped Sidebar */}
        <aside className="hidden lg:block">
          <div className="sticky top-24 max-h-[calc(100vh-7rem)] overflow-y-auto pr-2">
            {sidebarContent}
          </div>
        </aside>

        {/* Center Deep Content */}
        <article className="min-w-0">
          <header className="border-b border-[var(--border)] pb-6">
            <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--text-muted)]">
              <span>{ui.docsLabel}</span>
              <span>/</span>
              <span>
                {DOC_GROUPS.find((g) => g.id === page.group)?.title[locale]}
              </span>
              {page.badge && (
                <span className="ml-1 rounded-full border border-[var(--border)] bg-[var(--badge-bg)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-secondary)]">
                  {page.badge}
                </span>
              )}
            </div>
            <h1 className="mt-3 text-3xl font-semibold tracking-tight sm:text-4xl">
              {page.title}
            </h1>
            <p className="mt-3 text-base leading-relaxed text-[var(--text-secondary)]">
              {page.summary}
            </p>
          </header>

          <div className="mt-8 space-y-10">
            {page.sections.map((section) => (
              <section key={section.id} id={section.id} className="scroll-mt-24 space-y-4">
                <h2 className="text-xl font-semibold tracking-tight">{section.heading}</h2>
                {section.blocks.map((block, bIdx) =>
                  renderBlock(block, bIdx, ui, onOpenImage),
                )}
              </section>
            ))}
          </div>

          {/* Edit on GitHub */}
          <div className="mt-12 border-t border-[var(--border)] pt-6">
            <a
              href={`${REPO_URL}/tree/main/website/src/docsData.ts`}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 text-xs font-medium text-[var(--text-muted)] transition hover:text-[var(--text-primary)]"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              {ui.editOnGithub}
            </a>
          </div>

          {/* Prev / Next Navigation */}
          <div className="mt-6 grid gap-3 sm:grid-cols-2">
            {prevSlug ? (
              <button
                type="button"
                onClick={() => onNavigate(prevSlug)}
                className="surface-card flex items-center gap-3 rounded-xl p-4 text-left transition hover:border-[var(--border-strong)]"
              >
                <ArrowLeft className="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
                <div className="min-w-0">
                  <div className="text-[11px] text-[var(--text-muted)]">{ui.previous}</div>
                  <div className="truncate text-sm font-medium">{DOCS[locale][prevSlug].title}</div>
                </div>
              </button>
            ) : (
              <div />
            )}

            {nextSlug && (
              <button
                type="button"
                onClick={() => onNavigate(nextSlug)}
                className="surface-card flex items-center justify-end gap-3 rounded-xl p-4 text-right transition hover:border-[var(--border-strong)]"
              >
                <div className="min-w-0">
                  <div className="text-[11px] text-[var(--text-muted)]">{ui.next}</div>
                  <div className="truncate text-sm font-medium">{DOCS[locale][nextSlug].title}</div>
                </div>
                <ArrowRight className="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
              </button>
            )}
          </div>
        </article>

        {/* Right Sidebar: On This Page TOC */}
        <aside className="hidden lg:block">
          <div className="sticky top-24 space-y-3">
            <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--text-muted)]">
              {ui.onThisPage}
            </div>
            <ul className="space-y-2 border-l border-[var(--border)] pl-3 text-xs">
              {page.sections.map((section) => (
                <li key={section.id}>
                  <button
                    type="button"
                    onClick={() => {
                      const el = document.getElementById(section.id);
                      el?.scrollIntoView({ behavior: 'smooth', block: 'start' });
                    }}
                    className="text-left text-[var(--text-secondary)] transition hover:text-[var(--text-primary)]"
                  >
                    {section.heading}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        </aside>
      </div>
    </div>
  );
}
