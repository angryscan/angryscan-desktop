import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type { ApiClient } from "../api/client";
import type { DialogAdapter } from "../api/dialogs";
import type {
  ScanListItemDto,
  ScanOverviewDto,
  ScanStatusDto,
  SseEventDto,
} from "../api/generated";
import {
  formatApiError,
  formatBytes,
  formatDurationSecs,
  formatScanStatus,
  useI18n,
} from "../i18n";
import { FsBrowserModal } from "./FsBrowserModal";

export type ScanProgressEvent = Extract<
  SseEventDto,
  { type: "scan_progress" }
>;

export interface ScansViewProps {
  client: ApiClient;
  dialogs: DialogAdapter;
  liveProgressByUlid: Record<string, ScanProgressEvent>;
  scansRevision?: number;
  autoLoad?: boolean;
  onScansChanged?: () => void;
}

function clampPct(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(100, value));
}

function formatTimestamp(locale: string, epochMs: number): string {
  try {
    return new Intl.DateTimeFormat(locale === "ru" ? "ru-RU" : "en-US", {
      dateStyle: "short",
      timeStyle: "short",
    }).format(new Date(epochMs));
  } catch {
    return new Date(epochMs).toISOString();
  }
}

function statusBadgeClass(status: ScanStatusDto): string {
  switch (status) {
    case "running":
      return "border-[var(--accent)]/40 bg-[var(--accent)]/15 text-[var(--accent)]";
    case "paused":
    case "interrupted":
      return "border-[var(--warning)]/40 bg-[var(--warning-bg)] text-[var(--warning)]";
    case "completed":
      return "border-[var(--success)]/40 bg-[var(--success-bg)] text-[var(--success)]";
    case "failed":
      return "border-[var(--danger)]/40 bg-[var(--danger-bg)] text-[var(--danger)]";
    case "cancelled":
      return "border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)]";
  }
}

export function ScansView({
  client,
  dialogs,
  liveProgressByUlid,
  scansRevision = 0,
  autoLoad = true,
  onScansChanged,
}: ScansViewProps) {
  const { locale, t } = useI18n();
  const [scans, setScans] = useState<ScanListItemDto[]>([]);
  const [loading, setLoading] = useState(autoLoad);
  const [errorText, setErrorText] = useState<string | null>(null);

  const [targets, setTargets] = useState<string[]>([]);
  const [displayName, setDisplayName] = useState("");
  const [fastScan, setFastScan] = useState(false);
  const [starting, setStarting] = useState(false);
  const [fsModalOpen, setFsModalOpen] = useState(false);

  const [busyScanUlid, setBusyScanUlid] = useState<string | null>(null);
  const [expandedOverview, setExpandedOverview] = useState<
    Record<string, ScanOverviewDto>
  >({});
  const [loadingOverviewUlid, setLoadingOverviewUlid] = useState<string | null>(
    null,
  );

  const requestIdRef = useRef(0);
  const prevRevisionRef = useRef(scansRevision);

  const addTargets = useCallback((paths: string[]) => {
    setTargets((prev) => {
      const next = [...prev];
      for (const raw of paths) {
        const trimmed = raw.trim();
        if (trimmed && !next.includes(trimmed)) {
          next.push(trimmed);
        }
      }
      return next;
    });
  }, []);

  const loadScans = useCallback(
    async (clearError = true) => {
      const reqId = ++requestIdRef.current;
      setLoading(true);
      if (clearError) {
        setErrorText(null);
      }
      try {
        const res = await client.listScans();
        if (requestIdRef.current !== reqId) return;
        setScans(res.items);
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
    const isRevisionBump = prevRevisionRef.current !== scansRevision;
    prevRevisionRef.current = scansRevision;
    if (!autoLoad) {
      setLoading(false);
      return;
    }
    void loadScans(!isRevisionBump);
    return () => {
      requestIdRef.current += 1;
    };
  }, [autoLoad, loadScans, scansRevision]);

  useEffect(() => {
    if (!dialogs.supportsNativeDialogs) return;
    let active = true;
    let unlisten: (() => void) | undefined;

    void dialogs
      .onFileDrop((paths) => {
        if (active) addTargets(paths);
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {
        // Ignore drag-drop listener setup errors in non-native environments.
      });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [dialogs, addTargets]);

  const handleAddFolderClick = async () => {
    setErrorText(null);
    if (dialogs.supportsNativeDialogs) {
      try {
        const picked = await dialogs.pickDirectories();
        if (picked.length > 0) {
          addTargets(picked);
        }
      } catch (err) {
        setErrorText(formatApiError(locale, err));
      }
      return;
    }
    setFsModalOpen(true);
  };

  const handleRemoveTarget = (target: string) => {
    setTargets((prev) => prev.filter((item) => item !== target));
  };

  const handleStartScan = async (event: FormEvent) => {
    event.preventDefault();
    if (targets.length === 0 || starting) return;

    setStarting(true);
    setErrorText(null);
    try {
      const trimmedName = displayName.trim();
      await client.startScan({
        targets,
        display_name: trimmedName ? trimmedName : null,
        profile_selector: null,
        fast_scan: fastScan,
      });
      setTargets([]);
      setDisplayName("");
      setFastScan(false);
      onScansChanged?.();
      await loadScans();
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setStarting(false);
    }
  };

  const runScanAction = async (
    ulid: string,
    action: () => Promise<unknown>,
  ) => {
    if (busyScanUlid !== null) return;
    setBusyScanUlid(ulid);
    setErrorText(null);
    try {
      await action();
      setExpandedOverview((prev) => {
        if (!(ulid in prev)) return prev;
        const copy = { ...prev };
        delete copy[ulid];
        return copy;
      });
      onScansChanged?.();
      await loadScans();
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setBusyScanUlid(null);
    }
  };

  const handleToggleOverview = async (ulid: string) => {
    if (ulid in expandedOverview) {
      setExpandedOverview((prev) => {
        const copy = { ...prev };
        delete copy[ulid];
        return copy;
      });
      return;
    }

    setLoadingOverviewUlid(ulid);
    setErrorText(null);
    try {
      const overview = await client.getScanOverview(ulid);
      setExpandedOverview((prev) => ({ ...prev, [ulid]: overview }));
    } catch (err) {
      setErrorText(formatApiError(locale, err));
    } finally {
      setLoadingOverviewUlid((curr) => (curr === ulid ? null : curr));
    }
  };

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-2xl font-semibold tracking-tight text-[var(--text-primary)]">
          {t.scans.title}
        </h1>
        <p className="mt-1 text-sm text-[var(--text-secondary)]">
          {t.scans.subtitle}
        </p>
      </div>

      {errorText ? (
        <div
          role="alert"
          className="rounded-xl border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-4 py-3 text-sm text-[var(--danger)]"
        >
          {errorText}
        </div>
      ) : null}

      {/* New scan form */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5">
        <h2 className="text-base font-semibold text-[var(--text-primary)]">
          {t.scans.newScanTitle}
        </h2>

        <form onSubmit={(e) => void handleStartScan(e)} className="mt-4 space-y-4">
          <div>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                {t.scans.targetsLabel}
              </span>
              <button
                type="button"
                disabled={starting}
                onClick={() => void handleAddFolderClick()}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
              >
                {t.scans.addFolder}
              </button>
            </div>

            <div className="mt-2 rounded-lg border border-dashed border-[var(--border-strong)] bg-[var(--bg-elevated)] p-3">
              {targets.length === 0 ? (
                <p className="text-xs text-[var(--text-muted)]">
                  {dialogs.supportsNativeDialogs
                    ? t.scans.dropZoneHint
                    : t.scans.noTargetsSelected}
                </p>
              ) : (
                <ul className="space-y-1.5">
                  {targets.map((target) => (
                    <li
                      key={target}
                      className="flex items-center justify-between gap-2 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5"
                    >
                      <span className="min-w-0 truncate font-mono text-xs text-[var(--text-primary)]">
                        {target}
                      </span>
                      <button
                        type="button"
                        aria-label={t.scans.removeTarget(target)}
                        onClick={() => handleRemoveTarget(target)}
                        disabled={starting}
                        className="shrink-0 rounded px-1.5 py-0.5 text-xs text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--danger)]"
                      >
                        ✕
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <div>
              <label
                htmlFor="scan-display-name"
                className="block text-xs font-medium text-[var(--text-secondary)]"
              >
                {t.scans.displayNameLabel}
              </label>
              <input
                id="scan-display-name"
                type="text"
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
                placeholder={t.scans.displayNamePlaceholder}
                disabled={starting}
                className="mt-1.5 w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-2 text-sm text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
            </div>

            <div className="flex items-end pb-2">
              <label className="flex items-center gap-2 text-sm text-[var(--text-primary)]">
                <input
                  type="checkbox"
                  checked={fastScan}
                  onChange={(e) => setFastScan(e.target.checked)}
                  disabled={starting}
                  className="h-4 w-4 accent-[var(--accent)]"
                />
                <span>{t.scans.fastScanLabel}</span>
              </label>
            </div>
          </div>

          <div className="flex justify-end">
            <button
              type="submit"
              disabled={starting || targets.length === 0}
              className="rounded-lg bg-[var(--accent)] px-4 py-2 text-sm font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
            >
              {starting ? t.scans.starting : t.scans.startScan}
            </button>
          </div>
        </form>
      </section>

      {/* Scans list */}
      <section className="space-y-3">
        {loading && scans.length === 0 ? (
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6 text-sm text-[var(--text-muted)]">
            {t.shell.loading}
          </div>
        ) : scans.length === 0 ? (
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6 text-sm text-[var(--text-secondary)]">
            {t.scans.emptyState}
          </div>
        ) : (
          scans.map((scan) => {
            const live = liveProgressByUlid[scan.scan_ulid];
            const effectiveStatus: ScanStatusDto = live?.status ?? scan.status;
            const isBusy = busyScanUlid === scan.scan_ulid;
            const title = scan.display_name ?? scan.scan_ulid;
            const overview = expandedOverview[scan.scan_ulid];
            const isLoadingOverview = loadingOverviewUlid === scan.scan_ulid;

            const scannedCount = live?.scanned_objects ?? scan.objects_scanned;
            const affectedCount =
              live?.affected_objects ?? scan.objects_affected;
            const erroredCount = live?.errored_objects ?? scan.objects_errored;
            const findingsCount = live?.total_findings ?? scan.total_findings;

            const showLiveProgress =
              live !== undefined &&
              (effectiveStatus === "running" || effectiveStatus === "paused");
            const pct = live ? clampPct(live.weighted_progress_pct) : 0;
            const mbPerSec = live ? live.bytes_per_sec / (1024 * 1024) : 0;

            return (
              <article
                key={scan.scan_ulid}
                className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="truncate text-base font-semibold text-[var(--text-primary)]">
                        {title}
                      </h3>
                      <span
                        className={`rounded-full border px-2.5 py-0.5 text-[11px] font-medium ${statusBadgeClass(effectiveStatus)}`}
                      >
                        {formatScanStatus(locale, effectiveStatus)}
                      </span>
                    </div>

                    <p className="mt-1 text-xs text-[var(--text-muted)]">
                      {t.scans.createdAtLabel}:{" "}
                      {formatTimestamp(locale, scan.created_at_ms)}
                    </p>

                    {scan.targets.length > 0 ? (
                      <div className="mt-2 flex flex-wrap items-center gap-1.5 text-xs">
                        <span className="text-[var(--text-muted)]">
                          {t.scans.targetsHeading}:
                        </span>
                        {scan.targets.map((target) => (
                          <span
                            key={target}
                            className="rounded border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-secondary)]"
                          >
                            {target}
                          </span>
                        ))}
                      </div>
                    ) : null}
                  </div>

                  {/* Controls */}
                  <div className="flex shrink-0 flex-wrap items-center gap-2">
                    {effectiveStatus === "running" ? (
                      <>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() =>
                            void runScanAction(scan.scan_ulid, () =>
                              client.pauseScan(scan.scan_ulid),
                            )
                          }
                          className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                        >
                          {t.scans.pause}
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() =>
                            void runScanAction(scan.scan_ulid, () =>
                              client.cancelScan(scan.scan_ulid),
                            )
                          }
                          className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-1.5 text-xs font-medium text-[var(--danger)] hover:opacity-90 disabled:opacity-50"
                        >
                          {t.scans.cancel}
                        </button>
                      </>
                    ) : null}

                    {effectiveStatus === "paused" ||
                    effectiveStatus === "interrupted" ? (
                      <>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() =>
                            void runScanAction(scan.scan_ulid, () =>
                              client.resumeScan(scan.scan_ulid),
                            )
                          }
                          className="rounded-lg bg-[var(--accent)] px-3 py-1.5 text-xs font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)] disabled:opacity-50"
                        >
                          {t.scans.resume}
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() =>
                            void runScanAction(scan.scan_ulid, () =>
                              client.deleteScan(scan.scan_ulid),
                            )
                          }
                          className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-1.5 text-xs font-medium text-[var(--danger)] hover:opacity-90 disabled:opacity-50"
                        >
                          {t.scans.delete}
                        </button>
                      </>
                    ) : null}

                    {effectiveStatus === "completed" ||
                    effectiveStatus === "cancelled" ||
                    effectiveStatus === "failed" ? (
                      <>
                        <button
                          type="button"
                          disabled={isLoadingOverview}
                          onClick={() =>
                            void handleToggleOverview(scan.scan_ulid)
                          }
                          className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
                        >
                          {isLoadingOverview
                            ? t.scans.loadingDetails
                            : overview
                              ? t.scans.hideDetails
                              : t.scans.details}
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() =>
                            void runScanAction(scan.scan_ulid, () =>
                              client.deleteScan(scan.scan_ulid),
                            )
                          }
                          className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-3 py-1.5 text-xs font-medium text-[var(--danger)] hover:opacity-90 disabled:opacity-50"
                        >
                          {t.scans.delete}
                        </button>
                      </>
                    ) : null}
                  </div>
                </div>

                {/* Live byte progress */}
                {showLiveProgress ? (
                  <div className="mt-4 space-y-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-3">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                      <span className="font-semibold text-[var(--text-primary)]">
                        {pct.toFixed(1)}%
                      </span>
                      <div className="flex flex-wrap items-center gap-3 text-[var(--text-secondary)]">
                        <span>
                          {mbPerSec.toFixed(1)} {t.scans.speedUnitsMbPerSec}
                        </span>
                        <span>
                          {live.files_per_sec.toFixed(1)}{" "}
                          {t.scans.speedUnitsFilesPerSec}
                        </span>
                        <span>
                          {t.scans.etaLabel}:{" "}
                          {formatDurationSecs(locale, live.eta_secs)}
                        </span>
                      </div>
                    </div>

                    <div
                      role="progressbar"
                      aria-label={title}
                      aria-valuenow={Math.round(pct)}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]"
                    >
                      <div
                        className="h-full rounded-full bg-[var(--accent)] transition-[width] duration-150"
                        style={{ width: `${pct}%` }}
                      />
                    </div>

                    {live.active_objects.length > 0 ? (
                      <div className="pt-1">
                        <p className="text-[11px] font-medium text-[var(--text-muted)]">
                          {t.scans.activeObjectsLabel}:
                        </p>
                        <ul className="mt-1 space-y-1">
                          {live.active_objects.map((obj, idx) => (
                            <li
                              key={`${obj.display_label}:${idx}`}
                              className="flex items-center justify-between gap-2 text-xs text-[var(--text-secondary)]"
                            >
                              <span className="min-w-0 truncate font-mono">
                                {obj.display_label}
                              </span>
                              <span className="shrink-0 text-[11px] text-[var(--text-muted)]">
                                {obj.total_bytes !== null
                                  ? `${formatBytes(locale, obj.bytes_read)} / ${formatBytes(locale, obj.total_bytes)}`
                                  : formatBytes(locale, obj.bytes_read)}
                              </span>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                  </div>
                ) : null}

                {/* Counters */}
                <dl className="mt-4 grid grid-cols-2 gap-2.5 sm:grid-cols-4">
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2">
                    <dt className="text-[11px] text-[var(--text-muted)]">
                      {t.scans.scannedLabel}
                    </dt>
                    <dd className="mt-0.5 text-sm font-semibold text-[var(--text-primary)]">
                      {scannedCount}
                    </dd>
                  </div>
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2">
                    <dt className="text-[11px] text-[var(--text-muted)]">
                      {t.scans.affectedLabel}
                    </dt>
                    <dd className="mt-0.5 text-sm font-semibold text-[var(--text-primary)]">
                      {affectedCount}
                    </dd>
                  </div>
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2">
                    <dt className="text-[11px] text-[var(--text-muted)]">
                      {t.scans.erroredLabel}
                    </dt>
                    <dd className="mt-0.5 text-sm font-semibold text-[var(--text-primary)]">
                      {erroredCount}
                    </dd>
                  </div>
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2">
                    <dt className="text-[11px] text-[var(--text-muted)]">
                      {t.scans.findingsLabel}
                    </dt>
                    <dd className="mt-0.5 text-sm font-semibold text-[var(--text-primary)]">
                      {findingsCount}
                    </dd>
                  </div>
                </dl>

                {/* Expanded detailed overview */}
                {overview ? (
                  <dl className="mt-3 grid grid-cols-2 gap-2.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-3 text-xs sm:grid-cols-4">
                    <div>
                      <dt className="text-[var(--text-muted)]">
                        {t.scans.discoveredLabel}
                      </dt>
                      <dd className="mt-0.5 font-medium text-[var(--text-primary)]">
                        {overview.objects_discovered}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--text-muted)]">
                        {t.scans.skippedLabel}
                      </dt>
                      <dd className="mt-0.5 font-medium text-[var(--text-primary)]">
                        {overview.objects_skipped}
                      </dd>
                    </div>
                    <div>
                      <dt className="text-[var(--text-muted)]">
                        {t.scans.bytesScannedLabel}
                      </dt>
                      <dd className="mt-0.5 font-medium text-[var(--text-primary)]">
                        {formatBytes(locale, overview.bytes_scanned)}
                      </dd>
                    </div>
                    {overview.finished_at_ms !== null ? (
                      <div>
                        <dt className="text-[var(--text-muted)]">
                          {t.scans.finishedAtLabel}
                        </dt>
                        <dd className="mt-0.5 font-medium text-[var(--text-primary)]">
                          {formatTimestamp(locale, overview.finished_at_ms)}
                        </dd>
                      </div>
                    ) : null}
                  </dl>
                ) : null}
              </article>
            );
          })
        )}
      </section>

      <FsBrowserModal
        open={fsModalOpen}
        client={client}
        onSelect={(selectedPath) => addTargets([selectedPath])}
        onClose={() => setFsModalOpen(false)}
      />
    </div>
  );
}
