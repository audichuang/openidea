The worker only counts encoded bytes. Rebuild the single-file module with
`bash vendor/kanzi-preview/build.sh` (Emscripten 7.0.5). It links the pinned
[kanzi-cpp](https://github.com/flanglet/kanzi-cpp) sources, copyright
Frederic Langlet, under the included Apache-2.0 license.

Keep the explicit stack and initial memory sizes. With the toolchain defaults
the multilingual regression case produced different lengths without an error.
Verify both counts with `pnpm vitest run src/features/vcs/__tests__/clipKanzi.test.ts`
after changing the build or the encoder.
