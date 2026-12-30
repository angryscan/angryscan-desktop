import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "../api/client";
import { I18nProvider } from "../i18n/I18nProvider";
import { UnlockModal } from "./UnlockModal";

describe("UnlockModal", () => {
  it("focuses passphrase input on open, traps Tab when focus escapes, and restores previous focus on close", () => {
    const trigger = document.createElement("button");
    trigger.textContent = "Open";
    document.body.appendChild(trigger);
    trigger.focus();

    const onClose = vi.fn();
    const { rerender } = render(
      <I18nProvider locale="ru">
        <UnlockModal
          open
          onClose={onClose}
          onUnlock={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );

    const input = screen.getByLabelText("Парольная фраза");
    expect(input).not.toHaveAttribute("autofocus");
    expect(document.activeElement).toBe(input);

    // Move focus outside dialog, then press Tab -> focus returns inside dialog
    trigger.focus();
    expect(document.activeElement).toBe(trigger);
    fireEvent.keyDown(document, { key: "Tab" });
    expect(document.activeElement).toBe(input);

    // Shift+Tab from first focusable wraps to last focusable inside dialog
    fireEvent.keyDown(document, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Отмена" }),
    );

    // Rerender with a new onClose reference must not steal focus back to input
    rerender(
      <I18nProvider locale="ru">
        <UnlockModal
          open
          onClose={vi.fn()}
          onUnlock={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Отмена" }),
    );

    // Close modal -> previous focus restored
    rerender(
      <I18nProvider locale="ru">
        <UnlockModal
          open={false}
          onClose={onClose}
          onUnlock={vi.fn().mockResolvedValue(undefined)}
        />
      </I18nProvider>,
    );
    expect(document.activeElement).toBe(trigger);
    document.body.removeChild(trigger);
  });

  it("shows CapsLock warning and localized 422 wrong_passphrase / 429 Retry-After errors", async () => {
    const onUnlock = vi
      .fn()
      .mockRejectedValueOnce(
        new ApiError({
          status: 422,
          code: "wrong_passphrase",
          message: "wrong passphrase",
          retryable: false,
        }),
      )
      .mockRejectedValueOnce(
        new ApiError({
          status: 429,
          code: "rate_limited",
          message: "too many attempts",
          retryable: true,
          retryAfterSecs: 15,
        }),
      );

    const onClose = vi.fn();
    render(
      <I18nProvider locale="ru">
        <UnlockModal open onClose={onClose} onUnlock={onUnlock} />
      </I18nProvider>,
    );

    const input = screen.getByLabelText("Парольная фраза");
    fireEvent.keyDown(input, {
      key: "A",
      modifierCapsLock: true,
    });
    expect(screen.getByText("Включён Caps Lock")).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "bad-pass" } });
    fireEvent.submit(input.closest("form")!);

    expect(
      await screen.findByText(/Неверная парольная фраза/),
    ).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: "bad-pass-2" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => {
      expect(screen.getByText(/15 с/)).toBeInTheDocument();
    });
    expect(onClose).not.toHaveBeenCalled();
  });
});
