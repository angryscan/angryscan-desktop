import { describe, expect, it, vi } from "vitest";
import { ApiClient, ApiError } from "./client";
import type {
  DesktopPrefsDto,
  PackImportResponseDto,
  SystemStatusDto,
  TauriBootstrapDto,
} from "./generated";

function jsonResponse(
  body: unknown,
  status = 200,
  headers: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

describe("ApiClient", () => {
  it("bootstraps in Tauri mode via get_bootstrap and attaches Bearer token in memory only", async () => {
    const bootstrap: TauriBootstrapDto = {
      baseUrl: "http://127.0.0.1:43210",
      token: "secret-tauri-token-256",
      transport: "tauri",
      platform: "linux",
    };
    const invokeTauri = vi.fn().mockResolvedValue(bootstrap);
    const statusDto: SystemStatusDto = {
      version: "0.1.0",
      transport: "tauri",
      workspace_mode: "installed",
      data_dir: "workspace",
      key_status: {
        provider: "auto",
        unlocked: true,
        key_source: "os_keystore",
        key_warning: null,
        key_id_hex: "abcd",
      },
      tray_available: true,
      packs_count: 1,
      active_scan_ulids: [],
    };
    const fetchImpl = vi.fn().mockResolvedValue(jsonResponse(statusDto));

    const client = new ApiClient({
      isTauri: () => true,
      invokeTauri,
      fetchImpl,
    });

    await client.init();
    const res = await client.getSystemStatus();

    expect(invokeTauri).toHaveBeenCalledWith("get_bootstrap");
    expect(res.version).toBe("0.1.0");
    expect(client.getTransport()).toBe("tauri");
    expect(client.getPlatform()).toBe("linux");

    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("http://127.0.0.1:43210/api/v1/system/status");
    const headers = new Headers(init.headers);
    expect(headers.get("Authorization")).toBe("Bearer secret-tauri-token-256");

    // Ensure token is never persisted in browser storage
    expect(localStorage.length).toBe(0);
    expect(sessionStorage.length).toBe(0);
  });

  it("bootstraps in Web mode by clearing #bootstrap from URL BEFORE POST /api/v1/auth/session", async () => {
    const callOrder: string[] = [];
    const replaceWindowUrl = vi.fn(() => {
      callOrder.push("replaceState");
    });
    const fetchImpl = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      callOrder.push(`fetch:${String(input)}`);
      expect(init?.credentials).toBe("same-origin");
      return jsonResponse({ authenticated: true, transport: "web" });
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "#bootstrap=web-token-123&other=1",
      replaceWindowUrl,
      fetchImpl,
    });

    await client.init();

    expect(replaceWindowUrl).toHaveBeenCalledWith("/");
    expect(callOrder).toEqual(["replaceState", "fetch:/api/v1/auth/session"]);
    const [, init] = fetchImpl.mock.calls[0] as [string, RequestInit];
    expect(JSON.parse(String(init.body))).toEqual({ token: "web-token-123" });
  });

  it("works in Web mode without #bootstrap hash (existing session cookie)", async () => {
    const replaceWindowUrl = vi.fn();
    const fetchImpl = vi.fn().mockResolvedValue(
      jsonResponse({
        schema_version: 1,
        theme: "dark",
        locale: "ru",
        shell: "sidebar",
        sidebar_collapsed: false,
        close_to_tray: true,
        notifications_enabled: true,
        hide_values_on_blur: true,
      } satisfies DesktopPrefsDto),
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      replaceWindowUrl,
      fetchImpl,
    });

    await client.init();
    expect(replaceWindowUrl).not.toHaveBeenCalled();
    expect(fetchImpl).not.toHaveBeenCalled();

    const prefs = await client.getDesktopPrefs();
    expect(prefs.theme).toBe("dark");
    expect(fetchImpl).toHaveBeenCalledWith(
      "/api/v1/desktop/prefs",
      expect.objectContaining({ credentials: "same-origin" }),
    );
  });

  it("handles 401 by calling onSessionExpired and throwing ApiError", async () => {
    const onSessionExpired = vi.fn();
    const fetchImpl = vi.fn().mockResolvedValue(
      jsonResponse(
        {
          code: "unauthorized",
          message: "Session expired",
          retryable: false,
          details: {},
        },
        401,
      ),
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
      onSessionExpired,
    });

    await expect(client.getSystemStatus()).rejects.toMatchObject({
      status: 401,
      code: "unauthorized",
    });
    expect(onSessionExpired).toHaveBeenCalledTimes(1);
  });

  it("handles 423 Locked by calling onWorkspaceLocked and NOT onSessionExpired", async () => {
    const onSessionExpired = vi.fn();
    const onWorkspaceLocked = vi.fn();
    const fetchImpl = vi.fn().mockResolvedValue(
      jsonResponse(
        {
          code: "locked",
          message: "Workspace key is locked",
          retryable: false,
          details: {},
        },
        423,
      ),
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
      onSessionExpired,
      onWorkspaceLocked,
    });

    await expect(client.listScans()).rejects.toMatchObject({
      status: 423,
      code: "locked",
    });
    expect(onWorkspaceLocked).toHaveBeenCalledTimes(1);
    expect(onSessionExpired).not.toHaveBeenCalled();
  });

  it("handles 422 and 429 without expiring session and parses Retry-After header", async () => {
    const onSessionExpired = vi.fn();
    const onWorkspaceLocked = vi.fn();
    const fetchImpl = vi
      .fn()
      .mockResolvedValueOnce(
        jsonResponse(
          {
            code: "wrong_passphrase",
            message: "Invalid passphrase",
            retryable: false,
            details: {},
          },
          422,
        ),
      )
      .mockResolvedValueOnce(
        jsonResponse(
          {
            code: "rate_limited",
            message: "Too many requests",
            retryable: true,
            details: {},
          },
          429,
          { "Retry-After": "15" },
        ),
      );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
      onSessionExpired,
      onWorkspaceLocked,
    });

    await expect(client.unlockKeys("wrong")).rejects.toMatchObject({
      status: 422,
      code: "wrong_passphrase",
      retryAfterSecs: null,
    });

    try {
      await client.unlockKeys("wrong2");
      expect.unreachable("should have thrown");
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      const apiErr = err as ApiError;
      expect(apiErr.status).toBe(429);
      expect(apiErr.code).toBe("rate_limited");
      expect(apiErr.retryable).toBe(true);
      expect(apiErr.retryAfterSecs).toBe(15);
    }

    expect(onSessionExpired).not.toHaveBeenCalled();
    expect(onWorkspaceLocked).not.toHaveBeenCalled();
  });

  it("sends octet-stream and X-ADS-Trust-Pubkey for importPack and handles 204 for deleteScan", async () => {
    const importResp: PackImportResponseDto = {
      imported: {
        pack_id: "demo",
        version: "1.0.0",
        key_id_hex: "deadbeef",
        display_name: "Demo",
        description: null,
        publisher: null,
        file_name: "demo.adspack",
        size_bytes: 128,
        trusted: true,
        detector_count: 3,
        origin: "workspace",
        deletable: true,
      },
      trust_added: true,
    };

    const fetchImpl = vi
      .fn()
      .mockResolvedValueOnce(jsonResponse(importResp))
      .mockResolvedValueOnce(new Response(null, { status: 204 }));

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    const payload = new Uint8Array([1, 2, 3, 4]);
    const imported = await client.importPack(payload, "aabbcc", "ru");
    expect(imported.trust_added).toBe(true);

    const [importUrl, importInit] = fetchImpl.mock.calls[0] as [string, RequestInit];
    expect(importUrl).toBe("/api/v1/packs/import?locale=ru");
    const importHeaders = new Headers(importInit.headers);
    expect(importHeaders.get("Content-Type")).toBe("application/octet-stream");
    expect(importHeaders.get("X-ADS-Trust-Pubkey")).toBe("aabbcc");

    await expect(client.deleteScan("01JTESTULID")).resolves.toBeUndefined();
    const [delUrl, delInit] = fetchImpl.mock.calls[1] as [string, RequestInit];
    expect(delUrl).toBe("/api/v1/scans/01JTESTULID");
    expect(delInit.method).toBe("DELETE");
  });
});
