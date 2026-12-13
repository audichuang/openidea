import { afterEach, describe, expect, it, vi } from "vitest";
import { commands } from "@/platform/ipc";
import { pluginClipboardText } from "./forkClipboard";

describe("pluginClipboardText", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("gives the names of copied files as the text, as the system's text holds them", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.spyOn(commands, "clipboardTextWithFiles").mockResolvedValue({ status: "ok", data: "" });
    vi.spyOn(commands, "clipboardText").mockResolvedValue({ status: "ok", data: "" });
    vi.spyOn(commands, "clipboardFileList").mockResolvedValue({ status: "ok", data: ["/p/a b.txt", "/p/src"] });
    expect(await pluginClipboardText()).toBe("a b.txt\nsrc");
  });

  it("gives the text an app wrote beside file URLs, which a paste skips for the files", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.spyOn(commands, "clipboardTextWithFiles").mockResolvedValue({ status: "ok", data: "fixture note" });
    vi.spyOn(commands, "clipboardFileList").mockResolvedValue({ status: "ok", data: ["/p/file.txt"] });
    expect(await pluginClipboardText()).toBe("fixture note");
  });
});
