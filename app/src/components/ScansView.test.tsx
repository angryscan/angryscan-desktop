import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiClient } from "../api/client";
import type { DialogAdapter } from "../api/dialogs";
import type {
  FsListResponseDto,
  ScanListItemDto,
  ScanOverviewDto,
} from "../api/generated";
import { I18nProvider } from "../i18n/I18nProvider";
import { ScansView, type ScanProgressEvent } from "./ScansView";

function makeWebDialogs(): DialogAdapter {
  return {
    supportsNativeDialogs: false,
    pickDirectories: vi.fn().mockResolvedValue([]),
    pickFiles: vi.fn().mockResolvedValue([]),
    saveFile: vi.fn().mockResolvedValue(null),
    revealInFolder: vi.fn().mockResolvedValue(undefined),
    onFileDrop: vi.fn().mockResolvedValue(() => {}),
  };
}

describe("ScansView", () => {
  it("selects a folder via FsBrowserModal in --app mode and submits POST /api/v1/scans with profile_selector: null", async () => {
    let startPayload: unknown = null;
    const scans: ScanListItemDto[] = [];

    const fsRoot: FsListResponseDto = {
      path: "/home/user",
      parent: "/home",
      entries: [
        {
          name: "docs",
          path: "/home/user/docs",
          is_dir: true,
          is_symlink: false,
          is_hidden: false,
          size_bytes: null,
        },
      ],
      truncated: false,
      roots: ["/"],
    };

    const fsDocs: FsListResponseDto = {
      path: "/home/user/docs",
      parent: "/home/user",
      entries: [],
      truncated: false,
      roots: ["/"],
    };

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url === "/api/v1/scans") {
          return new Response(JSON.stringify({ items: scans }), {
            status: 200,
          });
        }

        if (method === "GET" && url.startsWith("/api/v1/fs/list")) {
          const listing = url.includes("docs") ? fsDocs : fsRoot;
          return new Response(JSON.stringify(listing), { status: 200 });
        }

        if (method === "POST" && url === "/api/v1/scans") {
          startPayload = JSON.parse(String(init?.body ?? "{}"));
          scans.push({
            scan_ulid: "01JSCAN0000000000000000001",
            display_name: "Docs scan",
            status: "running",
            created_at_ms: 1735689600000,
            updated_at_ms: 1735689600000,
            targets: ["/home/user/docs"],
            objects_scanned: 0,
            objects_affected: 0,
            objects_errored: 0,
            total_findings: 0,
            active: true,
          });
          return new Response(
            JSON.stringify({
              scan_ulid: "01JSCAN0000000000000000001",
              status: "running",
            }),
            { status: 201 },
          );
        }

        return new Response("not found", { status: 404 });
      },
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(
      <I18nProvider locale="ru">
        <ScansView
          client={client}
          dialogs={makeWebDialogs()}
          liveProgressByUlid={{}}
        />
      </I18nProvider>,
    );

    await screen.findByText("Сканирований пока нет.");

    fireEvent.click(screen.getByRole("button", { name: "Добавить каталог" }));
    fireEvent.click(await screen.findByText(/docs/));
    await waitFor(() => {
      expect(screen.getByText("/home/user/docs")).toBeInTheDocument();
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Выбрать текущий каталог" }),
    );

    expect(screen.getByText("/home/user/docs")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Название скана (необязательно)"), {
      target: { value: "Docs scan" },
    });
    fireEvent.click(screen.getByLabelText("Быстрый скан"));
    fireEvent.click(screen.getByRole("button", { name: "Запустить скан" }));

    expect(await screen.findByText("Docs scan")).toBeInTheDocument();
    expect(startPayload).toEqual({
      targets: ["/home/user/docs"],
      display_name: "Docs scan",
      profile_selector: null,
      fast_scan: true,
    });
  });

  it("renders live SSE byte progress, active object display_label, and executes pause/resume/cancel/delete actions", async () => {
    const calledActions: string[] = [];
    const scanRunning: ScanListItemDto = {
      scan_ulid: "01JSCAN_RUN",
      display_name: "Active Run",
      status: "running",
      created_at_ms: 1735689600000,
      updated_at_ms: 1735689600000,
      targets: ["/data/a"],
      objects_scanned: 5,
      objects_affected: 1,
      objects_errored: 0,
      total_findings: 2,
      active: true,
    };
    const scanPaused: ScanListItemDto = {
      scan_ulid: "01JSCAN_PAUSED",
      display_name: "Paused Run",
      status: "paused",
      created_at_ms: 1735689500000,
      updated_at_ms: 1735689550000,
      targets: ["/data/b"],
      objects_scanned: 3,
      objects_affected: 0,
      objects_errored: 0,
      total_findings: 0,
      active: true,
    };
    const scanDone: ScanListItemDto = {
      scan_ulid: "01JSCAN_DONE",
      display_name: "Done Run",
      status: "completed",
      created_at_ms: 1735689400000,
      updated_at_ms: 1735689450000,
      targets: ["/data/c"],
      objects_scanned: 10,
      objects_affected: 2,
      objects_errored: 0,
      total_findings: 4,
      active: false,
    };

    const overviewDto: ScanOverviewDto = {
      scan_ulid: "01JSCAN_DONE",
      display_name: "Done Run",
      status: "completed",
      created_at_ms: 1735689400000,
      finished_at_ms: 1735689450000,
      targets: ["/data/c"],
      objects_discovered: 12,
      objects_scanned: 10,
      objects_affected: 2,
      objects_skipped: 2,
      objects_errored: 0,
      total_findings: 4,
      bytes_scanned: 5 * 1024 * 1024,
      active: false,
    };

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url === "/api/v1/scans") {
          return new Response(
            JSON.stringify({ items: [scanRunning, scanPaused, scanDone] }),
            { status: 200 },
          );
        }

        if (method === "GET" && url === "/api/v1/scans/01JSCAN_DONE") {
          return new Response(JSON.stringify(overviewDto), { status: 200 });
        }

        if (method === "POST" && url.endsWith("/pause")) {
          calledActions.push("pause:01JSCAN_RUN");
          return new Response(
            JSON.stringify({ scan_ulid: "01JSCAN_RUN", status: "paused" }),
            { status: 200 },
          );
        }

        if (method === "POST" && url.endsWith("/cancel")) {
          calledActions.push("cancel:01JSCAN_RUN");
          return new Response(
            JSON.stringify({ scan_ulid: "01JSCAN_RUN", status: "cancelled" }),
            { status: 200 },
          );
        }

        if (method === "POST" && url.endsWith("/resume")) {
          calledActions.push("resume:01JSCAN_PAUSED");
          return new Response(
            JSON.stringify({ scan_ulid: "01JSCAN_PAUSED", status: "running" }),
            { status: 200 },
          );
        }

        if (method === "DELETE" && url === "/api/v1/scans/01JSCAN_DONE") {
          calledActions.push("delete:01JSCAN_DONE");
          return new Response(null, { status: 204 });
        }

        return new Response("not found", { status: 404 });
      },
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    const liveProgress: ScanProgressEvent = {
      type: "scan_progress",
      scan_ulid: "01JSCAN_RUN",
      status: "running",
      weighted_progress_pct: 64.5,
      discovery_finished: true,
      discovered_objects: 20,
      selected_objects: 20,
      scanned_objects: 13,
      affected_objects: 2,
      skipped_objects: 0,
      errored_objects: 0,
      total_findings: 7,
      bytes_scanned: 10 * 1024 * 1024,
      total_bytes: 16 * 1024 * 1024,
      elapsed_ms: 4000,
      bytes_per_sec: 12.5 * 1024 * 1024,
      files_per_sec: 3.2,
      eta_secs: 45,
      active_objects: [
        {
          display_label: "archive.zip :: report.pdf",
          bytes_read: 512 * 1024,
          total_bytes: 1024 * 1024,
        },
      ],
    };

    render(
      <I18nProvider locale="ru">
        <ScansView
          client={client}
          dialogs={makeWebDialogs()}
          liveProgressByUlid={{ "01JSCAN_RUN": liveProgress }}
        />
      </I18nProvider>,
    );

    expect(await screen.findByText("Active Run")).toBeInTheDocument();
    expect(screen.getByText("64.5%")).toBeInTheDocument();
    expect(screen.getByText("12.5 МБ/с")).toBeInTheDocument();
    expect(screen.getByText("3.2 файлов/с")).toBeInTheDocument();
    expect(screen.getByText("archive.zip :: report.pdf")).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "65",
    );

    fireEvent.click(screen.getByRole("button", { name: "Пауза" }));
    await waitFor(() => {
      expect(calledActions).toContain("pause:01JSCAN_RUN");
    });

    fireEvent.click(screen.getByRole("button", { name: "Стоп" }));
    await waitFor(() => {
      expect(calledActions).toContain("cancel:01JSCAN_RUN");
    });

    fireEvent.click(screen.getByRole("button", { name: "Продолжить" }));
    await waitFor(() => {
      expect(calledActions).toContain("resume:01JSCAN_PAUSED");
    });

    fireEvent.click(screen.getByRole("button", { name: "Подробнее" }));
    expect(await screen.findByText("5.0 МБ")).toBeInTheDocument();

    const deleteButtons = screen.getAllByRole("button", { name: "Удалить" });
    fireEvent.click(deleteButtons[deleteButtons.length - 1]);
    await waitFor(() => {
      expect(calledActions).toContain("delete:01JSCAN_DONE");
    });
  });

  it("supports Tauri pickDirectories and onFileDrop, plus 409 retryable and 423 locked handling", async () => {
    let dropHandler: ((paths: string[]) => void) | null = null;
    const onWorkspaceLocked = vi.fn();

    const tauriDialogs: DialogAdapter = {
      supportsNativeDialogs: true,
      pickDirectories: vi.fn().mockResolvedValue(["/tauri/picked"]),
      pickFiles: vi.fn().mockResolvedValue([]),
      saveFile: vi.fn().mockResolvedValue(null),
      revealInFolder: vi.fn().mockResolvedValue(undefined),
      onFileDrop: vi.fn(async (handler) => {
        dropHandler = handler;
        return () => {};
      }),
    };

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url === "/api/v1/scans") {
          return new Response(
            JSON.stringify({
              items: [
                {
                  scan_ulid: "01JSCAN_BUSY",
                  display_name: "Busy Scan",
                  status: "completed",
                  created_at_ms: 1735689600000,
                  updated_at_ms: 1735689600000,
                  targets: ["/data"],
                  objects_scanned: 1,
                  objects_affected: 0,
                  objects_errored: 0,
                  total_findings: 0,
                  active: false,
                },
              ],
            }),
            { status: 200 },
          );
        }

        if (method === "POST" && url === "/api/v1/scans") {
          return new Response(
            JSON.stringify({
              code: "locked",
              message: "workspace locked",
              retryable: false,
              details: {},
            }),
            { status: 423 },
          );
        }

        if (method === "DELETE" && url === "/api/v1/scans/01JSCAN_BUSY") {
          return new Response(
            JSON.stringify({
              code: "conflict",
              message: "busy",
              retryable: true,
              details: {},
            }),
            { status: 409 },
          );
        }

        return new Response("not found", { status: 404 });
      },
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
      onWorkspaceLocked,
    });

    render(
      <I18nProvider locale="ru">
        <ScansView
          client={client}
          dialogs={tauriDialogs}
          liveProgressByUlid={{}}
        />
      </I18nProvider>,
    );

    await screen.findByText("Busy Scan");

    fireEvent.click(screen.getByRole("button", { name: "Добавить каталог" }));
    expect(await screen.findByText("/tauri/picked")).toBeInTheDocument();

    await waitFor(() => {
      expect(dropHandler).not.toBeNull();
    });
    act(() => {
      dropHandler!(["/tauri/dropped"]);
    });
    expect(await screen.findByText("/tauri/dropped")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Запустить скан" }));
    await waitFor(() => {
      expect(onWorkspaceLocked).toHaveBeenCalledTimes(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Удалить" }));
    expect(
      await screen.findByText(/Ресурс временно занят/),
    ).toBeInTheDocument();
  });

  it("uses --accent-text on running status badge and disables all scan action buttons while an action is in flight", async () => {
    let resolvePause!: () => void;
    const pausePending = new Promise<void>((resolve) => {
      resolvePause = resolve;
    });

    const scanRunning: ScanListItemDto = {
      scan_ulid: "01JSCAN_RUN_A",
      display_name: "Scan A",
      status: "running",
      created_at_ms: 1735689600000,
      updated_at_ms: 1735689600000,
      targets: ["/data/a"],
      objects_scanned: 1,
      objects_affected: 0,
      objects_errored: 0,
      total_findings: 0,
      active: true,
    };
    const scanDone: ScanListItemDto = {
      scan_ulid: "01JSCAN_DONE_B",
      display_name: "Scan B",
      status: "completed",
      created_at_ms: 1735689500000,
      updated_at_ms: 1735689550000,
      targets: ["/data/b"],
      objects_scanned: 2,
      objects_affected: 0,
      objects_errored: 0,
      total_findings: 0,
      active: false,
    };

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url === "/api/v1/scans") {
          return new Response(
            JSON.stringify({ items: [scanRunning, scanDone] }),
            { status: 200 },
          );
        }

        if (method === "POST" && url.endsWith("/pause")) {
          await pausePending;
          return new Response(
            JSON.stringify({ scan_ulid: "01JSCAN_RUN_A", status: "paused" }),
            { status: 200 },
          );
        }

        return new Response("not found", { status: 404 });
      },
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(
      <I18nProvider locale="ru">
        <ScansView
          client={client}
          dialogs={makeWebDialogs()}
          liveProgressByUlid={{}}
        />
      </I18nProvider>,
    );

    await screen.findByText("Scan A");

    const runningBadge = screen.getByText("Выполняется");
    expect(runningBadge.className).toContain("text-[var(--accent-text)]");

    const pauseBtn = screen.getByRole("button", { name: "Пауза" });
    const cancelBtn = screen.getByRole("button", { name: "Стоп" });
    const deleteBtn = screen.getByRole("button", { name: "Удалить" });

    expect(deleteBtn).not.toBeDisabled();
    fireEvent.click(pauseBtn);

    await waitFor(() => {
      expect(pauseBtn).toBeDisabled();
      expect(cancelBtn).toBeDisabled();
      expect(deleteBtn).toBeDisabled();
    });

    resolvePause();

    await waitFor(() => {
      expect(pauseBtn).not.toBeDisabled();
      expect(cancelBtn).not.toBeDisabled();
      expect(deleteBtn).not.toBeDisabled();
    });
  });
});
