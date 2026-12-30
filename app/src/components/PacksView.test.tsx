import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiClient } from "../api/client";
import type { PackInfoDto } from "../api/generated";
import { I18nProvider } from "../i18n/I18nProvider";
import { PacksView } from "./PacksView";

const VALID_PUBKEY_HEX = "a".repeat(64);

const samplePacks: PackInfoDto[] = [
  {
    pack_id: "ru-pii",
    version: "1.2.0",
    key_id_hex: "1122334455667788",
    display_name: "Российские ПДн",
    description: "Базовый набор детекторов",
    publisher: "ADS",
    file_name: "ru-pii.adspack",
    size_bytes: 2048,
    trusted: true,
    detector_count: 14,
    origin: "workspace",
    deletable: true,
  },
  {
    pack_id: "bundled-core",
    version: "1.0.0",
    key_id_hex: "8877665544332211",
    display_name: null,
    description: null,
    publisher: null,
    file_name: "bundled-core.adspack",
    size_bytes: 4096,
    trusted: true,
    detector_count: 6,
    origin: "binary_adjacent",
    deletable: false,
  },
];

describe("PacksView", () => {
  it("renders localized origins without raw enum tokens and shows delete only when deletable", async () => {
    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith("/api/v1/packs")) {
        return new Response(JSON.stringify({ items: samplePacks }), {
          status: 200,
        });
      }
      return new Response("not found", { status: 404 });
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(
      <I18nProvider locale="ru">
        <PacksView client={client} />
      </I18nProvider>,
    );

    expect(await screen.findByText("Российские ПДн")).toBeInTheDocument();
    expect(screen.getByText("Рабочая область")).toBeInTheDocument();
    expect(screen.getByText("Рядом с приложением")).toBeInTheDocument();
    expect(screen.queryByText(/binary_adjacent/)).not.toBeInTheDocument();

    const deleteButtons = screen.getAllByRole("button", { name: "Удалить" });
    expect(deleteButtons).toHaveLength(1);
  });

  it("handles 2-step import on 422 pack_untrusted_key via .pub file and retries with X-ADS-Trust-Pubkey", async () => {
    let importCalls = 0;
    let receivedTrustHeader: string | null = null;
    const packsState: PackInfoDto[] = [...samplePacks];

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url.startsWith("/api/v1/packs")) {
          return new Response(JSON.stringify({ items: packsState }), {
            status: 200,
          });
        }

        if (method === "POST" && url.startsWith("/api/v1/packs/import")) {
          importCalls += 1;
          const headers = new Headers(init?.headers);
          const trustHeader = headers.get("X-ADS-Trust-Pubkey");

          if (!trustHeader) {
            return new Response(
              JSON.stringify({
                code: "pack_untrusted_key",
                message: "untrusted signing key",
                retryable: false,
                details: { key_id_hex: "deadbeef12345678" },
              }),
              { status: 422 },
            );
          }

          receivedTrustHeader = trustHeader;
          const imported: PackInfoDto = {
            pack_id: "custom-pack",
            version: "2.0.0",
            key_id_hex: "deadbeef12345678",
            display_name: "Custom Pack",
            description: null,
            publisher: "Custom",
            file_name: "custom-pack.adspack",
            size_bytes: 1024,
            trusted: true,
            detector_count: 5,
            origin: "workspace",
            deletable: true,
          };
          packsState.push(imported);
          return new Response(
            JSON.stringify({ imported, trust_added: true }),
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
        <PacksView client={client} />
      </I18nProvider>,
    );

    await screen.findByText("Российские ПДн");

    const fileInput = screen.getByLabelText("Импортировать .adspack");
    const packFile = new File([new Uint8Array([1, 2, 3, 4])], "custom.adspack", {
      type: "application/octet-stream",
    });
    fireEvent.change(fileInput, { target: { files: [packFile] } });

    expect(
      await screen.findByText(/deadbeef12345678/),
    ).toBeInTheDocument();
    expect(importCalls).toBe(1);

    const pubInput = screen.getByLabelText("Загрузить .pub файл");
    const pubFile = new File([`${VALID_PUBKEY_HEX}\n`], "signer.pub", {
      type: "text/plain",
    });
    fireEvent.change(pubInput, { target: { files: [pubFile] } });

    await waitFor(() => {
      expect(
        screen.getByLabelText("Публичный ключ Ed25519 (64 hex-символа)"),
      ).toHaveValue(VALID_PUBKEY_HEX);
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Доверять ключу и импортировать" }),
    );

    expect(await screen.findByText("Custom Pack")).toBeInTheDocument();
    expect(importCalls).toBe(2);
    expect(receivedTrustHeader).toBe(VALID_PUBKEY_HEX);
  });

  it("deletes a workspace pack by file_name after confirmation", async () => {
    let deletedUrl = "";
    let packsState: PackInfoDto[] = [...samplePacks];

    const fetchImpl = vi.fn(
      async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const method = init?.method ?? "GET";

        if (method === "GET" && url.startsWith("/api/v1/packs")) {
          return new Response(JSON.stringify({ items: packsState }), {
            status: 200,
          });
        }

        if (method === "DELETE" && url.startsWith("/api/v1/packs/")) {
          deletedUrl = url;
          packsState = packsState.filter(
            (p) => p.file_name !== "ru-pii.adspack",
          );
          return new Response(
            JSON.stringify({ deleted_file_name: "ru-pii.adspack" }),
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
        <PacksView client={client} />
      </I18nProvider>,
    );

    await screen.findByText("Российские ПДн");

    fireEvent.click(screen.getByRole("button", { name: "Удалить" }));
    fireEvent.click(
      screen.getByRole("button", { name: "Подтвердить удаление" }),
    );

    await waitFor(() => {
      expect(screen.queryByText("Российские ПДн")).not.toBeInTheDocument();
    });
    expect(deletedUrl).toBe("/api/v1/packs/ru-pii.adspack");
  });

  it("rejects oversized .adspack files on the client without uploading", async () => {
    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith("/api/v1/packs")) {
        return new Response(JSON.stringify({ items: [] }), { status: 200 });
      }
      return new Response("not found", { status: 404 });
    });

    const client = new ApiClient({
      isTauri: () => false,
      getWindowHash: () => "",
      fetchImpl,
    });

    render(
      <I18nProvider locale="ru">
        <PacksView client={client} />
      </I18nProvider>,
    );

    await screen.findByText("Пакеты детекторов не найдены.");

    const fileInput = screen.getByLabelText("Импортировать .adspack");
    const bigFile = new File(["x"], "huge.adspack", {
      type: "application/octet-stream",
    });
    Object.defineProperty(bigFile, "size", { value: 16_842_817 });
    fireEvent.change(fileInput, { target: { files: [bigFile] } });

    expect(
      await screen.findByText(/превышает допустимый размер/),
    ).toBeInTheDocument();
    expect(
      fetchImpl.mock.calls.some(([url]) => String(url).includes("/import")),
    ).toBe(false);
  });
});
