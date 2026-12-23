import { afterEach, expect, it, vi } from "vitest";
import { commands } from "@/platform/ipc";
import { kanziSize } from "../clipKanzi";
import { compressionSummary } from "../clipCompression";

vi.mock("../clipKanzi", () => ({ kanziSize: vi.fn() }));
afterEach(() => vi.restoreAllMocks());

it("measures the final text locally and distinguishes the encoded size", async () => {
  const measure = vi
    .spyOn(commands, "clipboardCompressionSizes")
    .mockResolvedValue({ status: "ok", data: [4194304, 1572864, 2097152] });
  vi.mocked(kanziSize).mockRejectedValueOnce(new DOMException("Worker blocked", "SecurityError"));
  expect(await compressionSummary("選取內容", false)).toBe("Brotli · 4.0 MB → 1.5 MB · 62.5% smaller · Base64: 2.0 MB");
  expect(measure).toHaveBeenCalledWith("選取內容", false);
});

it("never presents an expansion as negative savings", async () => {
  const measure = vi
    .spyOn(commands, "clipboardCompressionSizes")
    .mockResolvedValue({ status: "ok", data: [1024, 1028, 1028] });
  expect(await compressionSummary("noise", true)).toBe("1.0 KB · No size reduction");
  expect(measure).toHaveBeenCalledWith("noise", true);
});

it("leaves the slow encoder out above the caller's limit", async () => {
  vi.spyOn(commands, "clipboardCompressionSizes").mockResolvedValue({
    status: "ok",
    data: [4194304, 1572864, 2097152],
  });
  vi.mocked(kanziSize).mockClear();
  expect(await compressionSummary("large", false, { kanziMax: 1024 * 1024 })).toContain("Brotli");
  expect(kanziSize).not.toHaveBeenCalled();
});

it("chooses the smaller long-text stream and counts padding", async () => {
  vi.spyOn(commands, "clipboardCompressionSizes").mockResolvedValue({ status: "ok", data: [1863669, 104939, 139920] });
  vi.mocked(kanziSize).mockResolvedValueOnce(39288);
  expect(await compressionSummary("large", false)).toBe("Kanzi · 1.8 MB → 38.4 KB · 97.9% smaller · Base64: 51.2 KB");
});
