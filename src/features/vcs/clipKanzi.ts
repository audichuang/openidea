export function kanziSize(text: string): Promise<number | null> {
  return new Promise((resolve) => {
    const worker = new Worker(new URL("./clipKanzi.worker.ts", import.meta.url), { type: "module" });
    const finish = (bytes: number | null) => {
      worker.terminate();
      resolve(bytes);
    };
    worker.onmessage = (event: MessageEvent<number | null>) => finish(event.data);
    worker.onerror = () => finish(null);
    try {
      worker.postMessage(text);
    } catch {
      finish(null);
    }
  });
}
