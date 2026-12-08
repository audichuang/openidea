import { afterEach, describe, expect, it, vi } from "vitest";
import { usePlatform } from "@/platform/platformInfo";

vi.mock("@/platform/ipc", async (orig) => ({
  ...(await orig<typeof import("@/platform/ipc")>()),
  isTauri: () => true,
  onIdeEvent: () => () => {},
  commands: { windowIsFullscreen: () => Promise.resolve(true) },
}));

afterEach(() => document.body.replaceChildren());

describe("common window boot", () => {
  it("guards Escape in full screen, so every window kind stays in full screen", async () => {
    usePlatform.setState({ os: "macos" });
    const { installCommonWindowBoot } = await import("./windowBoot");
    await installCommonWindowBoot();
    await new Promise((r) => setTimeout(r, 0));
    const e = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    document.body.dispatchEvent(e);
    expect(e.defaultPrevented).toBe(true);
  });
});
