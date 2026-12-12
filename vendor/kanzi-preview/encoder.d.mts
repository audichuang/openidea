export default function create(): Promise<{
  HEAPU8: Uint8Array;
  _malloc(bytes: number): number;
  _measure(ptr: number, bytes: number, level: 8 | 9): number;
}>;
