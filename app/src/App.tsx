import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiClient, defaultIsTauri } from "./api/client";
import { createDialogAdapter, type DialogAdapter } from "./api/dialogs";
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
import { PacksView } from "./components/PacksView";
import { ScansView, type ScanProgressEvent } from "./components/ScansView";
import { SettingsView } from "./components/SettingsView";
import { Shell, type NavSection } from "./components/Shell";
import { UnlockModal } from "./components/UnlockModal";
import { I18nProvider } from "./i18n/I18nProvider";

export interface AppProps {
  initialStatus?: SystemStatusDto | null;
  initialPrefs?: DesktopPrefsDto;
  initialNav?: NavSection;
  apiClient?: ApiClient;
  dialogAdapter?: DialogAdapter;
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

export function App({
  initialStatus = null,
  initialPrefs = DEFAULT_PREFS,
  initialNav = "scans",
  apiClient,
  dialogAdapter,
  autoConnect,
}: AppProps) {
  const client = useMemo(() => apiClient ?? new ApiClient(), [apiClient]);
  const dialogs = useMemo(
    () => dialogAdapter ?? createDialogAdapter(),
    [dialogAdapter],
  );
  const shouldConnect = autoConnect ?? initialStatus === null;

  const [status, setStatus] = useState<SystemStatusDto | null>(initialStatus);
  const [prefs, setPrefs] = useState<DesktopPrefsDto>(initialPrefs);
  const [activeNav, setActiveNav] = useState<NavSection>(initialNav);
  const [sseStatus, setSseStatus] = useState<SseConnectionStatus>("connecting");
  const [sessionExpired, setSessionExpired] = useState(false);
  const [unlockModalOpen, setUnlockModalOpen] = useState(false);
  const [savingPrefs, setSavingPrefs] = useState(false);
  const [clientReady, setClientReady] = useState(false);
  const [packsRevision, setPacksRevision] = useState(0);
  const [scansRevision, setScansRevision] = useState(0);
  const [liveProgressByUlid, setLiveProgressByUlid] = useState<
    Record<string, ScanProgressEvent>
  >({});

  const sseHandleRef = useRef<SseConnection | null>(null);
  const sessionExpiredRef = useRef(false);
  const statusRef = useRef<SystemStatusDto | null>(initialStatus);
  const prefsLoadedRef = useRef(initialStatus !== null);
  const prefsRef = useRef<DesktopPrefsDto>(initialPrefs);
  const lastSavedPrefsRef = useRef<DesktopPrefsDto>(initialPrefs);
  const prefsRequestIdRef = useRef(0);
  const pendingPrefsSavesRef = useRef(0);
  const prefsSaveChainRef = useRef<Promise<void>>(Promise.resolve());
  const reconnectRefreshPromiseRef = useRef<Promise<void> | null>(null);

  statusRef.current = status;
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
      statusRef.current = nextStatus;
      setStatus(nextStatus);
    } catch {
      // Handled by client callbacks (401/423) or SSE reconnect banner.
    }
  }, [client]);

  const refreshOnReconnect = useCallback(() => {
    if (reconnectRefreshPromiseRef.current) {
      return reconnectRefreshPromiseRef.current;
    }

    const task = (async () => {
      await refreshStatus();
      if (!prefsLoadedRef.current && pendingPrefsSavesRef.current === 0) {
        const reqIdAtStart = prefsRequestIdRef.current;
        try {
          const loadedPrefs = await client.getDesktopPrefs();
          prefsLoadedRef.current = true;
          if (
            prefsRequestIdRef.current === reqIdAtStart &&
            pendingPrefsSavesRef.current === 0
          ) {
            lastSavedPrefsRef.current = loadedPrefs;
            prefsRef.current = loadedPrefs;
            setPrefs(loadedPrefs);
          }
        } catch {
          // Keep current prefs if reload fails.
        }
      }
    })().finally(() => {
      reconnectRefreshPromiseRef.current = null;
    });

    reconnectRefreshPromiseRef.current = task;
    return task;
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
        setPacksRevision((n) => n + 1);
      } else if (event.type === "scan_progress") {
        setLiveProgressByUlid((prev) => ({
          ...prev,
          [event.scan_ulid]: event,
        }));
      } else if (event.type === "scan_state_changed") {
        if (event.status !== "running") {
          setLiveProgressByUlid((prev) => {
            if (!(event.scan_ulid in prev)) return prev;
            const copy = { ...prev };
            delete copy[event.scan_ulid];
            return copy;
          });
        }
        setScansRevision((n) => n + 1);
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
      setClientReady(true);

      const prefsReqIdAtStart = prefsRequestIdRef.current;
      const [statusResult, prefsResult] = await Promise.allSettled([
        client.getSystemStatus(),
        client.getDesktopPrefs(),
      ]);
      if (cancelled || sessionExpiredRef.current) return;

      if (statusResult.status === "fulfilled") {
        statusRef.current = statusResult.value;
        setStatus(statusResult.value);
      }
      if (prefsResult.status === "fulfilled") {
        prefsLoadedRef.current = true;
        if (
          prefsRequestIdRef.current === prefsReqIdAtStart &&
          pendingPrefsSavesRef.current === 0
        ) {
          lastSavedPrefsRef.current = prefsResult.value;
          prefsRef.current = prefsResult.value;
          setPrefs(prefsResult.value);
        }
      }

      if (cancelled || sessionExpiredRef.current) return;

      sseHandleRef.current = connectEvents(client, {
        onEvent: handleSseEvent,
        onStatusChange: (next) => {
          if (cancelled) return;
          setSseStatus(next);
          if (
            next === "connected" &&
            (statusRef.current === null || !prefsLoadedRef.current)
          ) {
            void refreshOnReconnect();
          }
        },
        onReconnected: () => {
          if (cancelled) return;
          setLiveProgressByUlid({});
          void refreshOnReconnect();
          setPacksRevision((n) => n + 1);
          setScansRevision((n) => n + 1);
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
      const optimistic: DesktopPrefsDto = { ...prefsRef.current, ...next };
      prefsRef.current = optimistic;
      setPrefs(optimistic);

      pendingPrefsSavesRef.current += 1;
      setSavingPrefs(true);

      const runSave = async () => {
        try {
          const saved = await client.updateDesktopPrefs(next);
          prefsLoadedRef.current = true;
          lastSavedPrefsRef.current = saved;
          if (prefsRequestIdRef.current === requestId) {
            prefsRef.current = saved;
            setPrefs(saved);
          }
        } catch (err) {
          if (prefsRequestIdRef.current === requestId) {
            prefsRef.current = lastSavedPrefsRef.current;
            setPrefs(lastSavedPrefsRef.current);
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
      };

      const chained = prefsSaveChainRef.current.then(runSave, runSave);
      prefsSaveChainRef.current = chained.catch(() => {
        // Keep the serialization chain alive even if one PUT fails.
      });
      return chained;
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

  const primaryActiveScanProgress = useMemo<ScanProgressEvent | null>(() => {
    const activeUlids = status?.active_scan_ulids ?? [];
    for (const ulid of activeUlids) {
      const progress = liveProgressByUlid[ulid];
      if (progress) return progress;
    }
    const fallback = Object.values(liveProgressByUlid).find(
      (item) => item.status === "running" || item.status === "paused",
    );
    return fallback ?? null;
  }, [status?.active_scan_ulids, liveProgressByUlid]);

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
          activeScanProgress={primaryActiveScanProgress}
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
          ) : activeNav === "packs" ? (
            <PacksView
              client={client}
              packsRevision={packsRevision}
              autoLoad={clientReady}
              onPacksChanged={() => void refreshStatus()}
            />
          ) : (
            <ScansView
              client={client}
              dialogs={dialogs}
              liveProgressByUlid={liveProgressByUlid}
              scansRevision={scansRevision}
              autoLoad={clientReady}
              onScansChanged={() => void refreshStatus()}
            />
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
