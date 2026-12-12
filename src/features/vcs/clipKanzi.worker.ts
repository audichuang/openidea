import create from "../../../vendor/kanzi-preview/encoder.mjs";

// One input per worker. Terminating it releases the encoder's large prediction tables.
self.onmessage = async ({ data }: MessageEvent<string>) => {
  try {
    const bytes = new TextEncoder().encode(data);
    const encoder = await create();
    const ptr = encoder._malloc(bytes.length);
    if (!ptr) throw new Error("Kanzi allocation failed");
    encoder.HEAPU8.set(bytes, ptr);
    const normal = encoder._measure(ptr, bytes.length, 8);
    const dense = encoder._measure(ptr, bytes.length, 9);
    self.postMessage(Math.min(normal, dense));
  } catch {
    self.postMessage(null);
  }
};
