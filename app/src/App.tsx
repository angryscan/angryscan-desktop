import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiClient, defaultIsTauri } from "./api/client";
import type {
  DesktopPrefsDto,
  SseEventDto,
  SystemStatusDto,
  TransportModeDto,
  UpdateDesktopPrefsRequest,
} from "./api/generated";
import {
  connectEvents,
  type SseConnection,
  type SseConnectionStatus,
} from "./api/sse";
import { SettingsView } from "./components/SettingsView";
import { Shell, type NavSection } from "./components/Shell";
import { UnlockModal } from "./components/UnlockModal";
import { I18nProvider } from "./i18n/I18nProvider";
import { useI18n } from "./i18n";

export interface AppProps {
  initialStatus?: SystemStatusDto | null;
  initialPrefs?: DesktopPrefsDto;
  initialNav?: NavSection;
  apiClient?: ApiClient;
  autoConnect?: boolean;
}

const DEFAULT_PREFS: DesktopPrefsDto = {
  schema_version: 1,
  theme: "dark",
  locale: "ru",
  shell: "sidebar",
  sidebar_collapsed: false,
  close_to_tray: true,
  notifications_enabled: true,
  hide_values_on_blur: true,
};

function PlaceholderSection({ section }: { section: "scans" | "packs" }) {
  const { t } = useI18n();
  const title = section === "scans" ? t.scans.title : t.packs.title;
  const description =
    section === "scans"
      ? t.scans.placeholderDescription
      : t.packs.placeholderDescription;

  return (
    <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6">
      <h1 className="text-2xl font-semibold tracking-tight text-[var(--text-primary)]">
        {title}
      </h1>
      <p className="mt-2 text-sm text-[var(--text-secondary)]">{description}</p>
    </section>
  );
}

export function App({
  initialStatus = null,
  initialPrefs = DEFAULT_PREFS,
  initialNav = "scans",
  apiClient,
  autoConnect,
}: AppProps) {
  const client = useMemo(() => apiClient ?? new ApiClient(), [apiClient]);
  const shouldConnect = autoConnect ?? initialStatus === null;

  const [status, setStatus] = useState<SystemStatusDto | null>(initialStatus);
  const [prefs, setPrefs] = useState<DesktopPrefsDto>(initialPrefs);
  const [activeNav, setActiveNav] = useState<NavSection>(initialNav);
  const [sseStatus, setSseStatus] = useState<SseConnectionStatus>("connecting");
  const [sessionExpired, setSessionExpired] = useState(false);
  const [unlockModalOpen, setUnlockModalOpen] = useState(false);
  const [savingPrefs, setSavingPrefs] = useState(false);

  const sseHandleRef = useRef<SseConnection | null>(null);
  const sessionExpiredRef = useRef(false);
  const prefsLoadedRef = useRef(initialStatus !== null);
  const prefsRef = useRef<DesktopPrefsDto>(initialPrefs);
  const prefsRequestIdRef = useRef(0);
  const pendingPrefsSavesRef = useRef(0);

  prefsRef.current = prefs;

  const transport: TransportModeDto =
    status?.transport ?? (defaultIsTauri() ? "tauri" : "web");

  useEffect(() => {
    document.documentElement.dataset.theme = prefs.theme;
    document.documentElement.lang = prefs.locale;
  }, [prefs.theme, prefs.locale]);

  const handleSessionExpired = useCallback(() => {
    sessionExpiredRef.current = true;
    setSessionExpired(true);
    setUnlockModalOpen(false);
    sseHandleRef.current?.close();
    sseHandleRef.current = null;
  }, []);

  const refreshStatus = useCallback(async () => {
    try {
      const nextStatus = await client.getSystemStatus();
      setStatus(nextStatus);
    } catch {
      // Handled by client callbacks (401/423) or SSE reconnect banner.
    }
  }, [client]);

  const refreshOnReconnect = useCallback(async () => {
    await refreshStatus();
    if (!prefsLoadedRef.current) {
      try {
        const loadedPrefs = await client.getDesktopPrefs();
        prefsLoadedRef.current = true;
        setPrefs(loadedPrefs);
      } catch {
        // Keep current prefs if reload fails.
      }
    }
  }, [client, refreshStatus]);

  useEffect(() => {
    client.setSessionCallbacks({
      onSessionExpired: handleSessionExpired,
      onWorkspaceLocked: () => {
        if (!sessionExpiredRef.current) {
          setUnlockModalOpen(true);
        }
      },
    });
  }, [client, handleSessionExpired]);

  useEffect(() => {
    if (!shouldConnect) {
      setSseStatus("connected");
      return;
    }

    let cancelled = false;

    const handleSseEvent = (event: SseEventDto) => {
      if (cancelled) return;
      if (event.type === "key_status_changed") {
        setStatus((prev) =>
          prev ? { ...prev, key_status: event.key_status } : prev,
        );
      } else if (event.type === "packs_changed") {
        setStatus((prev) =>
          prev ? { ...prev, packs_count: event.packs_count } : prev,
        );
      } else if (event.type === "scan_state_changed") {
        void refreshStatus();
      }
    };

    const start = async () => {
      try {
        await client.init();
      } catch {
        if (!cancelled && !sessionExpiredRef.current) {
          setSseStatus("disconnected");
        }
        return;
      }
      if (cancelled || sessionExpiredRef.current) return;

      try {
        const [loadedStatus, loadedPrefs] = await Promise.all([
          client.getSystemStatus(),
          client.getDesktopPrefs(),
        ]);
        if (cancelled || sessionExpiredRef.current) return;
        prefsLoadedRef.current = true;
        setStatus(loadedStatus);
        setPrefs(loadedPrefs);
      } catch {
        // Continue to SSE so reconnect can recover status/prefs once host responds.
      }

      if (cancelled || sessionExpiredRef.current) return;

      sseHandleRef.current = connectEvents(client, {
        onEvent: handleSseEvent,
        onStatusChange: (next) => {
          if (!cancelled) setSseStatus(next);
        },
        onReconnected: () => {
          if (!cancelled) void refreshOnReconnect();
        },
        onSessionExpired: () => {
          if (!cancelled) handleSessionExpired();
        },
      });
    };

    void start();

    return () => {
      cancelled = true;
      sseHandleRef.current?.close();
      sseHandleRef.current = null;
    };
  }, [client, shouldConnect, refreshStatus, refreshOnReconnect, handleSessionExpired]);

  const handleUpdatePrefs = useCallback(
    async (next: UpdateDesktopPrefsRequest) => {
      const requestId = ++prefsRequestIdRef.current;
      const previous = prefsRef.current;
      const optimistic: DesktopPrefsDto = { ...previous, ...next };
      prefsRef.current = optimistic;
      setPrefs(optimistic);

      pendingPrefsSavesRef.current += 1;
      setSavingPrefs(true);
      try {
        const saved = await client.updateDesktopPrefs(next);
        if (prefsRequestIdRef.current === requestId) {
          prefsRef.current = saved;
          setPrefs(saved);
        }
      } catch (err) {
        if (prefsRequestIdRef.current === requestId) {
          prefsRef.current = previous;
          setPrefs(previous);
        }
        throw err;
      } finally {
        pendingPrefsSavesRef.current = Math.max(
          0,
          pendingPrefsSavesRef.current - 1,
        );
        if (pendingPrefsSavesRef.current === 0) {
          setSavingPrefs(false);
        }
      }
    },
    [client],
  );

  const handleToggleSidebar = useCallback(() => {
    const current = prefsRef.current;
    const nextReq: UpdateDesktopPrefsRequest = {
      theme: current.theme,
      locale: current.locale,
      shell: current.shell,
      sidebar_collapsed: !current.sidebar_collapsed,
      close_to_tray: current.close_to_tray,
      notifications_enabled: current.notifications_enabled,
      hide_values_on_blur: current.hide_values_on_blur,
    };
    void handleUpdatePrefs(nextReq).catch(() => {
      // Optimistic toggle is rolled back in handleUpdatePrefs if PUT fails.
    });
  }, [handleUpdatePrefs]);

  const handleUnlock = useCallback(
    async (passphrase: string) => {
      const res = await client.unlockKeys(passphrase);
      setStatus((prev) =>
        prev ? { ...prev, key_status: res.key_status } : prev,
      );
    },
    [client],
  );

  const handleLock = useCallback(async () => {
    const res = await client.lockKeys();
    setStatus((prev) =>
      prev ? { ...prev, key_status: res.key_status } : prev,
    );
  }, [client]);

  return (
    <I18nProvider locale={prefs.locale}>
      <div
        className="h-full w-full overflow-hidden"
        data-theme={prefs.theme}
        data-transport={transport}
      >
        <Shell
          activeNav={activeNav}
          onSelectNav={setActiveNav}
          shellLayout={prefs.shell}
          sidebarCollapsed={prefs.sidebar_collapsed}
          onToggleSidebar={handleToggleSidebar}
          keyStatus={status?.key_status ?? null}
          onOpenUnlock={() => setUnlockModalOpen(true)}
          activeScanCount={status?.active_scan_ulids.length ?? 0}
          sseStatus={sseStatus}
          sessionExpired={sessionExpired}
        >
          {activeNav === "settings" ? (
            <SettingsView
              prefs={prefs}
              status={status}
              savingPrefs={savingPrefs}
              onUpdatePrefs={handleUpdatePrefs}
              onOpenUnlock={() => setUnlockModalOpen(true)}
              onLockKeys={handleLock}
            />
          ) : (
            <PlaceholderSection section={activeNav} />
          )}
        </Shell>

        <UnlockModal
          open={unlockModalOpen && !sessionExpired}
          onClose={() => setUnlockModalOpen(false)}
          onUnlock={handleUnlock}
        />
      </div>
    </I18nProvider>
  );
}

export default App;
