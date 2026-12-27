import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "@testing-library/react";
import { commands } from "@/platform/ipc";
import { createMemoryPluginsBackend, setPluginsBackend, type PluginsBackend } from "./backend";
import { handleRuntimeEvent } from "./runtimeUi";

// fork: a plugin's clipboard read goes through `pluginClipboardText` (`forkClipboard.ts`).
describe("clipboard reads for a plugin command beside copied files", () => {
  let answerClipboard: ReturnType<typeof vi.fn<PluginsBackend["answerClipboard"]>>;

  beforeEach(() => {
    answerClipboard = vi.fn<PluginsBackend["answerClipboard"]>().mockResolvedValue(undefined);
    setPluginsBackend({ ...createMemoryPluginsBackend(), answerClipboard });
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.spyOn(commands, "clipboardImage").mockResolvedValue({ status: "ok", data: null });
  });

  afterEach(() => {
    setPluginsBackend(null);
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const request = (requestId: string) =>
    act(() => void handleRuntimeEvent({ type: "clipboardRequested", pluginId: "p", requestId }));

  it("gives the names of copied files as the text, as the system's text holds them", async () => {
    vi.spyOn(commands, "clipboardTextWithFiles").mockResolvedValue({ status: "ok", data: "" });
    vi.spyOn(commands, "clipboardText").mockResolvedValue({ status: "ok", data: "" });
    vi.spyOn(commands, "clipboardFileList").mockResolvedValue({ status: "ok", data: ["/p/a b.txt", "/p/src"] });
    request("6");
    await vi.waitFor(() =>
      expect(answerClipboard).toHaveBeenCalledWith("6", { kind: "content", text: "a b.txt\nsrc", png: null }),
    );
  });

  it("gives the text an app wrote beside file URLs, which a paste skips for the files", async () => {
    vi.spyOn(commands, "clipboardTextWithFiles").mockResolvedValue({ status: "ok", data: "fixture note" });
    vi.spyOn(commands, "clipboardFileList").mockResolvedValue({ status: "ok", data: ["/p/file.txt"] });
    request("7");
    await vi.waitFor(() =>
      expect(answerClipboard).toHaveBeenCalledWith("7", { kind: "content", text: "fixture note", png: null }),
    );
  });
});
