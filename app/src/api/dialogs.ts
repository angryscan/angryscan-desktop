import { useCallback, useEffect, useRef, useState } from "react";
import {
  type ApiClient,
  defaultInvokeTauri,
  defaultIsTauri,
  type TauriInvokeFn,
} from "./client";
import type { FsListResponseDto } from "./generated";

export type TauriListenFn = (
  eventName: string,
  handler: (paths: string[]) => void,
) => Promise<() => void>;

export interface DialogAdapterOptions {
  isTauri?: () => boolean;
  invokeTauri?: TauriInvokeFn;
  listenEvent?: TauriListenFn;
}

export interface DialogAdapter {
  readonly supportsNativeDialogs: boolean;
  pickDirectories(): Promise<string[]>;
  pickFiles(extensions?: string[]): Promise<string[]>;
  saveFile(defaultName?: string): Promise<string | null>;
  revealInFolder(path: string): Promise<void>;
  onFileDrop(handler: (paths: string[]) => void): Promise<() => void>;
}

async function defaultListenEvent(
  eventName: string,
  handler: (paths: string[]) => void,
): Promise<() => void> {
  const { listen } = await import("@tauri-apps/api/event");
  const unlisten = await listen<string[]>(eventName, (event) => {
    if (Array.isArray(event.payload)) {
      handler(event.payload);
    }
  });
  return unlisten;
}

export function createDialogAdapter(
  options: DialogAdapterOptions = {},
): DialogAdapter {
  const isTauri = options.isTauri ?? defaultIsTauri;
  const invokeTauri = options.invokeTauri ?? defaultInvokeTauri;
  const listenEvent = options.listenEvent ?? defaultListenEvent;
  const supportsNativeDialogs = isTauri();

  return {
    supportsNativeDialogs,

    async pickDirectories(): Promise<string[]> {
      if (!supportsNativeDialogs) return [];
      return invokeTauri<string[]>("pick_directories");
    },

    async pickFiles(extensions?: string[]): Promise<string[]> {
      if (!supportsNativeDialogs) return [];
      const args = extensions ? { extensions } : undefined;
      return invokeTauri<string[]>("pick_files", args);
    },

    async saveFile(defaultName?: string): Promise<string | null> {
      if (!supportsNativeDialogs) return null;
      const args = defaultName ? { defaultName } : undefined;
      return invokeTauri<string | null>("save_file", args);
    },

    async revealInFolder(path: string): Promise<void> {
      if (!supportsNativeDialogs) return;
      await invokeTauri<void>("reveal_in_folder", { path });
    },

    async onFileDrop(handler: (paths: string[]) => void): Promise<() => void> {
      if (!supportsNativeDialogs) {
        return () => {};
      }
      return listenEvent("ads://file-drop", handler);
    },
  };
}

export interface UseFsBrowserResult {
  listing: FsListResponseDto | null;
  loading: boolean;
  error: unknown;
  showHidden: boolean;
  setShowHidden: (value: boolean) => void;
  navigate: (path?: string) => Promise<void>;
  goUp: () => Promise<void>;
  refresh: () => Promise<void>;
}

/**
 * Reusable hook for local filesystem browsing over `GET /api/v1/fs/list`
 * when running in Web (`--app`) mode without native OS file dialogs.
 */
export function useFsBrowser(
  client: ApiClient,
  enabled = true,
  initialPath?: string,
): UseFsBrowserResult {
  const currentPathRef = useRef<string | undefined>(initialPath);
  const requestIdRef = useRef(0);
  const [showHidden, setShowHidden] = useState(false);
  const [listing, setListing] = useState<FsListResponseDto | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const load = useCallback(
    async (targetPath: string | undefined, hidden: boolean) => {
      const reqId = ++requestIdRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await client.listFs(targetPath, hidden);
        if (requestIdRef.current !== reqId) return;
        setListing(res);
        currentPathRef.current = res.path;
      } catch (err) {
        if (requestIdRef.current !== reqId) return;
        setError(err);
      } finally {
        if (requestIdRef.current === reqId) {
          setLoading(false);
        }
      }
    },
    [client],
  );

  useEffect(() => {
    if (!enabled) {
      requestIdRef.current += 1;
      setLoading(false);
      return;
    }
    void load(currentPathRef.current, showHidden);
    return () => {
      requestIdRef.current += 1;
    };
  }, [enabled, showHidden, load]);

  const navigate = useCallback(
    async (path?: string) => {
      await load(path, showHidden);
    },
    [load, showHidden],
  );

  const goUp = useCallback(async () => {
    if (listing?.parent) {
      await load(listing.parent, showHidden);
    }
  }, [listing, load, showHidden]);

  const refresh = useCallback(async () => {
    await load(currentPathRef.current, showHidden);
  }, [load, showHidden]);

  return {
    listing,
    loading,
    error,
    showHidden,
    setShowHidden,
    navigate,
    goUp,
    refresh,
  };
}
