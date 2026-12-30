import { describe, expect, it, vi } from "vitest";
import { ApiClient } from "./client";
import type { SseEventDto } from "./generated";
import { connectEvents, type SseConnectionStatus } from "./sse";

function streamFromChunks(chunks: string[]): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  let index = 0;
  return new ReadableStream<Uint8Array>({
    pull(controller) {
      if (index < chunks.length) {
        controller.enqueue(encoder.encode(chunks[index]));
        index += 1;
      } else {
        controller.close();
      }
    },
  });
}

describe("connectEvents (fetch-SSE)", () => {
  it("parses fragmented SSE frames with Bearer auth in Tauri mode", async () => {
    const events: SseEventDto[] = [];
    const statuses: SseConnectionStatus[] = [];

    const fetchImpl = vi.fn().mockImplementationOnce(async (input: RequestInfo | URL, init?: RequestInit) => {
      expect(String(input)).toBe("http://127.0.0.1:45678/api/v1/events");
      const headers = new Headers(init?.headers);
      expect(headers.get("Authorization")).toBe("Bearer tauri-sse-tok");
      expect(headers.get("Accept")).toBe("text/event-stream");

      return new Response(
        streamFromChunks([
          'data: {"type":"heartbeat",',
          '"server_time_ms":1700000000000}\n\n',
          ': keepalive comment\n\n',
          'data: {"type":"key_status_changed"}\n\n',
          'data: {"type":"packs_changed","packs_count":4}\r\n\r\n',
        ]),
        {
          status: 200,
          headers: { "Content-Type": "text/event-stream" },
        },
      );
    });

    const client = new ApiClient({
      isTauri: () => true,
      invokeTauri: vi.fn().mockResolvedValue({
        baseUrl: "http://127.0.0.1:45678",
        token: "tauri-sse-tok",
        transport: "tauri",
        platform: "linux",
      }),
      fetchImpl,
    });
    await client.init();

    let handle: { close(): void } | null = null;
    await new Promise<void>((resolve) => {
      handle = connectEvents(
        client,
        {
          onEvent: (evt) => {
            events.push(evt);
            if (events.length === 2) {
              handle?.close();
              resolve();
            }
          },
          onStatusChange: (s) => statuses.push(s),
        },
        {
          sleep: async () => new Promise(() => {}),
        },
      );
    });

    expect(events).toEqual([
      { type: "heartbeat", server_time_ms: 1700000000000 },
      { type: "packs_changed", packs_count: 4 },
    ]);
    expect(statuses).toContain("connecting");
    expect(statuses).toContain("connected");
    expect(statuses.at(-1)).toBe("disconnected");
  });

  it("stops immediately on 401 and calls onSessionExpired without reconnecting", async () => {
    const onSessionExpiredClient = vi.fn();
    const onSessionExpiredHandler = vi.fn();
    const sleep = vi.fn();
    const statuses: SseConnectionStatus[] = [];

    const fetchImpl = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ code: "unauthorized", message: "nope", retryable: false, details: {} }), {
        status: 401,
      }),
    );

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
      onSessionExpired: onSessionExpiredClient,
    });

    await new Promise<void>((resolve) => {
      connectEvents(
        client,
        {
          onEvent: () => {},
          onStatusChange: (s) => {
            statuses.push(s);
            if (s === "disconnected") resolve();
          },
          onSessionExpired: onSessionExpiredHandler,
        },
        { sleep },
      );
    });

    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(onSessionExpiredHandler).toHaveBeenCalledTimes(1);
    expect(onSessionExpiredClient).toHaveBeenCalledTimes(1);
    expect(statuses).toEqual(["connecting", "disconnected"]);
  });

  it("reconnects with bounded backoff on 5xx / EOF and invokes onReconnected", async () => {
    const sleepDelays: number[] = [];
    const onReconnected = vi.fn();
    const statuses: SseConnectionStatus[] = [];
    let attempt = 0;

    const fetchImpl = vi.fn().mockImplementation(async () => {
      attempt += 1;
      if (attempt === 1) {
        return new Response("bad gateway", { status: 502 });
      }
      if (attempt === 2) {
        throw new TypeError("network down");
      }
      return new Response(
        streamFromChunks(['data: {"type":"heartbeat","server_time_ms":42}\n\n']),
        { status: 200, headers: { "Content-Type": "text/event-stream" } },
      );
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    let handle: { close(): void } | null = null;
    await new Promise<void>((resolve) => {
      handle = connectEvents(
        client,
        {
          onEvent: () => {
            handle?.close();
            resolve();
          },
          onStatusChange: (s) => statuses.push(s),
          onReconnected,
        },
        {
          backoffMs: [1000, 2000, 4000, 10000],
          sleep: async (ms) => {
            sleepDelays.push(ms);
          },
        },
      );
    });

    expect(sleepDelays).toEqual([1000, 2000]);
    expect(onReconnected).toHaveBeenCalledTimes(1);
    expect(statuses).toContain("reconnecting");
    expect(statuses).toContain("connected");
  });
});
