import type {
  DesktopPrefsDto,
  SystemStatusDto,
  TransportModeDto,
} from "./api/generated";

export interface AppProps {
  initialStatus?: SystemStatusDto | null;
  initialPrefs?: DesktopPrefsDto;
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

function detectRuntimeTransport(): TransportModeDto {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    return "tauri";
  }
  return "web";
}

export function App({
  initialStatus = null,
  initialPrefs = DEFAULT_PREFS,
}: AppProps) {
  const transport = initialStatus?.transport ?? detectRuntimeTransport();

  return (
    <main
      className="flex min-h-screen flex-col items-center justify-center bg-slate-950 p-6 text-slate-100"
      data-theme={initialPrefs.theme}
      data-transport={transport}
    >
      <div className="w-full max-w-md rounded-xl border border-slate-800 bg-slate-900 p-6 shadow-sm">
        <h1 className="text-xl font-semibold tracking-tight">
          Angry Data Scanner
        </h1>
        <p className="mt-2 text-sm text-slate-400">
          Desktop UI foundation ({transport})
        </p>
        {initialStatus ? (
          <p className="mt-3 text-xs text-slate-500">
            v{initialStatus.version} · {initialStatus.workspace_mode}
          </p>
        ) : null}
      </div>
    </main>
  );
}

export default App;
