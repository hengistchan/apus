import { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { FileText, Hash, Search, X } from 'lucide-react';
import { DOCS, DOCS_UI, DOC_GROUPS, type DocSlug } from '../docsData';
import type { Locale } from '../i18n';

interface SearchItem {
  slug: DocSlug;
  sectionId?: string;
  title: string;
  subtitle: string;
  groupTitle: string;
  isHeading: boolean;
}

interface SearchModalProps {
  open: boolean;
  locale: Locale;
  onClose: () => void;
  onSelect: (slug: DocSlug, sectionId?: string) => void;
}

export function SearchModal({ open, locale, onClose, onSelect }: SearchModalProps) {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const ui = DOCS_UI[locale];

  const allItems = useMemo<SearchItem[]>(() => {
    const items: SearchItem[] = [];
    for (const group of DOC_GROUPS) {
      const groupTitle = group.title[locale];
      for (const slug of group.items) {
        const page = DOCS[locale][slug];
        items.push({
          slug,
          title: page.title,
          subtitle: page.summary,
          groupTitle,
          isHeading: false,
        });
        for (const section of page.sections) {
          items.push({
            slug,
            sectionId: section.id,
            title: section.heading,
            subtitle: page.title,
            groupTitle,
            isHeading: true,
          });
        }
      }
    }
    return items;
  }, [locale]);

  const results = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      return allItems.filter((item) => !item.isHeading);
    }
    return allItems.filter(
      (item) =>
        item.title.toLowerCase().includes(q) ||
        item.subtitle.toLowerCase().includes(q) ||
        item.groupTitle.toLowerCase().includes(q) ||
        item.slug.toLowerCase().includes(q),
    );
  }, [allItems, query]);

  useEffect(() => {
    if (open) {
      setQuery('');
      setActiveIndex(0);
      window.setTimeout(() => inputRef.current?.focus(), 20);
    }
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      } else if (e.key === 'ArrowDown') {
        e.preventDefault();
        setActiveIndex((prev) => (results.length ? (prev + 1) % results.length : 0));
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        setActiveIndex((prev) =>
          results.length ? (prev - 1 + results.length) % results.length : 0,
        );
      } else if (e.key === 'Enter' && results[activeIndex]) {
        e.preventDefault();
        const item = results[activeIndex];
        onSelect(item.slug, item.sectionId);
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, results, activeIndex, onClose, onSelect]);

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          key="search-backdrop"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.15 }}
          onClick={onClose}
          className="fixed inset-0 z-[95] flex items-start justify-center bg-black/60 px-4 pt-[12vh] backdrop-blur-sm"
          role="dialog"
          aria-modal="true"
          aria-label={ui.searchButton}
        >
          <motion.div
            initial={{ opacity: 0, scale: 0.97, y: -8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -8 }}
            transition={{ duration: 0.16, ease: 'easeOut' }}
            onClick={(e) => e.stopPropagation()}
            className="surface-card w-full max-w-xl overflow-hidden rounded-2xl shadow-2xl"
          >
            <div className="flex items-center gap-3 border-b border-[var(--border)] px-4 py-3">
              <Search className="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
              <input
                ref={inputRef}
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={ui.searchPlaceholder}
                className="w-full bg-transparent text-sm text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
              />
              <button
                type="button"
                onClick={onClose}
                className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--text-muted)] transition hover:text-[var(--text-primary)]"
                aria-label={ui.close}
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="max-h-[52vh] overflow-y-auto p-2">
              {results.length === 0 ? (
                <div className="px-4 py-10 text-center text-sm text-[var(--text-muted)]">
                  {ui.searchEmpty}
                </div>
              ) : (
                <ul className="space-y-0.5">
                  {results.slice(0, 24).map((item, idx) => {
                    const selected = idx === activeIndex;
                    return (
                      <li key={`${item.slug}-${item.sectionId ?? 'page'}`}>
                        <button
                          type="button"
                          onMouseEnter={() => setActiveIndex(idx)}
                          onClick={() => {
                            onSelect(item.slug, item.sectionId);
                            onClose();
                          }}
                          className={`flex w-full items-start gap-3 rounded-xl px-3 py-2.5 text-left transition ${
                            selected
                              ? 'bg-[var(--accent)] text-[var(--accent-fg)]'
                              : 'text-[var(--text-primary)] hover:bg-[var(--bg-surface)]'
                          }`}
                        >
                          {item.isHeading ? (
                            <Hash className="mt-0.5 h-4 w-4 shrink-0 opacity-70" />
                          ) : (
                            <FileText className="mt-0.5 h-4 w-4 shrink-0 opacity-70" />
                          )}
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2">
                              <span className="truncate text-sm font-medium">{item.title}</span>
                              <span
                                className={`shrink-0 text-[10px] font-medium ${
                                  selected ? 'opacity-75' : 'text-[var(--text-muted)]'
                                }`}
                              >
                                {item.groupTitle}
                              </span>
                            </div>
                            <p
                              className={`mt-0.5 truncate text-xs ${
                                selected ? 'opacity-80' : 'text-[var(--text-secondary)]'
                              }`}
                            >
                              {item.subtitle}
                            </p>
                          </div>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>

            <div className="border-t border-[var(--border)] px-4 py-2 text-[11px] text-[var(--text-muted)]">
              {ui.searchHint}
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
