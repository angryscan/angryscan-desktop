import type { ApiClient } from "./client";
import type { SseEventDto } from "./generated";

export type SseConnectionStatus =
  | "connecting"
  | "connected"
  | "reconnecting"
  | "disconnected";

export interface SseHandlers {
  onEvent: (event: SseEventDto) => void;
  onStatusChange?: (status: SseConnectionStatus) => void;
  onReconnected?: () => void;
  onSessionExpired?: () => void;
}

export interface SseOptions {
  backoffMs?: number[];
  sleep?: (ms: number, signal: AbortSignal) => Promise<void>;
}

export interface SseConnection {
  close(): void;
}

const DEFAULT_BACKOFF_MS = [1000, 2000, 4000, 8000, 10000];

function defaultSleep(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

function isKeyStatusLike(value: unknown): boolean {
  if (typeof value !== "object" || value === null) return false;
  const obj = value as Record<string, unknown>;
  return (
    typeof obj.provider === "string" &&
    typeof obj.unlocked === "boolean" &&
    (obj.key_source === null || typeof obj.key_source === "string") &&
    (obj.key_warning === null || typeof obj.key_warning === "string") &&
    (obj.key_id_hex === null || typeof obj.key_id_hex === "string")
  );
}

function isSseEventDto(value: unknown): value is SseEventDto {
  if (typeof value !== "object" || value === null) return false;
  const obj = value as Record<string, unknown>;
  switch (obj.type) {
    case "heartbeat":
      return typeof obj.server_time_ms === "number";
    case "packs_changed":
      return typeof obj.packs_count === "number";
    case "key_status_changed":
      return isKeyStatusLike(obj.key_status);
    case "scan_state_changed":
      return (
        typeof obj.scan_ulid === "string" && typeof obj.status === "string"
      );
    case "scan_progress":
      return (
        typeof obj.scan_ulid === "string" &&
        typeof obj.status === "string" &&
        typeof obj.weighted_progress_pct === "number" &&
        Array.isArray(obj.active_objects)
      );
    default:
      return false;
  }
}

export function connectEvents(
  client: ApiClient,
  handlers: SseHandlers,
  options: SseOptions = {},
): SseConnection {
  const backoffSteps =
    options.backoffMs && options.backoffMs.length > 0
      ? options.backoffMs
      : DEFAULT_BACKOFF_MS;
  const sleep = options.sleep ?? defaultSleep;

  const controller = new AbortController();
  let closed = false;
  let currentStatus: SseConnectionStatus | null = null;

  const emitStatus = (next: SseConnectionStatus) => {
    if (currentStatus === next) return;
    currentStatus = next;
    handlers.onStatusChange?.(next);
  };

  const close = () => {
    if (closed) return;
    closed = true;
    controller.abort();
    emitStatus("disconnected");
  };

  const runLoop = async () => {
    let attempt = 0;
    let hadFailure = false;

    while (!closed && !controller.signal.aborted) {
      emitStatus(hadFailure ? "reconnecting" : "connecting");

      try {
        const headers = new Headers(client.getAuthHeaders());
        headers.set("Accept", "text/event-stream");

        const response = await client.getFetch()(
          client.buildUrl("/api/v1/events"),
          {
            method: "GET",
            headers,
            credentials: "same-origin",
            cache: "no-store",
            signal: controller.signal,
          },
        );

        if (response.status === 401) {
          closed = true;
          emitStatus("disconnected");
          client.notifySessionExpired();
          handlers.onSessionExpired?.();
          return;
        }

        if (!response.ok || !response.body) {
          throw new Error(`SSE HTTP ${response.status}`);
        }

        const wasReconnect = hadFailure;
        attempt = 0;
        hadFailure = false;
        emitStatus("connected");
        if (wasReconnect) {
          handlers.onReconnected?.();
        }

        await consumeSseStream(response.body, controller.signal, (data) => {
          if (closed) return;
          try {
            const parsed: unknown = JSON.parse(data);
            if (isSseEventDto(parsed)) {
              handlers.onEvent(parsed);
            }
          } catch {
            // Ignore malformed JSON frames and keep the stream alive.
          }
        });

        // Stream reached EOF cleanly; treat as disconnect unless closed.
        if (closed || controller.signal.aborted) {
          return;
        }
        hadFailure = true;
      } catch {
        if (closed || controller.signal.aborted) {
          return;
        }
        hadFailure = true;
      }

      emitStatus("reconnecting");
      const delayMs =
        backoffSteps[Math.min(attempt, backoffSteps.length - 1)] ?? 10000;
      attempt += 1;
      await sleep(delayMs, controller.signal);
    }
  };

  void runLoop();

  return { close };
}

async function consumeSseStream(
  stream: ReadableStream<Uint8Array>,
  signal: AbortSignal,
  onDataFrame: (data: string) => void,
): Promise<void> {
  const reader = stream.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";
  let dataLines: string[] = [];

  const flushEvent = () => {
    if (dataLines.length === 0) return;
    const payload = dataLines.join("\n");
    dataLines = [];
    onDataFrame(payload);
  };

  const processLine = (rawLine: string) => {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    if (line === "") {
      flushEvent();
      return;
    }
    if (line.startsWith(":")) {
      return;
    }
    if (line.startsWith("data:")) {
      const value = line.slice(5);
      dataLines.push(value.startsWith(" ") ? value.slice(1) : value);
    }
  };

  try {
    while (!signal.aborted) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });

      let newlineIdx = buffer.indexOf("\n");
      while (newlineIdx !== -1) {
        const line = buffer.slice(0, newlineIdx);
        buffer = buffer.slice(newlineIdx + 1);
        processLine(line);
        newlineIdx = buffer.indexOf("\n");
      }
    }

    buffer += decoder.decode();
    if (buffer.length > 0) {
      processLine(buffer);
    }
    flushEvent();
  } finally {
    try {
      await reader.cancel();
    } catch {
      // Ignore reader cancel errors during abort.
    }
  }
}
