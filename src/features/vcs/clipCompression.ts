import { tx } from "@/platform/i18n";
import { call, commands } from "@/platform/ipc";
import { kanziSize } from "./clipKanzi";
import { formatBytes } from "./clipNonText";

export async function compressionSummary(text: string, dense: boolean): Promise<string> {
  const [raw, packed, sent] = await call(commands.clipboardCompressionSizes(text, dense));
  if (raw > 1536 * 1024) {
    // The desktop webview can refuse to start a worker. Keep the measured Brotli result.
    const candidate = await kanziSize(text).catch(() => null);
    if (candidate && candidate < packed && Math.ceil(candidate / 3) * 4 < raw) {
      return describe(raw, candidate, Math.ceil(candidate / 3) * 4, "Kanzi");
    }
  }
  return describe(raw, packed, sent, "Brotli");
}

function describe(raw: number, packed: number, sent: number, method: string) {
  const before = formatBytes(raw);
  if (packed >= raw) return tx`${before} · No size reduction`;
  const after = formatBytes(packed);
  const savings = Math.min(99.9, Math.round(1000 * (1 - packed / raw)) / 10);
  const summary = method + " · " + tx`${before} → ${after} · ${savings}% smaller`;
  if (sent === packed) return summary;
  const encoded = formatBytes(sent);
  return summary + " · " + tx`Base64: ${encoded}`;
}
