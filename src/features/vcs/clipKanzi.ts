export function kanziSize(text: string, signal?: AbortSignal): Promise<number | null> {
  return new Promise((resolve) => {
    if (signal?.aborted) return resolve(null);
    const worker = new Worker(new URL("./clipKanzi.worker.ts", import.meta.url), { type: "module" });
    const finish = (bytes: number | null) => {
      worker.terminate();
      resolve(bytes);
    };
    worker.onmessage = (event: MessageEvent<number | null>) => finish(event.data);
    worker.onerror = () => finish(null);
    signal?.addEventListener("abort", () => finish(null), { once: true });
    try {
      worker.postMessage(text);
    } catch {
      finish(null);
    }
  });
}
