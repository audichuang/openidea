# Theme switching

## Sub-features

Light, dark, High Contrast (`dark-hc`), palette themes (`solarized-light`, `solarized-dark`) and plugin themes (One Dark is one). Built-in ids: `BUILTIN_THEMES` in `src/platform/themes.ts`. Imported `.icls` files are editor color schemes (Settings › Editor › Color Scheme), not themes. Tokens in `src/styles/tokens.css`; selectors `:root[data-theme=...]`, `:root[data-color-theme=...]`.

## How to get to it (user POV)

Settings → Appearance → Theme; also Quick Switch Scheme.

## Driving it with Tauri MCP

- Set: the Settings recipe in `../SKILL.md` with `appearance.theme`.
- Read: `webview_execute_js` with `document.documentElement.dataset`: `theme` is only the light/dark base, `contrast` is `high` for `dark-hc`, `colorTheme` names a palette theme, `pluginThemeKind` marks a plugin theme (`src/workbench/theme.ts`).

Proof: those attributes match the chosen theme in every open window (dark → solarized-dark leaves `data-theme` unchanged), and `getComputedStyle` of the element under test resolves to the token for that theme. Screenshot each theme the change affects.

## Gotchas

- Read the current value first and restore it at the end.
- Colors resolve as `oklab(...)`/`color(srgb ...)` when tokens use `color-mix`; convert before comparing with hex.
