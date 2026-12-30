import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type FormEvent,
} from "react";
import { ApiError, type ApiClient } from "../api/client";
import type { PackInfoDto } from "../api/generated";
import {
  formatApiError,
  formatBytes,
  formatPackOrigin,
  useI18n,
} from "../i18n";

export const MAX_ADSPACK_BYTES = 16_842_816;
const MAX_PUBKEY_FILE_BYTES = 4096;
const PUBKEY_HEX_RE = /^[0-9a-fA-F]{64}$/;

export interface PacksViewProps {
  client: ApiClient;
  packsRevision?: number;
  autoLoad?: boolean;
  onPacksChanged?: () => void;
}

interface PendingTrustImport {
  bytes: ArrayBuffer;
  keyIdHex: string;
}

async function readFileAsArrayBuffer(file: File): Promise<ArrayBuffer> {
  if (typeof file.arrayBuffer === "function") {
    return file.arrayBuffer();
  }
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(reader.error ?? new Error("Failed to read file"));
    reader.readAsArrayBuffer(file);
  });
}

async function readFileAsText(file: File): Promise<string> {
  if (typeof file.text === "function") {
    return file.text();
  }
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(reader.error ?? new Error("Failed to read file"));
    reader.readAsText(file);
  });
}

export function PacksView({
  client,
  packsRevision = 0,
  autoLoad = true,
  onPacksChanged,
}: PacksViewProps) {
  const { locale, t } = useI18n();
  const [packs, setPacks] = useState<PackInfoDto[]>([]);
  const [loading, setLoading] = useState(autoLoad);
  const [errorText, setErrorText] = useState<string | null>(null);
  const [noticeText, setNoticeText] = useState<string | null>(null);

  const [importing, setImporting] = useState(false);
  const [pendingTrust, setPendingTrust] = useState<PendingTrustImport | null>(
    null,
  );
  const [pubkeyHex, setPubkeyHex] = useState("");
  const [pubkeyError, setPubkeyError] = useState<string | null>(null);

  const [confirmDeleteFile, setConfirmDeleteFile] = useState<string | null>(
    null,
  );
  const [deletingFile, setDeletingFile] = useState<string | null>(null);

  const packFileInputRef = useRef<HTMLInputElement>(null);
  const pubFileInputRef = useRef<HTMLInputElement>(null);
  const requestIdRef = useRef(0);
  const prevRevisionRef = useRef(packsRevision);

  const loadPacks = useCallback(
    async (clearError = true) => {
      const reqId = ++requestIdRef.current;
      setLoading(true);
      if (clearError) {
        setErrorText(null);
      }
      try {
        const res = await client.listPacks(locale);
        if (requestIdRef.current !== reqId) return;
        setPacks(res.items);
      } catch (err) {
        if (requestIdRef.current !== reqId) return;
        setErrorText(formatApiError(locale, err));
      } finally {
        if (requestIdRef.current === reqId) {
          setLoading(false);
        }
      }
    },
    [client, locale],
  );

  useEffect(() => {
    const isRevisionBump = prevRevisionRef.current !== packsRevision;
    prevRevisionRef.current = packsRevision;
    if (!autoLoad) {
      setLoading(false);
      return;
    }
    void loadPacks(!isRevisionBump);
    return () => {
      requestIdRef.current += 1;
    };
  }, [autoLoad, loadPacks, packsRevision]);

  const handlePackFileChange = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;

    setErrorText(null);
    setNoticeText(null);
    setPendingTrust(null);
    setPubkeyHex("");
    setPubkeyError(null);

    if (file.size > MAX_ADSPACK_BYTES) {
      setErrorText(t.packs.fileTooLarge);
      return;
    }

    setImporting(true);
    try {
      const bytes = await readFileAsArrayBuffer(file);
      if (bytes.byteLength > MAX_ADSPACK_BYTES) {
        setErrorText(t.packs.fileTooLarge);
        return;
      }

      try {
        const res = await client.importPack(bytes, undefined, locale);
        const importedName = res.imported.display_name ?? res.imported.pack_id;
        setNoticeText(t.packs.importSuccess(importedName));
        onPacksChanged?.();
        await loadPacks();
      } catch (err) {
        if (
          err instanceof ApiError &&
          err.status === 422 &&
          err.code === "pack_untrusted_key" &&
          err.details.key_id_hex
        ) {
          setPendingTrust({
            bytes,
            keyIdHex: err.details.key_id_hex,
          });
        } else {
          setErrorText(formatApiError(locale, err));
        }
      }
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setImporting(false);
    }
  };

  const handlePubFileChange = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;

    if (file.size > MAX_PUBKEY_FILE_BYTES) {
      setPubkeyError(t.packs.pubkeyInvalid);
      return;
    }

    try {
      const raw = (await readFileAsText(file)).trim();
      if (!PUBKEY_HEX_RE.test(raw)) {
        setPubkeyError(t.packs.pubkeyInvalid);
        return;
      }
      setPubkeyHex(raw.toLowerCase());
      setPubkeyError(null);
    } catch {
      setPubkeyError(t.packs.pubkeyInvalid);
    }
  };

  const handleTrustSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (!pendingTrust || importing) return;

    const normalized = pubkeyHex.trim().toLowerCase();
    if (!PUBKEY_HEX_RE.test(normalized)) {
      setPubkeyError(t.packs.pubkeyInvalid);
      return;
    }

    setImporting(true);
    setErrorText(null);
    setPubkeyError(null);
    try {
      const res = await client.importPack(
        pendingTrust.bytes,
        normalized,
        locale,
      );
      const importedName = res.imported.display_name ?? res.imported.pack_id;
      const msg = res.trust_added
        ? `${t.packs.importSuccess(importedName)} ${t.packs.trustAddedNotice}`
        : t.packs.importSuccess(importedName);
      setNoticeText(msg);
      setPendingTrust(null);
      setPubkeyHex("");
      onPacksChanged?.();
      await loadPacks();
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setImporting(false);
    }
  };

  const handleDeletePack = async (fileName: string) => {
    if (deletingFile !== null) return;
    setDeletingFile(fileName);
    setErrorText(null);
    setNoticeText(null);
    try {
      await client.deletePack(fileName);
      setConfirmDeleteFile(null);
      onPacksChanged?.();
      await loadPacks();
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setDeletingFile(null);
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-[var(--text-primary)]">
            {t.packs.title}
          </h1>
          <p className="mt-1 text-sm text-[var(--text-secondary)]">
            {t.packs.subtitle}
          </p>
        </div>

        <div className="flex items-center gap-2">
          <input
            ref={packFileInputRef}
            type="file"
            accept=".adspack"
            aria-label={t.packs.importButton}
            onChange={(e) => void handlePackFileChange(e)}
            className="hidden"
          />
          <button
            type="button"
            disabled={importing}
            onClick={() => packFileInputRef.current?.click()}
            className="rounded-lg bg-[var(--accent)] px-3.5 py-2 text-xs font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
          >
            {importing ? t.packs.importing : t.packs.importButton}
          </button>
          <button
            type="button"
            disabled={loading}
            onClick={() => void loadPacks()}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            {t.packs.refresh}
          </button>
        </div>
      </div>

      {errorText ? (
        <div
          role="alert"
          className="rounded-xl border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-4 py-3 text-sm text-[var(--danger)]"
        >
          {errorText}
        </div>
      ) : null}

      {noticeText ? (
        <div
          role="status"
          aria-live="polite"
          className="rounded-xl border border-[var(--success)]/40 bg-[var(--success-bg)] px-4 py-3 text-sm text-[var(--success)]"
        >
          {noticeText}
        </div>
      ) : null}

      {pendingTrust ? (
        <section
          aria-label={t.packs.untrustedTitle}
          className="rounded-xl border border-[var(--warning)]/40 bg-[var(--bg-surface)] p-5"
        >
          <h2 className="text-base font-semibold text-[var(--text-primary)]">
            {t.packs.untrustedTitle}
          </h2>
          <p className="mt-1.5 text-sm text-[var(--text-secondary)]">
            {t.packs.untrustedKeyPrompt(pendingTrust.keyIdHex)}
          </p>

          <form onSubmit={(e) => void handleTrustSubmit(e)} className="mt-4 space-y-3">
            <div>
              <label
                htmlFor="pack-trust-pubkey"
                className="block text-xs font-medium text-[var(--text-secondary)]"
              >
                {t.packs.pubkeyLabel}
              </label>
              <div className="mt-1.5 flex flex-wrap items-center gap-2">
                <input
                  id="pack-trust-pubkey"
                  type="text"
                  value={pubkeyHex}
                  onChange={(e) => {
                    setPubkeyHex(e.target.value);
                    setPubkeyError(null);
                  }}
                  placeholder={t.packs.pubkeyPlaceholder}
                  disabled={importing}
                  className="min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-2 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                />
                <input
                  ref={pubFileInputRef}
                  type="file"
                  accept=".pub,.txt"
                  aria-label={t.packs.loadPubFile}
                  onChange={(e) => void handlePubFileChange(e)}
                  className="hidden"
                />
                <button
                  type="button"
                  disabled={importing}
                  onClick={() => pubFileInputRef.current?.click()}
                  className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                >
                  {t.packs.loadPubFile}
                </button>
              </div>
              {pubkeyError ? (
                <p
                  role="alert"
                  className="mt-1.5 text-xs text-[var(--danger)]"
                >
                  {pubkeyError}
                </p>
              ) : null}
            </div>

            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                disabled={importing}
                onClick={() => {
                  setPendingTrust(null);
                  setPubkeyHex("");
                  setPubkeyError(null);
                }}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3.5 py-2 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                {t.packs.cancelTrust}
              </button>
              <button
                type="submit"
                disabled={importing || pubkeyHex.trim().length === 0}
                className="rounded-lg bg-[var(--accent)] px-3.5 py-2 text-xs font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
              >
                {importing ? t.packs.importing : t.packs.trustAndImport}
              </button>
            </div>
          </form>
        </section>
      ) : null}

      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        {loading && packs.length === 0 ? (
          <p className="p-6 text-sm text-[var(--text-muted)]">
            {t.shell.loading}
          </p>
        ) : packs.length === 0 ? (
          <p className="p-6 text-sm text-[var(--text-secondary)]">
            {t.packs.emptyState}
          </p>
        ) : (
          <ul className="divide-y divide-[var(--border-subtle)]">
            {packs.map((pack) => {
              const title = pack.display_name ?? pack.pack_id;
              const isConfirming = confirmDeleteFile === pack.file_name;
              const isDeleting = deletingFile === pack.file_name;

              return (
                <li
                  key={`${pack.origin}:${pack.file_name}:${pack.pack_id}`}
                  className="p-5"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="text-base font-semibold text-[var(--text-primary)]">
                          {title}
                        </h2>
                        <span className="font-mono text-xs text-[var(--text-muted)]">
                          {pack.pack_id}
                        </span>
                        <span
                          className={`rounded-full border px-2 py-0.5 text-[11px] font-medium ${
                            pack.trusted
                              ? "border-[var(--success)]/30 bg-[var(--success-bg)] text-[var(--success)]"
                              : "border-[var(--warning)]/30 bg-[var(--warning-bg)] text-[var(--warning)]"
                          }`}
                        >
                          {pack.trusted
                            ? t.packs.trustedBadge
                            : t.packs.untrustedBadge}
                        </span>
                      </div>

                      {pack.description ? (
                        <p className="mt-1 text-sm text-[var(--text-secondary)]">
                          {pack.description}
                        </p>
                      ) : null}

                      <dl className="mt-3 flex flex-wrap gap-x-5 gap-y-1.5 text-xs text-[var(--text-secondary)]">
                        <div>
                          <dt className="inline text-[var(--text-muted)]">
                            {t.packs.versionLabel}:{" "}
                          </dt>
                          <dd className="inline font-mono text-[var(--text-primary)]">
                            {pack.version}
                          </dd>
                        </div>
                        <div>
                          <dt className="inline text-[var(--text-muted)]">
                            {t.packs.detectorsLabel}:{" "}
                          </dt>
                          <dd className="inline font-medium text-[var(--text-primary)]">
                            {pack.detector_count}
                          </dd>
                        </div>
                        <div>
                          <dt className="inline text-[var(--text-muted)]">
                            {t.packs.sizeLabel}:{" "}
                          </dt>
                          <dd className="inline text-[var(--text-primary)]">
                            {formatBytes(locale, pack.size_bytes)}
                          </dd>
                        </div>
                        <div>
                          <dt className="inline text-[var(--text-muted)]">
                            {t.packs.originLabel}:{" "}
                          </dt>
                          <dd className="inline text-[var(--text-primary)]">
                            {formatPackOrigin(locale, pack.origin)}
                          </dd>
                        </div>
                        {pack.publisher ? (
                          <div>
                            <dt className="inline text-[var(--text-muted)]">
                              {t.packs.publisherLabel}:{" "}
                            </dt>
                            <dd className="inline text-[var(--text-primary)]">
                              {pack.publisher}
                            </dd>
                          </div>
                        ) : null}
                      </dl>
                    </div>

                    {pack.deletable ? (
                      <div className="flex shrink-0 items-center gap-2">
                        {isConfirming ? (
                          <>
                            <span className="text-xs text-[var(--text-secondary)]">
                              {t.packs.deleteConfirmPrompt(title)}
                            </span>
                            <button
                              type="button"
                              disabled={isDeleting}
                              onClick={() =>
                                void handleDeletePack(pack.file_name)
                              }
                              className="rounded-lg border border-[var(--danger)]/50 bg-[var(--danger-bg)] px-3 py-1.5 text-xs font-semibold text-[var(--danger)] hover:opacity-90 disabled:opacity-50"
                            >
                              {isDeleting
                                ? t.packs.deleting
                                : t.packs.confirmDelete}
                            </button>
                            <button
                              type="button"
                              disabled={isDeleting}
                              onClick={() => setConfirmDeleteFile(null)}
                              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                            >
                              {t.packs.cancelDelete}
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            disabled={deletingFile !== null}
                            onClick={() => setConfirmDeleteFile(pack.file_name)}
                            className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-1.5 text-xs font-medium text-[var(--danger)] hover:opacity-90 disabled:opacity-50"
                          >
                            {t.packs.deleteAction}
                          </button>
                        )}
                      </div>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}
