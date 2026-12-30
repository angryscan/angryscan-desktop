import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { formatApiError, useI18n } from "../i18n";

export interface UnlockModalProps {
  open: boolean;
  onClose: () => void;
  onUnlock: (passphrase: string) => Promise<void>;
}

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])';

export function UnlockModal({ open, onClose, onUnlock }: UnlockModalProps) {
  const { locale, t } = useI18n();
  const [passphrase, setPassphrase] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [errorText, setErrorText] = useState<string | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);

  const handleClose = useCallback(() => {
    setPassphrase("");
    setErrorText(null);
    onClose();
  }, [onClose]);

  useEffect(() => {
    if (!open) return;
    const previousFocus = document.activeElement as HTMLElement | null;

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !submitting) {
        event.preventDefault();
        handleClose();
        return;
      }
      if (event.key === "Tab" && dialogRef.current) {
        const focusable = Array.from(
          dialogRef.current.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (event.shiftKey && document.activeElement === first) {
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
  }, [open, submitting, handleClose]);

  if (!open) return null;

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (!passphrase || submitting) return;

    setSubmitting(true);
    setErrorText(null);
    const secret = passphrase;
    setPassphrase("");

    try {
      await onUnlock(secret);
      onClose();
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="unlock-modal-title"
    >
      <div
        ref={dialogRef}
        className="w-full max-w-md rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-6 shadow-xl"
      >
        <h2
          id="unlock-modal-title"
          className="text-lg font-semibold text-[var(--text-primary)]"
        >
          {t.key.unlockModalTitle}
        </h2>
        <p className="mt-1.5 text-sm text-[var(--text-secondary)]">
          {t.key.unlockModalDescription}
        </p>

        <form onSubmit={handleSubmit} className="mt-4 space-y-4">
          <div>
            <label
              htmlFor="unlock-passphrase-input"
              className="block text-xs font-medium text-[var(--text-secondary)]"
            >
              {t.key.passphraseLabel}
            </label>
            <input
              id="unlock-passphrase-input"
              type="password"
              autoComplete="off"
              autoFocus
              value={passphrase}
              onChange={(e) => setPassphrase(e.target.value)}
              placeholder={t.key.passphrasePlaceholder}
              disabled={submitting}
              className="mt-1.5 w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-2 text-sm text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
          </div>

          {errorText ? (
            <div
              role="alert"
              className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-2 text-xs text-[var(--danger)]"
            >
              {errorText}
            </div>
          ) : null}

          <div className="flex items-center justify-end gap-2 pt-1">
            <button
              type="button"
              onClick={handleClose}
              disabled={submitting}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-4 py-2 text-sm font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            >
              {t.key.cancel}
            </button>
            <button
              type="submit"
              disabled={submitting || passphrase.length === 0}
              className="rounded-lg bg-[var(--accent)] px-4 py-2 text-sm font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
            >
              {submitting ? t.key.unlocking : t.key.unlockSubmit}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
