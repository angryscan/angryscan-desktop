import { describe, expect, it } from "vitest";
import { ApiError } from "../api/client";
import type {
  KeyProviderDto,
  KeySourceDto,
  LocaleDto,
  PackOriginDto,
  ScanStatusDto,
} from "../api/generated";
import {
  formatApiError,
  formatKeyProvider,
  formatKeySource,
  formatKeyWarning,
  formatPackOrigin,
  formatScanStatus,
  formatTransportMode,
  formatWorkspaceMode,
} from "./index";

const LOCALES: LocaleDto[] = ["ru", "en"];

describe("i18n formatters", () => {
  it("never exposes raw Rust/CLI enum tokens in RU or EN", () => {
    const rawTokens = [
      "os_keystore",
      "local_file",
      "explicit_passphrase",
      "explicit_key_file",
      "ephemeral_session_key",
      "binary_adjacent",
      "env_var",
      "key_file",
      "pack_untrusted_key",
      "wrong_passphrase",
      "scan_already_active",
    ];

    const keySources: Array<KeySourceDto | null> = [
      "os_keystore",
      "local_file",
      "explicit_passphrase",
      "explicit_key_file",
      "ephemeral",
      null,
    ];
    const keyProviders: KeyProviderDto[] = ["auto", "passphrase", "key_file"];
    const packOrigins: PackOriginDto[] = [
      "workspace",
      "binary_adjacent",
      "env_var",
      "explicit",
    ];
    const scanStatuses: ScanStatusDto[] = [
      "running",
      "paused",
      "completed",
      "cancelled",
      "failed",
      "interrupted",
    ];

    for (const locale of LOCALES) {
      const outputs: string[] = [
        ...keySources.map((s) => formatKeySource(locale, s)),
        ...keyProviders.map((p) => formatKeyProvider(locale, p)),
        formatKeyWarning(locale, "ephemeral_session_key") ?? "",
        ...packOrigins.map((o) => formatPackOrigin(locale, o)),
        ...scanStatuses.map((s) => formatScanStatus(locale, s)),
        formatWorkspaceMode(locale, "installed"),
        formatWorkspaceMode(locale, "portable"),
        formatTransportMode(locale, "tauri"),
        formatTransportMode(locale, "web"),
      ];

      for (const out of outputs) {
        expect(out.trim().length).toBeGreaterThan(0);
        for (const raw of rawTokens) {
          expect(out).not.toContain(raw);
        }
      }
    }
  });

  it("formats ApiError codes including 422 wrong_passphrase, 429 retryAfterSecs, and pack_untrusted_key", () => {
    const wrongPass = new ApiError({
      status: 422,
      code: "wrong_passphrase",
      message: "wrong_passphrase",
      retryable: false,
    });
    expect(formatApiError("ru", wrongPass)).toContain("парольн");
    expect(formatApiError("en", wrongPass)).toContain("passphrase");

    const rateLimit = new ApiError({
      status: 429,
      code: "rate_limited",
      message: "Too many requests",
      retryable: true,
      retryAfterSecs: 12,
    });
    expect(formatApiError("ru", rateLimit)).toContain("12");
    expect(formatApiError("en", rateLimit)).toContain("12");

    const untrusted = new ApiError({
      status: 422,
      code: "pack_untrusted_key",
      message: "pack_untrusted_key",
      retryable: false,
      details: { key_id_hex: "deadbeef" },
    });
    expect(formatApiError("ru", untrusted)).toContain("deadbeef");
    expect(formatApiError("ru", untrusted)).not.toContain("pack_untrusted_key");
    expect(formatApiError("en", untrusted)).toContain("deadbeef");

    const badReq = new ApiError({
      status: 400,
      code: "bad_request",
      message: "bad request",
      retryable: false,
    });
    expect(formatApiError("en", badReq)).toContain("check the entered values");

    const unsupported = new ApiError({
      status: 415,
      code: "unsupported_media_type",
      message: "unsupported",
      retryable: false,
    });
    expect(formatApiError("ru", unsupported)).toContain("корректность");
  });
});
