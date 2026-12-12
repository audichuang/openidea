import { afterEach, expect, it, vi } from "vitest";
import { commands } from "@/platform/ipc";
import { compressionSummary } from "../clipCompression";

afterEach(() => vi.restoreAllMocks());

it("measures the final text locally and distinguishes the encoded size", async () => {
  const measure = vi
    .spyOn(commands, "clipboardCompressionSizes")
    .mockResolvedValue({ status: "ok", data: [4194304, 1572864, 2097152] });
  expect(await compressionSummary("選取內容", false)).toBe("4.0 MB → 1.5 MB · 62.5% smaller · Base64: 2.0 MB");
  expect(measure).toHaveBeenCalledWith("選取內容", false);
});

it("never presents an expansion as negative savings", async () => {
  const measure = vi
    .spyOn(commands, "clipboardCompressionSizes")
    .mockResolvedValue({ status: "ok", data: [1024, 1028, 1028] });
  expect(await compressionSummary("noise", true)).toBe("1.0 KB · No size reduction");
  expect(measure).toHaveBeenCalledWith("noise", true);
});
