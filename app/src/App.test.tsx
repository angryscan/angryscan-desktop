import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App";
import type {
  DesktopPrefsDto,
  SseEventDto,
  SystemStatusDto,
} from "./api/generated";

describe("App", () => {
  it("renders the application title in web mode by default", () => {
    render(<App />);
    expect(
      screen.getByRole("heading", { name: "Angry Data Scanner" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/Desktop UI foundation \(web\)/),
    ).toBeInTheDocument();
  });

  it("detects Tauri runtime when __TAURI_INTERNALS__ is present on window", () => {
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    try {
      const { container } = render(<App />);
      expect(
        container.querySelector('[data-transport="tauri"]'),
      ).toBeInTheDocument();
      expect(
        screen.getByText(/Desktop UI foundation \(tauri\)/),
      ).toBeInTheDocument();
    } finally {
      delete win.__TAURI_INTERNALS__;
    }
  });

  it("accepts generated wire DTOs for status, prefs, and SSE events", () => {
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

    render(<App initialStatus={status} initialPrefs={prefs} />);
    expect(
      screen.getByText(/Desktop UI foundation \(tauri\)/),
    ).toBeInTheDocument();
    expect(screen.getByText("v0.1.0 · installed")).toBeInTheDocument();
    expect(heartbeat.type).toBe("heartbeat");
  });
});
