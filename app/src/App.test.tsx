import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiClient } from "./api/client";
import { App } from "./App";
import type {
  DesktopPrefsDto,
  SseEventDto,
  SystemStatusDto,
} from "./api/generated";

describe("App", () => {
  it("renders the sidebar shell with neutral key status before status loads", () => {
    const { container } = render(<App autoConnect={false} />);
    expect(
      container.querySelector('[data-transport="web"]'),
    ).toBeInTheDocument();
    expect(
      container.querySelector('[data-shell="sidebar"]'),
    ).toBeInTheDocument();
    expect(screen.getByText("Angry Data Scanner")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Сканы" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Пакеты" })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Настройки" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Статус ключа: —")).toBeInTheDocument();
    expect(screen.queryByText("Ключ разблокирован")).not.toBeInTheDocument();
  });

  it("shows disconnect banner when bootstrap init fails with non-401 error", async () => {
    const client = new ApiClient({
      isTauri: () => true,
      invokeTauri: vi.fn().mockRejectedValue(new Error("bootstrap failed")),
      fetchImpl: vi.fn(),
    });

    render(<App apiClient={client} autoConnect />);

    await waitFor(() => {
      expect(
        screen.getByText("Соединение с локальным сервисом прервано."),
      ).toBeInTheDocument();
    });
  });

  it("closes UnlockModal and SSE stream when 401 expires the session", async () => {
    let sseAborted = false;
    const statusDto: SystemStatusDto = {
      version: "0.1.0",
      transport: "web",
      workspace_mode: "installed",
      data_dir: "workspace",
      key_status: {
        provider: "passphrase",
        unlocked: false,
        key_source: null,
        key_warning: null,
        key_id_hex: null,
      },
      tray_available: true,
      packs_count: 0,
      active_scan_ulids: [],
    };
    const prefsDto: DesktopPrefsDto = {
      schema_version: 1,
      theme: "dark",
      locale: "ru",
      shell: "sidebar",
      sidebar_collapsed: false,
      close_to_tray: true,
      notifications_enabled: true,
      hide_values_on_blur: true,
    };

    const fetchImpl = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/api/v1/system/status")) {
        return new Response(JSON.stringify(statusDto), { status: 200 });
      }
      if (url.endsWith("/api/v1/desktop/prefs")) {
        return new Response(JSON.stringify(prefsDto), { status: 200 });
      }
      if (url.endsWith("/api/v1/events")) {
        init?.signal?.addEventListener("abort", () => {
          sseAborted = true;
        });
        const stream = new ReadableStream<Uint8Array>({
          start() {},
        });
        return new Response(stream, {
          status: 200,
          headers: { "Content-Type": "text/event-stream" },
        });
      }
      if (url.endsWith("/api/v1/auth/unlock")) {
        return new Response(
          JSON.stringify({
            code: "unauthorized",
            message: "expired",
            retryable: false,
            details: {},
          }),
          { status: 401 },
        );
      }
      return new Response("not found", { status: 404 });
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(<App apiClient={client} autoConnect />);

    const lockedBtn = await screen.findByRole("button", {
      name: "Ключ заблокирован",
    });
    fireEvent.click(lockedBtn);

    const input = await screen.findByLabelText("Парольная фраза");
    fireEvent.change(input, { target: { value: "my-pass" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => {
      expect(
        screen.getByText("Сессия устарела — откройте UI из трея"),
      ).toBeInTheDocument();
    });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(sseAborted).toBe(true);
  });

  it("detects Tauri runtime when __TAURI_INTERNALS__ is present on window", () => {
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      const { container } = render(<App autoConnect={false} />);
      expect(
        container.querySelector('[data-transport="tauri"]'),
      ).toBeInTheDocument();
    } finally {
      delete win.__TAURI_INTERNALS__;
    }
  });

  it("accepts generated wire DTOs for status, prefs, and SSE events and renders topbar + EN settings", () => {
    const status: SystemStatusDto = {
      version: "0.1.0",
      transport: "tauri",
      workspace_mode: "installed",
      data_dir: "workspace",
      key_status: {
        provider: "auto",
        unlocked: true,
        key_source: "os_keystore",
        key_warning: null,
        key_id_hex: "0123456789abcdef",
      },
      tray_available: true,
      packs_count: 1,
      active_scan_ulids: [],
    };

    const prefs: DesktopPrefsDto = {
      schema_version: 1,
      theme: "light",
      locale: "en",
      shell: "topbar",
      sidebar_collapsed: false,
      close_to_tray: false,
      notifications_enabled: true,
      hide_values_on_blur: true,
    };

    const heartbeat: SseEventDto = {
      type: "heartbeat",
      server_time_ms: 1735689600000,
    };

    const { container } = render(
      <App initialStatus={status} initialPrefs={prefs} autoConnect={false} />,
    );
    expect(
      container.querySelector('[data-transport="tauri"]'),
    ).toBeInTheDocument();
    expect(container.querySelector('[data-theme="light"]')).toBeInTheDocument();
    expect(
      container.querySelector('[data-shell="topbar"]'),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(screen.getByText("v0.1.0")).toBeInTheDocument();
    expect(screen.getByText("OS keystore")).toBeInTheDocument();
    expect(screen.getByText("Installed")).toBeInTheDocument();
    expect(heartbeat.type).toBe("heartbeat");
  });

  it("clears stale live scan_progress when SSE emits scan_state_changed: paused", async () => {
    const encoder = new TextEncoder();
    let sseController: ReadableStreamDefaultController<Uint8Array> | null = null;
    let scanStatus: "running" | "paused" = "running";

    const statusDto: SystemStatusDto = {
      version: "0.1.0",
      transport: "web",
      workspace_mode: "installed",
      data_dir: "workspace",
      key_status: {
        provider: "auto",
        unlocked: true,
        key_source: "os_keystore",
        key_warning: null,
        key_id_hex: "0123456789abcdef",
      },
      tray_available: true,
      packs_count: 0,
      active_scan_ulids: ["01JSCAN_LIVE"],
    };
    const prefsDto: DesktopPrefsDto = {
      schema_version: 1,
      theme: "dark",
      locale: "ru",
      shell: "sidebar",
      sidebar_collapsed: false,
      close_to_tray: true,
      notifications_enabled: true,
      hide_values_on_blur: true,
    };

    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/api/v1/system/status")) {
        return new Response(
          JSON.stringify({
            ...statusDto,
            active_scan_ulids: scanStatus === "running" ? ["01JSCAN_LIVE"] : [],
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/api/v1/desktop/prefs")) {
        return new Response(JSON.stringify(prefsDto), { status: 200 });
      }
      if (url.endsWith("/api/v1/scans")) {
        return new Response(
          JSON.stringify({
            items: [
              {
                scan_ulid: "01JSCAN_LIVE",
                display_name: "Live Scan",
                status: scanStatus,
                created_at_ms: 1735689600000,
                updated_at_ms: 1735689600000,
                targets: ["/data"],
                objects_scanned: 4,
                objects_affected: 0,
                objects_errored: 0,
                total_findings: 0,
                active: true,
              },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/api/v1/events")) {
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            sseController = controller;
          },
        });
        return new Response(stream, {
          status: 200,
          headers: { "Content-Type": "text/event-stream" },
        });
      }
      return new Response("not found", { status: 404 });
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(<App apiClient={client} autoConnect />);

    expect(await screen.findByText("Live Scan")).toBeInTheDocument();
    await waitFor(() => {
      expect(sseController).not.toBeNull();
    });

    const progressEvent: SseEventDto = {
      type: "scan_progress",
      scan_ulid: "01JSCAN_LIVE",
      status: "running",
      weighted_progress_pct: 42,
      discovery_finished: true,
      discovered_objects: 10,
      selected_objects: 10,
      scanned_objects: 4,
      affected_objects: 0,
      skipped_objects: 0,
      errored_objects: 0,
      total_findings: 0,
      bytes_scanned: 1024,
      total_bytes: 2048,
      elapsed_ms: 1000,
      bytes_per_sec: 1024 * 1024,
      files_per_sec: 2,
      eta_secs: 10,
      active_objects: [],
    };
    sseController!.enqueue(
      encoder.encode(`data: ${JSON.stringify(progressEvent)}\n\n`),
    );

    expect(await screen.findByText("Скан: 42%")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Пауза" })).toBeInTheDocument();

    scanStatus = "paused";
    const pausedEvent: SseEventDto = {
      type: "scan_state_changed",
      scan_ulid: "01JSCAN_LIVE",
      status: "paused",
      error: null,
    };
    sseController!.enqueue(
      encoder.encode(`data: ${JSON.stringify(pausedEvent)}\n\n`),
    );

    expect(
      await screen.findByRole("button", { name: "Продолжить" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("Скан: 42%")).not.toBeInTheDocument();
  });

  it("prevents stale GET /api/v1/desktop/prefs from overwriting a completed user PUT", async () => {
    let resolveDelayedGet!: (res: Response) => void;
    const delayedGetPromise = new Promise<Response>((resolve) => {
      resolveDelayedGet = resolve;
    });

    const statusDto: SystemStatusDto = {
      version: "0.1.0",
      transport: "web",
      workspace_mode: "installed",
      data_dir: "workspace",
      key_status: {
        provider: "auto",
        unlocked: true,
        key_source: "os_keystore",
        key_warning: null,
        key_id_hex: null,
      },
      tray_available: true,
      packs_count: 0,
      active_scan_ulids: [],
    };

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";
        if (url.endsWith("/api/v1/system/status")) {
          return new Response(JSON.stringify(statusDto), { status: 200 });
        }
        if (method === "GET" && url.endsWith("/api/v1/desktop/prefs")) {
          return delayedGetPromise;
        }
        if (method === "PUT" && url.endsWith("/api/v1/desktop/prefs")) {
          const body = JSON.parse(String(init?.body ?? "{}")) as Record<
            string,
            unknown
          >;
          return new Response(
            JSON.stringify({ schema_version: 1, ...body }),
            { status: 200 },
          );
        }
        if (url.endsWith("/api/v1/events")) {
          const stream = new ReadableStream<Uint8Array>({ start() {} });
          return new Response(stream, {
            status: 200,
            headers: { "Content-Type": "text/event-stream" },
          });
        }
        return new Response(JSON.stringify({ items: [] }), { status: 200 });
      },
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    const { container } = render(
      <App apiClient={client} initialNav="settings" autoConnect />,
    );

    // User switches theme to light while initial GET /api/v1/desktop/prefs is still pending
    fireEvent.click(screen.getByRole("button", { name: "Светлая" }));
    await waitFor(() => {
      expect(
        container.querySelector('[data-theme="light"]'),
      ).toBeInTheDocument();
    });

    // Now the stale initial GET resolves with theme: "dark"
    resolveDelayedGet(
      new Response(
        JSON.stringify({
          schema_version: 1,
          theme: "dark",
          locale: "ru",
          shell: "sidebar",
          sidebar_collapsed: false,
          close_to_tray: true,
          notifications_enabled: true,
          hide_values_on_blur: true,
        }),
        { status: 200 },
      ),
    );

    await waitFor(() => {
      expect(
        container.querySelector('[data-theme="light"]'),
      ).toBeInTheDocument();
    });
  });
});
