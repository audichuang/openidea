import { readClipboardPlainText, readClipboardText } from "@/platform/clipboard";
import { call, commands, isTauri } from "@/platform/ipc";
import { basename } from "@/platform/project";
import { isWebMode } from "@/platform/webBridge";

/**
 * fork: the clipboard's text for a plugin, including text an app wrote beside file URLs, which the
 * paste read hides on macOS. Copied files give their names, as the system's text does.
 */
export async function pluginClipboardText(): Promise<string> {
  const desktop = isTauri() && !isWebMode();
  const native = desktop ? await call(commands.clipboardTextWithFiles()).catch(() => undefined) : undefined;
  const text = native ?? (await readClipboardPlainText());
  if (text || !isTauri()) return text;
  return readClipboardText(undefined, (paths) => paths.map(basename).join("\n"));
}
