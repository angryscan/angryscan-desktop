import { useState } from "react";
import type {
  DesktopPrefsDto,
  LocaleDto,
  ShellLayoutDto,
  SystemStatusDto,
  ThemeDto,
  UpdateDesktopPrefsRequest,
} from "../api/generated";
import {
  formatApiError,
  formatKeyProvider,
  formatKeySource,
  formatTransportMode,
  formatWorkspaceMode,
  useI18n,
} from "../i18n";

export interface SettingsViewProps {
  prefs: DesktopPrefsDto;
  status: SystemStatusDto | null;
  savingPrefs?: boolean;
  onUpdatePrefs: (next: UpdateDesktopPrefsRequest) => Promise<void>;
  onOpenUnlock: () => void;
  onLockKeys: () => Promise<void>;
}

function toUpdateRequest(
  prefs: DesktopPrefsDto,
  patch: Partial<UpdateDesktopPrefsRequest>,
): UpdateDesktopPrefsRequest {
  return {
    theme: patch.theme ?? prefs.theme,
    locale: patch.locale ?? prefs.locale,
    shell: patch.shell ?? prefs.shell,
    sidebar_collapsed: patch.sidebar_collapsed ?? prefs.sidebar_collapsed,
    close_to_tray: patch.close_to_tray ?? prefs.close_to_tray,
    notifications_enabled:
      patch.notifications_enabled ?? prefs.notifications_enabled,
    hide_values_on_blur: patch.hide_values_on_blur ?? prefs.hide_values_on_blur,
  };
}

export function SettingsView({
  prefs,
  status,
  savingPrefs = false,
  onUpdatePrefs,
  onOpenUnlock,
  onLockKeys,
}: SettingsViewProps) {
  const { locale, t } = useI18n();
  const [locking, setLocking] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const trayAvailable = status?.tray_available ?? false;
  const keyStatus = status?.key_status ?? null;
  const isEphemeral =
    keyStatus?.key_warning === "ephemeral_session_key" ||
    keyStatus?.key_source === "ephemeral";

  const applyPatch = async (patch: Partial<UpdateDesktopPrefsRequest>) => {
    setActionError(null);
    try {
      await onUpdatePrefs(toUpdateRequest(prefs, patch));
    } catch (err) {
      setActionError(formatApiError(locale, err));
    }
  };

  const handleLock = async () => {
    if (locking) return;
    setLocking(true);
    setActionError(null);
    try {
      await onLockKeys();
    } catch (err) {
      setActionError(formatApiError(locale, err));
    } finally {
      setLocking(false);
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-[var(--text-primary)]">
            {t.settings.title}
          </h1>
          <p className="mt-1 text-sm text-[var(--text-secondary)]">
            {t.settings.subtitle}
          </p>
        </div>
        {savingPrefs ? (
          <span className="text-xs text-[var(--text-muted)]">
            {t.settings.saving}
          </span>
        ) : null}
      </div>

      {actionError ? (
        <div
          role="alert"
          className="rounded-xl border border-[var(--danger)]/40 bg-[var(--danger-bg)] px-4 py-3 text-sm text-[var(--danger)]"
        >
          {actionError}
        </div>
      ) : null}

      {/* Appearance */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5">
        <h2 className="text-base font-semibold text-[var(--text-primary)]">
          {t.settings.appearanceTitle}
        </h2>

        <div className="mt-4 divide-y divide-[var(--border-subtle)]">
          {/* Theme */}
          <div className="flex flex-wrap items-center justify-between gap-3 py-3 first:pt-0">
            <span className="text-sm font-medium text-[var(--text-primary)]">
              {t.settings.themeLabel}
            </span>
            <div
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-0.5"
              role="group"
              aria-label={t.settings.themeLabel}
            >
              {(["dark", "light"] as ThemeDto[]).map((option) => (
                <button
                  key={option}
                  type="button"
                  aria-pressed={prefs.theme === option}
                  onClick={() => void applyPatch({ theme: option })}
                  className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
                    prefs.theme === option
                      ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  }`}
                >
                  {option === "dark"
                    ? t.settings.themeDark
                    : t.settings.themeLight}
                </button>
              ))}
            </div>
          </div>

          {/* Locale */}
          <div className="flex flex-wrap items-center justify-between gap-3 py-3">
            <span className="text-sm font-medium text-[var(--text-primary)]">
              {t.settings.localeLabel}
            </span>
            <div
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-0.5"
              role="group"
              aria-label={t.settings.localeLabel}
            >
              {(["ru", "en"] as LocaleDto[]).map((option) => (
                <button
                  key={option}
                  type="button"
                  aria-pressed={prefs.locale === option}
                  onClick={() => void applyPatch({ locale: option })}
                  className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
                    prefs.locale === option
                      ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  }`}
                >
                  {option === "ru" ? t.settings.localeRu : t.settings.localeEn}
                </button>
              ))}
            </div>
          </div>

          {/* Shell */}
          <div className="flex flex-wrap items-center justify-between gap-3 py-3">
            <span className="text-sm font-medium text-[var(--text-primary)]">
              {t.settings.shellLabel}
            </span>
            <div
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-0.5"
              role="group"
              aria-label={t.settings.shellLabel}
            >
              {(["sidebar", "topbar"] as ShellLayoutDto[]).map((option) => (
                <button
                  key={option}
                  type="button"
                  aria-pressed={prefs.shell === option}
                  onClick={() => void applyPatch({ shell: option })}
                  className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
                    prefs.shell === option
                      ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  }`}
                >
                  {option === "sidebar"
                    ? t.settings.shellSidebar
                    : t.settings.shellTopbar}
                </button>
              ))}
            </div>
          </div>

          {/* Close to tray */}
          <div className="flex items-start justify-between gap-4 py-3">
            <div className="min-w-0">
              <label
                htmlFor="pref-close-to-tray"
                className="text-sm font-medium text-[var(--text-primary)]"
              >
                {t.settings.closeToTrayLabel}
              </label>
              <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                {trayAvailable
                  ? t.settings.closeToTrayDescription
                  : t.settings.closeToTrayUnavailable}
              </p>
            </div>
            <input
              id="pref-close-to-tray"
              type="checkbox"
              checked={trayAvailable && prefs.close_to_tray}
              disabled={!trayAvailable}
              onChange={(e) =>
                void applyPatch({ close_to_tray: e.target.checked })
              }
              className="mt-1 h-4 w-4 shrink-0 accent-[var(--accent)] disabled:cursor-not-allowed disabled:opacity-50"
            />
          </div>

          {/* Notifications */}
          <div className="flex items-start justify-between gap-4 py-3">
            <div className="min-w-0">
              <label
                htmlFor="pref-notifications"
                className="text-sm font-medium text-[var(--text-primary)]"
              >
                {t.settings.notificationsLabel}
              </label>
              <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                {t.settings.notificationsDescription}
              </p>
            </div>
            <input
              id="pref-notifications"
              type="checkbox"
              checked={prefs.notifications_enabled}
              onChange={(e) =>
                void applyPatch({ notifications_enabled: e.target.checked })
              }
              className="mt-1 h-4 w-4 shrink-0 accent-[var(--accent)]"
            />
          </div>

          {/* Hide values on blur */}
          <div className="flex items-start justify-between gap-4 py-3 last:pb-0">
            <div className="min-w-0">
              <label
                htmlFor="pref-hide-on-blur"
                className="text-sm font-medium text-[var(--text-primary)]"
              >
                {t.settings.hideValuesOnBlurLabel}
              </label>
              <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                {t.settings.hideValuesOnBlurDescription}
              </p>
            </div>
            <input
              id="pref-hide-on-blur"
              type="checkbox"
              checked={prefs.hide_values_on_blur}
              onChange={(e) =>
                void applyPatch({ hide_values_on_blur: e.target.checked })
              }
              className="mt-1 h-4 w-4 shrink-0 accent-[var(--accent)]"
            />
          </div>
        </div>
      </section>

      {/* Key */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h2 className="text-base font-semibold text-[var(--text-primary)]">
            {t.key.sectionTitle}
          </h2>
          {keyStatus?.provider === "passphrase" ? (
            keyStatus.unlocked ? (
              <button
                type="button"
                onClick={() => void handleLock()}
                disabled={locking}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
              >
                {locking ? t.key.locking : t.key.lockAction}
              </button>
            ) : (
              <button
                type="button"
                onClick={onOpenUnlock}
                className="rounded-lg bg-[var(--accent)] px-3 py-1.5 text-xs font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-hover)]"
              >
                {t.key.unlockAction}
              </button>
            )
          ) : null}
        </div>

        {isEphemeral ? (
          <div
            role="alert"
            className="mt-3 rounded-lg border border-[var(--warning)]/40 bg-[var(--warning-bg)] px-4 py-3 text-xs text-[var(--warning)]"
          >
            <p className="font-semibold">{t.key.ephemeralWarningTitle}</p>
            <p className="mt-1">{t.key.ephemeralWarningBody}</p>
          </div>
        ) : null}

        <dl className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-3">
            <dt className="text-xs text-[var(--text-muted)]">
              {t.key.statusLabel}
            </dt>
            <dd className="mt-1 text-sm font-medium text-[var(--text-primary)]">
              {keyStatus
                ? keyStatus.unlocked
                  ? t.key.statusUnlocked
                  : t.key.statusLocked
                : "—"}
            </dd>
          </div>

          <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-3">
            <dt className="text-xs text-[var(--text-muted)]">
              {t.key.providerLabel}
            </dt>
            <dd className="mt-1 text-sm font-medium text-[var(--text-primary)]">
              {keyStatus
                ? formatKeyProvider(locale, keyStatus.provider)
                : "—"}
            </dd>
          </div>

          <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-3">
            <dt className="text-xs text-[var(--text-muted)]">
              {t.key.sourceLabel}
            </dt>
            <dd className="mt-1 text-sm font-medium text-[var(--text-primary)]">
              {keyStatus
                ? formatKeySource(locale, keyStatus.key_source)
                : "—"}
            </dd>
          </div>
        </dl>
      </section>

      {/* About */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5">
        <h2 className="text-base font-semibold text-[var(--text-primary)]">
          {t.settings.aboutTitle}
        </h2>

        <dl className="mt-4 divide-y divide-[var(--border-subtle)] text-sm">
          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5 first:pt-0">
            <dt className="text-[var(--text-secondary)]">
              {t.settings.versionLabel}
            </dt>
            <dd className="font-mono text-xs text-[var(--text-primary)]">
              {status ? `v${status.version}` : "—"}
            </dd>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5">
            <dt className="text-[var(--text-secondary)]">
              {t.settings.dataDirLabel}
            </dt>
            <dd className="max-w-full truncate font-mono text-xs text-[var(--text-primary)]">
              {status?.data_dir ?? "—"}
            </dd>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5">
            <dt className="text-[var(--text-secondary)]">
              {t.settings.workspaceModeLabel}
            </dt>
            <dd className="text-[var(--text-primary)]">
              {status
                ? formatWorkspaceMode(locale, status.workspace_mode)
                : "—"}
            </dd>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5">
            <dt className="text-[var(--text-secondary)]">
              {t.settings.transportLabel}
            </dt>
            <dd className="text-[var(--text-primary)]">
              {status ? formatTransportMode(locale, status.transport) : "—"}
            </dd>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 py-2.5 last:pb-0">
            <dt className="text-[var(--text-secondary)]">
              {t.settings.trayStatusLabel}
            </dt>
            <dd className="text-[var(--text-primary)]">
              {status
                ? status.tray_available
                  ? t.settings.trayAvailable
                  : t.settings.trayUnavailable
                : "—"}
            </dd>
          </div>
        </dl>
      </section>
    </div>
  );
}
