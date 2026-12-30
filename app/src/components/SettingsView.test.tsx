import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopPrefsDto, SystemStatusDto } from "../api/generated";
import { I18nProvider } from "../i18n/I18nProvider";
import { SettingsView } from "./SettingsView";

const basePrefs: DesktopPrefsDto = {
  schema_version: 1,
  theme: "dark",
  locale: "ru",
  shell: "sidebar",
  sidebar_collapsed: false,
  close_to_tray: true,
  notifications_enabled: true,
  hide_values_on_blur: true,
};

const baseStatus: SystemStatusDto = {
  version: "0.1.0",
  transport: "web",
  workspace_mode: "portable",
  data_dir: "/workspace/data",
  key_status: {
    provider: "passphrase",
    unlocked: true,
    key_source: "ephemeral",
    key_warning: "ephemeral_session_key",
    key_id_hex: "0123456789abcdef",
  },
  tray_available: false,
  packs_count: 2,
  active_scan_ulids: [],
};

describe("SettingsView", () => {
  it("disables close_to_tray when tray_available is false and shows explanation", () => {
    render(
      <I18nProvider locale="ru">
        <SettingsView
          prefs={basePrefs}
          status={baseStatus}
          onUpdatePrefs={vi.fn().mockResolvedValue(undefined)}
          onOpenUnlock={vi.fn()}
          onLockKeys={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );

    const closeToTrayCheckbox = screen.getByLabelText(
      "Сворачивать в трей при закрытии",
    );
    expect(closeToTrayCheckbox).toBeDisabled();
    expect(
      screen.getByText(/Системный трей недоступен/),
    ).toBeInTheDocument();
  });

  it("displays ephemeral warning, localized enums without raw tokens, and persists preference changes", () => {
    const onUpdatePrefs = vi.fn().mockResolvedValue(undefined);
    render(
      <I18nProvider locale="ru">
        <SettingsView
          prefs={basePrefs}
          status={baseStatus}
          onUpdatePrefs={onUpdatePrefs}
          onOpenUnlock={vi.fn()}
          onLockKeys={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );

    expect(
      screen.getByText("Используется временный сеансовый ключ"),
    ).toBeInTheDocument();
    expect(screen.getByText("Портативный")).toBeInTheDocument();
    expect(screen.getByText("Локальный веб (--app)")).toBeInTheDocument();
    expect(screen.getByText("Недоступен")).toBeInTheDocument();

    // Must not leak raw enum strings
    expect(screen.queryByText(/ephemeral_session_key/)).not.toBeInTheDocument();

    // Switch to topbar shell
    fireEvent.click(screen.getByRole("button", { name: "Верхняя капсула" }));
    expect(onUpdatePrefs).toHaveBeenCalledWith(
      expect.objectContaining({ shell: "topbar" }),
    );
  });

  it("keeps close_to_tray disabled when status is not yet loaded", () => {
    render(
      <I18nProvider locale="en">
        <SettingsView
          prefs={basePrefs}
          status={null}
          onUpdatePrefs={vi.fn().mockResolvedValue(undefined)}
          onOpenUnlock={vi.fn()}
          onLockKeys={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );

    expect(screen.getByLabelText("Minimize to tray on close")).toBeDisabled();
  });
});
