import type { ReactNode } from "react";
import type { KeyStatusDto, ShellLayoutDto } from "../api/generated";
import type { SseConnectionStatus } from "../api/sse";
import { useI18n } from "../i18n";
import type { ScanProgressEvent } from "./ScansView";

export type NavSection = "scans" | "packs" | "settings";

export interface ShellProps {
  activeNav: NavSection;
  onSelectNav: (nav: NavSection) => void;
  shellLayout: ShellLayoutDto;
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
  keyStatus: KeyStatusDto | null;
  onOpenUnlock: () => void;
  activeScanCount: number;
  activeScanProgress?: ScanProgressEvent | null;
  sseStatus: SseConnectionStatus;
  sessionExpired: boolean;
  children: ReactNode;
}

export function Shell({
  activeNav,
  onSelectNav,
  shellLayout,
  sidebarCollapsed,
  onToggleSidebar,
  keyStatus,
  onOpenUnlock,
  activeScanCount,
  activeScanProgress = null,
  sseStatus,
  sessionExpired,
  children,
}: ShellProps) {
  const { t } = useI18n();

  if (sessionExpired) {
    return (
      <div
        className="flex h-full w-full items-center justify-center bg-[var(--bg-app)] p-6 text-[var(--text-primary)]"
        role="alert"
      >
        <div className="w-full max-w-lg rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-8 shadow-lg">
          <div className="mb-3 inline-flex rounded-full bg-[var(--danger-bg)] px-3 py-1 text-xs font-semibold text-[var(--danger)]">
            401
          </div>
          <h1 className="text-xl font-semibold text-[var(--text-primary)]">
            {t.shell.sessionExpiredTitle}
          </h1>
          <p className="mt-3 text-sm text-[var(--text-secondary)]">
            {t.shell.sessionExpiredDescription}
          </p>
          <p className="mt-2 text-sm text-[var(--text-muted)]">
            {t.shell.sessionExpiredHint}
          </p>
        </div>
      </div>
    );
  }

  const navItems: Array<{ id: NavSection; label: string; short: string }> = [
    { id: "scans", label: t.nav.scans, short: "S" },
    { id: "packs", label: t.nav.packs, short: "P" },
    { id: "settings", label: t.nav.settings, short: "⚙" },
  ];

  const isKeyUnknown = keyStatus === null;
  const isEphemeral =
    keyStatus?.key_warning === "ephemeral_session_key" ||
    keyStatus?.key_source === "ephemeral";
  const isLocked = keyStatus !== null && !keyStatus.unlocked;

  const keyBadgeLabel = isKeyUnknown
    ? t.shell.keyUnknown
    : isLocked
      ? t.shell.keyLocked
      : isEphemeral
        ? t.shell.keyEphemeralShort
        : t.shell.keyUnlocked;

  const keyBadgeStyle = isKeyUnknown
    ? "bg-[var(--bg-elevated)] text-[var(--text-muted)] border-[var(--border-subtle)]"
    : isLocked
      ? "bg-[var(--danger-bg)] text-[var(--danger)] border-[var(--danger)]/30"
      : isEphemeral
        ? "bg-[var(--warning-bg)] text-[var(--warning)] border-[var(--warning)]/30"
        : "bg-[var(--success-bg)] text-[var(--success)] border-[var(--success)]/30";

  const collapsedKeyIcon = isKeyUnknown ? "—" : isLocked ? "🔒" : "🔑";

  const livePct =
    activeScanProgress && Number.isFinite(activeScanProgress.weighted_progress_pct)
      ? Math.max(0, Math.min(100, Math.round(activeScanProgress.weighted_progress_pct)))
      : null;

  const activeScanLabel =
    livePct !== null
      ? t.shell.activeScanProgress(livePct)
      : activeScanCount > 0
        ? t.shell.activeScansCount(activeScanCount)
        : t.shell.activeScansNone;

  const showSseBanner =
    sseStatus === "reconnecting" || sseStatus === "disconnected";

  const handleKeyBadgeClick = () => {
    if (isLocked) {
      onOpenUnlock();
    } else {
      onSelectNav("settings");
    }
  };

  const sseBanner = showSseBanner ? (
    <div
      role="status"
      aria-live="polite"
      className="flex shrink-0 items-center justify-center gap-2 border-b border-[var(--warning)]/30 bg-[var(--warning-bg)] px-4 py-2 text-xs font-medium text-[var(--warning)]"
    >
      <span
        className="inline-block h-2 w-2 rounded-full bg-[var(--warning)]"
        aria-hidden="true"
      />
      <span>
        {sseStatus === "reconnecting"
          ? t.shell.sseReconnecting
          : t.shell.sseDisconnected}
      </span>
    </div>
  ) : null;

  if (shellLayout === "topbar") {
    return (
      <div
        className="flex h-full w-full flex-col overflow-hidden bg-[var(--bg-app)] text-[var(--text-primary)]"
        data-shell="topbar"
      >
        {sseBanner}
        <header className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate text-sm font-semibold tracking-tight text-[var(--text-primary)]">
              {t.appName}
            </span>
          </div>

          <nav
            aria-label={t.nav.primaryAriaLabel}
            className="flex shrink-0 items-center gap-1 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-1"
          >
            {navItems.map((item) => {
              const active = activeNav === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => onSelectNav(item.id)}
                  aria-current={active ? "page" : undefined}
                  className={`rounded-full px-3.5 py-1.5 text-xs font-medium transition-colors ${
                    active
                      ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {item.label}
                </button>
              );
            })}
          </nav>

          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => onSelectNav("scans")}
              className="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            >
              <span>{activeScanLabel}</span>
              {livePct !== null ? (
                <span
                  className="inline-block h-1.5 w-12 overflow-hidden rounded-full bg-[var(--bg-surface)]"
                  aria-hidden="true"
                >
                  <span
                    className="block h-full rounded-full bg-[var(--accent)]"
                    style={{ width: `${livePct}%` }}
                  />
                </span>
              ) : null}
            </button>

            <button
              type="button"
              onClick={handleKeyBadgeClick}
              className={`rounded-lg border px-2.5 py-1 text-xs font-medium ${keyBadgeStyle}`}
            >
              {keyBadgeLabel}
            </button>
          </div>
        </header>

        <main className="app-scroll-area min-h-0 min-w-0 flex-1 p-6">
          <div className="mx-auto w-full max-w-5xl">{children}</div>
        </main>
      </div>
    );
  }

  return (
    <div
      className="flex h-full w-full flex-col overflow-hidden bg-[var(--bg-app)] text-[var(--text-primary)]"
      data-shell="sidebar"
    >
      {sseBanner}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <aside
          className={`flex shrink-0 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-surface)] transition-[width] duration-150 ${
            sidebarCollapsed ? "w-16" : "w-60"
          }`}
          data-collapsed={sidebarCollapsed ? "true" : "false"}
        >
          <div
            className={`flex items-center border-b border-[var(--border-subtle)] py-3 ${
              sidebarCollapsed ? "justify-center px-2" : "justify-between gap-2 px-3"
            }`}
          >
            {!sidebarCollapsed ? (
              <span className="truncate text-sm font-semibold tracking-tight text-[var(--text-primary)]">
                {t.appName}
              </span>
            ) : null}
            <button
              type="button"
              onClick={onToggleSidebar}
              aria-label={
                sidebarCollapsed
                  ? t.nav.expandSidebar
                  : t.nav.collapseSidebar
              }
              title={
                sidebarCollapsed
                  ? t.nav.expandSidebar
                  : t.nav.collapseSidebar
              }
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {sidebarCollapsed ? "»" : "«"}
            </button>
          </div>

          <nav
            aria-label={t.nav.primaryAriaLabel}
            className="flex flex-1 flex-col gap-1 p-2"
          >
            {navItems.map((item) => {
              const active = activeNav === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => onSelectNav(item.id)}
                  aria-current={active ? "page" : undefined}
                  aria-label={sidebarCollapsed ? item.label : undefined}
                  title={sidebarCollapsed ? item.label : undefined}
                  className={`flex items-center rounded-lg px-3 py-2 text-left text-sm font-medium transition-colors ${
                    sidebarCollapsed ? "justify-center" : "gap-2.5"
                  } ${
                    active
                      ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {sidebarCollapsed ? item.short : item.label}
                </button>
              );
            })}
          </nav>

          <div className="flex flex-col gap-2 border-t border-[var(--border-subtle)] p-2.5">
            <button
              type="button"
              onClick={() => onSelectNav("scans")}
              aria-label={sidebarCollapsed ? activeScanLabel : undefined}
              title={activeScanLabel}
              className={`truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] ${
                sidebarCollapsed ? "text-center" : "text-left"
              }`}
            >
              {sidebarCollapsed ? (
                livePct !== null ? (
                  `${livePct}%`
                ) : (
                  String(activeScanCount)
                )
              ) : (
                <span className="flex flex-col gap-1">
                  <span className="truncate">{activeScanLabel}</span>
                  {livePct !== null ? (
                    <span
                      className="block h-1 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]"
                      aria-hidden="true"
                    >
                      <span
                        className="block h-full rounded-full bg-[var(--accent)]"
                        style={{ width: `${livePct}%` }}
                      />
                    </span>
                  ) : null}
                </span>
              )}
            </button>

            <button
              type="button"
              onClick={handleKeyBadgeClick}
              aria-label={sidebarCollapsed ? keyBadgeLabel : undefined}
              title={keyBadgeLabel}
              className={`truncate rounded-lg border px-2.5 py-1.5 text-xs font-medium ${
                sidebarCollapsed ? "text-center" : "text-left"
              } ${keyBadgeStyle}`}
            >
              {sidebarCollapsed ? collapsedKeyIcon : keyBadgeLabel}
            </button>
          </div>
        </aside>

        <main className="app-scroll-area min-h-0 min-w-0 flex-1 p-6">
          <div className="mx-auto w-full max-w-5xl">{children}</div>
        </main>
      </div>
    </div>
  );
}
