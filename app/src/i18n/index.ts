import { createContext, useContext } from "react";
import { ApiError } from "../api/client";
import type {
  KeyProviderDto,
  KeySourceDto,
  KeyWarningDto,
  LocaleDto,
  PackOriginDto,
  ScanStatusDto,
  TransportModeDto,
  WorkspaceModeDto,
} from "../api/generated";
import { en } from "./en";
import { ru } from "./ru";
import type { I18nDictionary } from "./types";

export type { I18nDictionary } from "./types";

export const dictionaries: Record<LocaleDto, I18nDictionary> = {
  ru,
  en,
};

export function getDictionary(locale: LocaleDto): I18nDictionary {
  return dictionaries[locale] ?? ru;
}

export function formatKeySource(
  locale: LocaleDto,
  source: KeySourceDto | null,
): string {
  const dict = getDictionary(locale);
  if (source === null) return dict.key.sourceUnknown;
  return dict.key.sources[source];
}

export function formatKeyProvider(
  locale: LocaleDto,
  provider: KeyProviderDto,
): string {
  return getDictionary(locale).key.providers[provider];
}

export function formatKeyWarning(
  locale: LocaleDto,
  warning: KeyWarningDto | null,
): string | null {
  if (warning === null) return null;
  return getDictionary(locale).key.warnings[warning];
}

export function formatPackOrigin(
  locale: LocaleDto,
  origin: PackOriginDto,
): string {
  return getDictionary(locale).packs.origins[origin];
}

export function formatScanStatus(
  locale: LocaleDto,
  status: ScanStatusDto,
): string {
  return getDictionary(locale).scans.statuses[status];
}

export function formatWorkspaceMode(
  locale: LocaleDto,
  mode: WorkspaceModeDto,
): string {
  return getDictionary(locale).settings.workspaceModes[mode];
}

export function formatTransportMode(
  locale: LocaleDto,
  transport: TransportModeDto,
): string {
  return getDictionary(locale).settings.transports[transport];
}

export function formatBytes(locale: LocaleDto, bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return locale === "ru" ? "0 Б" : "0 B";
  }
  const units =
    locale === "ru"
      ? ["Б", "КБ", "МБ", "ГБ", "ТБ"]
      : ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  const formatted =
    unitIndex === 0
      ? Math.round(value).toString()
      : value >= 100
        ? value.toFixed(0)
        : value.toFixed(1);
  return `${formatted} ${units[unitIndex]}`;
}

export function formatDurationSecs(
  locale: LocaleDto,
  seconds: number | null,
): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) {
    return getDictionary(locale).scans.etaUnknown;
  }
  const total = Math.round(seconds);
  const hours = Math.floor(total / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (locale === "ru") {
    if (hours > 0) return `${hours} ч ${mins} мин`;
    if (mins > 0) return `${mins} мин ${secs} с`;
    return `${secs} с`;
  }
  if (hours > 0) return `${hours}h ${mins}m`;
  if (mins > 0) return `${mins}m ${secs}s`;
  return `${secs}s`;
}

export function formatApiError(locale: LocaleDto, error: unknown): string {
  const dict = getDictionary(locale);

  if (error instanceof ApiError) {
    if (error.status === 401 || error.code === "unauthorized") {
      return dict.errors.unauthorized;
    }
    if (error.status === 423 || error.code === "locked" || error.code === "passphrase_required") {
      return dict.errors.locked;
    }
    if (error.status === 429 || error.code === "rate_limited") {
      return dict.errors.rateLimited(error.retryAfterSecs);
    }
    if (error.code === "wrong_passphrase") {
      return dict.errors.wrongPassphrase;
    }
    if (error.code === "pack_untrusted_key") {
      return dict.errors.packUntrustedKey(error.details.key_id_hex);
    }
    if (error.code === "scan_already_active") {
      return dict.errors.scanAlreadyActive;
    }
    if (error.status === 413 || error.code === "payload_too_large") {
      return dict.errors.payloadTooLarge;
    }
    if (error.status === 403 || error.code === "forbidden") {
      return dict.errors.forbidden;
    }
    if (error.status === 404 || error.code === "not_found") {
      return dict.errors.notFound;
    }
    if (error.status === 409 || error.code === "conflict") {
      return error.retryable
        ? dict.errors.conflictRetryable
        : dict.errors.conflict;
    }
    if (
      error.status === 400 ||
      error.status === 415 ||
      error.status === 422 ||
      error.code === "bad_request" ||
      error.code === "unsupported_media_type" ||
      error.code === "validation_error"
    ) {
      return dict.errors.validation;
    }
    if (error.status === 504 || error.code === "timeout") {
      return dict.errors.timeout;
    }
    return dict.errors.internal;
  }

  return dict.errors.network;
}

export interface I18nContextValue {
  locale: LocaleDto;
  t: I18nDictionary;
}

export const I18nContext = createContext<I18nContextValue>({
  locale: "ru",
  t: ru,
});

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
