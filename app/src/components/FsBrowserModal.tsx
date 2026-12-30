import { useEffect, useRef } from "react";
import type { ApiClient } from "../api/client";
import { useFsBrowser } from "../api/dialogs";
import { formatApiError, useI18n } from "../i18n";

export interface FsBrowserModalProps {
  open: boolean;
  client: ApiClient;
  onSelect: (path: string) => void;
  onClose: () => void;
}

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])';

export function FsBrowserModal({
  open,
  client,
  onSelect,
  onClose,
}: FsBrowserModalProps) {
  const { locale, t } = useI18n();
  const browser = useFsBrowser(client, open);
  const dialogRef = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);

  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const previousFocus = document.activeElement as HTMLElement | null;

    if (dialogRef.current) {
      const firstFocusable =
        dialogRef.current.querySelector<HTMLElement>(FOCUSABLE_SELECTOR);
      if (firstFocusable) {
        firstFocusable.focus();
      } else {
        dialogRef.current.focus();
      }
    }

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
        return;
      }
      if (event.key === "Tab" && dialogRef.current) {
        const focusable = Array.from(
          dialogRef.current.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (!dialogRef.current.contains(document.activeElement)) {
          event.preventDefault();
          (event.shiftKey ? last : first).focus();
        } else if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first.focus();
        }
      }
    };

    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
      previousFocus?.focus?.();
    };
  }, [open]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="fs-browser-title"
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="flex max-h-[80vh] w-full max-w-2xl flex-col rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-5 shadow-xl"
      >
        <div className="flex items-center justify-between gap-3">
          <h2
            id="fs-browser-title"
            className="text-base font-semibold text-[var(--text-primary)]"
          >
            {t.fsBrowser.title}
          </h2>
          <label className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
            <input
              type="checkbox"
              checked={browser.showHidden}
              onChange={(e) => browser.setShowHidden(e.target.checked)}
              className="h-3.5 w-3.5 accent-[var(--accent)]"
            />
            {t.fsBrowser.showHidden}
          </label>
        </div>

        <div className="mt-3 flex items-center gap-2">
          <button
            type="button"
            onClick={() => void browser.goUp()}
            disabled={!browser.listing?.parent || browser.loading}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            {t.fsBrowser.up}
          </button>
          <div className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 font-mono text-xs text-[var(--text-secondary)]">
            {browser.listing?.path ?? "—"}
          </div>
        </div>

        {browser.listing && browser.listing.roots.length > 1 ? (
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            <span className="text-xs text-[var(--text-muted)]">
              {t.fsBrowser.rootsLabel}:
            </span>
            {browser.listing.roots.map((root) => (
              <button
                key={root}
                type="button"
                onClick={() => void browser.navigate(root)}
                className="rounded border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                {root}
              </button>
            ))}
          </div>
        ) : null}

        {browser.error ? (
          <div
            role="alert"
            className="mt-3 rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-2 text-xs text-[var(--danger)]"
          >
            {formatApiError(locale, browser.error)}
          </div>
        ) : null}

        <div className="app-scroll-area mt-3 min-h-48 flex-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-1.5">
          {browser.loading ? (
            <p className="p-3 text-xs text-[var(--text-muted)]">
              {t.shell.loading}
            </p>
          ) : browser.listing && browser.listing.entries.length > 0 ? (
            <ul className="space-y-0.5">
              {browser.listing.entries.map((entry) => (
                <li key={entry.path}>
                  <button
                    type="button"
                    onClick={() => {
                      if (entry.is_dir) {
                        void browser.navigate(entry.path);
                      } else {
                        onSelect(entry.path);
                        onClose();
                      }
                    }}
                    className="flex w-full items-center justify-between rounded-md px-2.5 py-1.5 text-left text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                  >
                    <span className="truncate">
                      {entry.is_dir ? "📁 " : "📄 "}
                      {entry.name}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="p-3 text-xs text-[var(--text-muted)]">
              {t.fsBrowser.emptyDir}
            </p>
          )}
        </div>

        {browser.listing?.truncated ? (
          <p className="mt-2 text-xs text-[var(--text-muted)]">
            {t.fsBrowser.truncatedNotice}
          </p>
        ) : null}

        <div className="mt-4 flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-4 py-2 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
          >
            {t.fsBrowser.cancel}
          </button>
          <button
            type="button"
            disabled={!browser.listing}
            onClick={() => {
              if (browser.listing) {
                onSelect(browser.listing.path);
                onClose();
              }
            }}
            className="rounded-lg bg-[var(--accent)] px-4 py-2 text-xs font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
          >
            {t.fsBrowser.selectFolder}
          </button>
        </div>
      </div>
    </div>
  );
}
