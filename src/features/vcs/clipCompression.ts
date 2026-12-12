import { tx } from "@/platform/i18n";
import { call, commands } from "@/platform/ipc";
import { formatBytes } from "./clipNonText";

export async function compressionSummary(text: string, dense: boolean): Promise<string> {
  const [raw, packed, sent] = await call(commands.clipboardCompressionSizes(text, dense));
  const before = formatBytes(raw);
  if (packed >= raw) return tx`${before} · No size reduction`;
  const after = formatBytes(packed);
  const savings = Math.min(99.9, Math.round(1000 * (1 - packed / raw)) / 10);
  const summary = tx`${before} → ${after} · ${savings}% smaller`;
  if (sent === packed) return summary;
  const encoded = formatBytes(sent);
  return summary + " · " + tx`Base64: ${encoded}`;
}
