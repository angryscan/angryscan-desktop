import type {
  ApiErrorDto,
  DesktopPrefsDto,
  FsListResponseDto,
  LockResponseDto,
  PackDeleteResponseDto,
  PackImportResponseDto,
  PacksListResponseDto,
  ScanActionResponseDto,
  ScanOverviewDto,
  ScansListResponseDto,
  SessionBootstrapRequest,
  SessionBootstrapResponse,
  StartScanRequestDto,
  StartScanResponseDto,
  SystemStatusDto,
  TauriBootstrapDto,
  TransportModeDto,
  UnlockRequest,
  UnlockResponseDto,
  UpdateDesktopPrefsRequest,
} from "./generated";

export type TauriInvokeFn = <T>(
  cmd: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export interface ApiClientOptions {
  fetchImpl?: typeof fetch;
  isTauri?: () => boolean;
  invokeTauri?: TauriInvokeFn;
  getWindowHash?: () => string;
  replaceWindowUrl?: (url: string) => void;
  onSessionExpired?: () => void;
  onWorkspaceLocked?: () => void;
}

export interface ApiSessionCallbacks {
  onSessionExpired?: () => void;
  onWorkspaceLocked?: () => void;
}

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly retryable: boolean;
  readonly details: Record<string, string | undefined>;
  readonly retryAfterSecs: number | null;

  constructor(params: {
    status: number;
    code: string;
    message: string;
    retryable: boolean;
    details?: Record<string, string | undefined>;
    retryAfterSecs?: number | null;
  }) {
    super(params.message);
    this.name = "ApiError";
    this.status = params.status;
    this.code = params.code;
    this.retryable = params.retryable;
    this.details = params.details ?? {};
    this.retryAfterSecs = params.retryAfterSecs ?? null;
  }
}

export function defaultIsTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function defaultInvokeTauri<T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

function defaultGetWindowHash(): string {
  return typeof window !== "undefined" ? window.location.hash : "";
}

function defaultReplaceWindowUrl(url: string): void {
  if (typeof window !== "undefined" && window.history?.replaceState) {
    window.history.replaceState(null, "", url);
  }
}

function parseRetryAfterSecs(headers: Headers): number | null {
  const raw = headers.get("Retry-After");
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number.parseInt(trimmed, 10);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
}

function isApiErrorDto(value: unknown): value is ApiErrorDto {
  if (typeof value !== "object" || value === null) return false;
  const obj = value as Record<string, unknown>;
  return (
    typeof obj.code === "string" &&
    typeof obj.message === "string" &&
    typeof obj.retryable === "boolean"
  );
}

export class ApiClient {
  readonly #fetchImpl: typeof fetch;
  readonly #isTauri: () => boolean;
  readonly #invokeTauri: TauriInvokeFn;
  readonly #getWindowHash: () => string;
  readonly #replaceWindowUrl: (url: string) => void;

  #onSessionExpired?: () => void;
  #onWorkspaceLocked?: () => void;

  // Strictly kept in JS memory — never persisted to localStorage, sessionStorage, or URL.
  #baseUrl = "";
  #token: string | null = null;
  #transport: TransportModeDto;
  #platform = "web";
  #initialized = false;
  #initPromise: Promise<void> | null = null;

  constructor(options: ApiClientOptions = {}) {
    this.#fetchImpl = options.fetchImpl ?? ((input, init) => fetch(input, init));
    this.#isTauri = options.isTauri ?? defaultIsTauri;
    this.#invokeTauri = options.invokeTauri ?? defaultInvokeTauri;
    this.#getWindowHash = options.getWindowHash ?? defaultGetWindowHash;
    this.#replaceWindowUrl = options.replaceWindowUrl ?? defaultReplaceWindowUrl;
    this.#onSessionExpired = options.onSessionExpired;
    this.#onWorkspaceLocked = options.onWorkspaceLocked;
    this.#transport = this.#isTauri() ? "tauri" : "web";
  }

  setSessionCallbacks(callbacks: ApiSessionCallbacks): void {
    this.#onSessionExpired = callbacks.onSessionExpired;
    this.#onWorkspaceLocked = callbacks.onWorkspaceLocked;
  }

  getTransport(): TransportModeDto {
    return this.#transport;
  }

  getPlatform(): string {
    return this.#platform;
  }

  isInitialized(): boolean {
    return this.#initialized;
  }

  buildUrl(path: string): string {
    const normalizedPath = path.startsWith("/") ? path : `/${path}`;
    return `${this.#baseUrl}${normalizedPath}`;
  }

  getAuthHeaders(): Record<string, string> {
    if (this.#transport === "tauri" && this.#token) {
      return { Authorization: `Bearer ${this.#token}` };
    }
    return {};
  }

  getFetch(): typeof fetch {
    return this.#fetchImpl;
  }

  notifySessionExpired(): void {
    this.#onSessionExpired?.();
  }

  async init(): Promise<void> {
    if (this.#initialized) return;
    if (this.#initPromise) return this.#initPromise;

    this.#initPromise = this.#doInit().finally(() => {
      this.#initPromise = null;
    });
    return this.#initPromise;
  }

  async #doInit(): Promise<void> {
    if (this.#isTauri()) {
      const bootstrap = await this.#invokeTauri<TauriBootstrapDto>("get_bootstrap");
      this.#baseUrl = bootstrap.baseUrl.replace(/\/+$/, "");
      this.#token = bootstrap.token;
      this.#transport = "tauri";
      this.#platform = bootstrap.platform;
      this.#initialized = true;
      return;
    }

    this.#transport = "web";
    this.#baseUrl = "";
    this.#token = null;
    this.#platform = "web";

    const rawHash = this.#getWindowHash();
    const params = new URLSearchParams(
      rawHash.startsWith("#") ? rawHash.slice(1) : rawHash,
    );
    const bootstrapToken = params.get("bootstrap");

    if (bootstrapToken) {
      // Clear #bootstrap from the URL IMMEDIATELY before any network request.
      this.#replaceWindowUrl("/");
      const payload: SessionBootstrapRequest = { token: bootstrapToken };
      await this.#requestJson<SessionBootstrapResponse>(
        "POST",
        "/api/v1/auth/session",
        payload,
      );
    }

    this.#initialized = true;
  }

  async #request(
    method: string,
    path: string,
    options: {
      body?: BodyInit;
      headers?: Record<string, string>;
    } = {},
  ): Promise<Response> {
    const headers = new Headers(options.headers);
    const authHeaders = this.getAuthHeaders();
    for (const [k, v] of Object.entries(authHeaders)) {
      headers.set(k, v);
    }

    const response = await this.#fetchImpl(this.buildUrl(path), {
      method,
      headers,
      body: options.body,
      credentials: "same-origin",
      cache: "no-store",
    });

    if (!response.ok) {
      const apiErr = await this.#parseErrorResponse(response);
      if (response.status === 401) {
        this.#onSessionExpired?.();
      } else if (response.status === 423) {
        this.#onWorkspaceLocked?.();
      }
      // 422 and 429 do NOT reset session or invoke session-expired callbacks.
      throw apiErr;
    }

    return response;
  }

  async #parseErrorResponse(response: Response): Promise<ApiError> {
    const retryAfterSecs =
      response.status === 429 ? parseRetryAfterSecs(response.headers) : null;

    let parsed: unknown = null;
    try {
      const text = await response.text();
      if (text) {
        parsed = JSON.parse(text);
      }
    } catch {
      parsed = null;
    }

    if (isApiErrorDto(parsed)) {
      return new ApiError({
        status: response.status,
        code: parsed.code,
        message: parsed.message,
        retryable: parsed.retryable,
        details: parsed.details ?? {},
        retryAfterSecs,
      });
    }

    return new ApiError({
      status: response.status,
      code: defaultErrorCodeForStatus(response.status),
      message: response.statusText || `HTTP ${response.status}`,
      retryable: response.status === 429 || response.status >= 500,
      details: {},
      retryAfterSecs,
    });
  }

  async #requestJson<T>(
    method: string,
    path: string,
    jsonBody?: unknown,
  ): Promise<T> {
    const headers: Record<string, string> = {
      Accept: "application/json",
    };
    let body: BodyInit | undefined;
    if (jsonBody !== undefined) {
      headers["Content-Type"] = "application/json";
      body = JSON.stringify(jsonBody);
    }

    const response = await this.#request(method, path, { headers, body });
    return (await response.json()) as T;
  }

  // ---- M4a Typed Endpoints ----

  getSystemStatus(): Promise<SystemStatusDto> {
    return this.#requestJson<SystemStatusDto>("GET", "/api/v1/system/status");
  }

  getDesktopPrefs(): Promise<DesktopPrefsDto> {
    return this.#requestJson<DesktopPrefsDto>("GET", "/api/v1/desktop/prefs");
  }

  updateDesktopPrefs(req: UpdateDesktopPrefsRequest): Promise<DesktopPrefsDto> {
    return this.#requestJson<DesktopPrefsDto>("PUT", "/api/v1/desktop/prefs", req);
  }

  unlockKeys(passphrase: string): Promise<UnlockResponseDto> {
    const req: UnlockRequest = { passphrase };
    return this.#requestJson<UnlockResponseDto>("POST", "/api/v1/auth/unlock", req);
  }

  lockKeys(): Promise<LockResponseDto> {
    return this.#requestJson<LockResponseDto>("POST", "/api/v1/auth/lock");
  }

  listPacks(locale?: string): Promise<PacksListResponseDto> {
    const query = locale ? `?locale=${encodeURIComponent(locale)}` : "";
    return this.#requestJson<PacksListResponseDto>("GET", `/api/v1/packs${query}`);
  }

  async importPack(
    bytes: ArrayBuffer | Uint8Array,
    trustPubkeyHex?: string,
    locale?: string,
  ): Promise<PackImportResponseDto> {
    const query = locale ? `?locale=${encodeURIComponent(locale)}` : "";
    const headers: Record<string, string> = {
      Accept: "application/json",
      "Content-Type": "application/octet-stream",
    };
    if (trustPubkeyHex) {
      headers["X-ADS-Trust-Pubkey"] = trustPubkeyHex;
    }
    const bodyBuffer: ArrayBuffer =
      bytes instanceof Uint8Array ? bytes.slice().buffer : bytes;

    const response = await this.#request("POST", `/api/v1/packs/import${query}`, {
      headers,
      body: bodyBuffer,
    });
    return (await response.json()) as PackImportResponseDto;
  }

  deletePack(fileName: string): Promise<PackDeleteResponseDto> {
    return this.#requestJson<PackDeleteResponseDto>(
      "DELETE",
      `/api/v1/packs/${encodeURIComponent(fileName)}`,
    );
  }

  listFs(path?: string, showHidden?: boolean): Promise<FsListResponseDto> {
    const params = new URLSearchParams();
    if (path !== undefined && path !== "") {
      params.set("path", path);
    }
    if (showHidden) {
      params.set("show_hidden", "true");
    }
    const qs = params.toString();
    return this.#requestJson<FsListResponseDto>(
      "GET",
      qs ? `/api/v1/fs/list?${qs}` : "/api/v1/fs/list",
    );
  }

  listScans(): Promise<ScansListResponseDto> {
    return this.#requestJson<ScansListResponseDto>("GET", "/api/v1/scans");
  }

  startScan(req: StartScanRequestDto): Promise<StartScanResponseDto> {
    return this.#requestJson<StartScanResponseDto>("POST", "/api/v1/scans", req);
  }

  getScanOverview(ulid: string): Promise<ScanOverviewDto> {
    return this.#requestJson<ScanOverviewDto>(
      "GET",
      `/api/v1/scans/${encodeURIComponent(ulid)}`,
    );
  }

  pauseScan(ulid: string): Promise<ScanActionResponseDto> {
    return this.#requestJson<ScanActionResponseDto>(
      "POST",
      `/api/v1/scans/${encodeURIComponent(ulid)}/pause`,
    );
  }

  resumeScan(ulid: string): Promise<ScanActionResponseDto> {
    return this.#requestJson<ScanActionResponseDto>(
      "POST",
      `/api/v1/scans/${encodeURIComponent(ulid)}/resume`,
    );
  }

  cancelScan(ulid: string): Promise<ScanActionResponseDto> {
    return this.#requestJson<ScanActionResponseDto>(
      "POST",
      `/api/v1/scans/${encodeURIComponent(ulid)}/cancel`,
    );
  }

  async deleteScan(ulid: string): Promise<void> {
    await this.#request(
      "DELETE",
      `/api/v1/scans/${encodeURIComponent(ulid)}`,
    );
  }
}

function defaultErrorCodeForStatus(status: number): string {
  switch (status) {
    case 401:
      return "unauthorized";
    case 403:
      return "forbidden";
    case 404:
      return "not_found";
    case 409:
      return "conflict";
    case 413:
      return "payload_too_large";
    case 422:
      return "validation_error";
    case 423:
      return "locked";
    case 429:
      return "rate_limited";
    default:
      return status >= 500 ? "internal_error" : "request_error";
  }
}
