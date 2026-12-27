import { expect, it } from "vitest";
import create from "../../../../vendor/kanzi-preview/encoder.mjs";

// A too-small WASM stack produced plausible but wrong counts for this multilingual input.
it("counts both Kanzi streams on a multi-file clipboard", async () => {
  const text = Array.from(
    { length: 17000 },
    (_, i) =>
      `// file: src/dir-${i % 71}/item-${i}.ts\nexport const value${i} = { key: ${i}, label: "測試-${i % 37}", enabled: true };\n`,
  ).join("\n");
  const bytes = new TextEncoder().encode(text);
  const encoder = await create();
  const ptr = encoder._malloc(bytes.length);
  encoder.HEAPU8.set(bytes, ptr);
  expect(encoder._measure(ptr, bytes.length, 8)).toBe(41432);
  expect(encoder._measure(ptr, bytes.length, 9)).toBe(39288);
}, 60_000);
