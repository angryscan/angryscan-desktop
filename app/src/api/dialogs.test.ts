import { describe, expect, it, vi } from "vitest";
import { createDialogAdapter } from "./dialogs";

describe("createDialogAdapter", () => {
  it("delegates to Tauri commands and ads://file-drop in Tauri mode", async () => {
    const invokeTauri = vi
      .fn()
      .mockResolvedValueOnce(["/tmp/dir1"])
      .mockResolvedValueOnce(["/tmp/pack.adspack"])
      .mockResolvedValueOnce("/tmp/out.json")
      .mockResolvedValueOnce(undefined);

    const unlisten = vi.fn();
    const holder: { cb?: (payload: string[]) => void } = {};
    const listenEvent = vi.fn(async (eventName: string, cb: (payload: string[]) => void) => {
      expect(eventName).toBe("ads://file-drop");
      holder.cb = cb;
      return unlisten;
    });

    const adapter = createDialogAdapter({
      isTauri: () => true,
      invokeTauri,
      listenEvent,
    });

    expect(adapter.supportsNativeDialogs).toBe(true);
    await expect(adapter.pickDirectories()).resolves.toEqual(["/tmp/dir1"]);
    await expect(adapter.pickFiles(["adspack"])).resolves.toEqual(["/tmp/pack.adspack"]);
    await expect(adapter.saveFile("report.json")).resolves.toBe("/tmp/out.json");
    await expect(adapter.revealInFolder("/tmp/out.json")).resolves.toBeUndefined();

    expect(invokeTauri).toHaveBeenNthCalledWith(1, "pick_directories");
    expect(invokeTauri).toHaveBeenNthCalledWith(2, "pick_files", { extensions: ["adspack"] });
    expect(invokeTauri).toHaveBeenNthCalledWith(3, "save_file", { defaultName: "report.json" });
    expect(invokeTauri).toHaveBeenNthCalledWith(4, "reveal_in_folder", { path: "/tmp/out.json" });

    const onDrop = vi.fn();
    const stop = await adapter.onFileDrop(onDrop);
    holder.cb?.(["/tmp/dropped.txt"]);
    expect(onDrop).toHaveBeenCalledWith(["/tmp/dropped.txt"]);
    stop();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("sets supportsNativeDialogs = false in web (--app) mode", async () => {
    const adapter = createDialogAdapter({
      isTauri: () => false,
    });

    expect(adapter.supportsNativeDialogs).toBe(false);
    await expect(adapter.pickDirectories()).resolves.toEqual([]);
    await expect(adapter.pickFiles()).resolves.toEqual([]);
    await expect(adapter.saveFile()).resolves.toBeNull();
    const stop = await adapter.onFileDrop(() => {});
    expect(() => stop()).not.toThrow();
  });
});
