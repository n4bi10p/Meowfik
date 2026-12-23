# Meowfik Desktop glass

## Design decisions

Monochrome puts a white double orb above a centered composer. Its backdrop has a narrow light shaft, fine crossing curves and a sparse field of points. Ocean moves the brightest blue toward the lower edge. Dusk introduces diagonal violet and pink light. Ember uses warm light over layered ridgelines. These are original drawings based on the owner's references. The UI never downloads wallpaper or reads the user's desktop.

The [Liquid Glass Design guide](https://liquidglassdesign.com/what-is-liquid-glass) informed the separation between floating controls and reading surfaces. Use the lens on the composer. Keep code on a dark surface and use signs and words for changes and decisions even when all colors are neutral. Keep the user's draft, selection and run independent of theme changes.

The research pass read the full [landing page](https://liquidglassdesign.com/) and [gallery index](https://liquidglassdesign.com/gallery) with 225 unique entry links. It sampled detail pages including [Assistant workspace](https://liquidglassdesign.com/gallery/assistant-workspace), [Sphere](https://liquidglassdesign.com/gallery/sphere-ai-agent-visual-design-by-amazingui), [ChatGPT](https://liquidglassdesign.com/gallery/chatgpt-liquid-glass) and [dark button](https://liquidglassdesign.com/gallery/dark-button-glass). The local research cache under `.references/glass-design/` stays outside the build.

## Maintaining the material

The [Glisse skill](../../.agents/skills/glisse/SKILL.md) is installed at project scope from [the upstream skill](https://github.com/0kzh/glisse/tree/91ea5e93786588b57c952ba28add1a4192caecc0/skills/glisse). Use the [installation instructions](https://glisse.kelvinzhang.com/docs/installation) and [agent instructions](https://glisse.kelvinzhang.com/docs/skill) when updating.

- [glass.jsx](../../desktop/ui/glass.jsx) mounts a Glisse Glass surface behind the native form and a controlled SegmentedControl for the theme. The marked image supplies local pixels for the lens. Each background is drawn once per theme per session. Keep this cache bounded by the theme enum.
- The app stylesheet sets the palette and the reduced transparency fallback. The five swatches use a compact segment width. Recheck their bounds with any Glisse upgrade because the width variable is internal to Glisse 1.0.2.
- Rust validates stored values and uses Monochrome when preferences are absent or invalid. Keep the Rust enum, CSS variables and JS palette list in sync.
- Rebuild [glass.bundle.js](../../desktop/ui/glass.bundle.js) from source with the locked dependencies. Refresh [license notices](../../desktop/ui/THIRD-PARTY-NOTICES.txt) if runtime packages change. The launcher uses the embedded copy. Node and npm are development tools only.

## Verification

Run from the checkout root. The browser tests require Playwright Chromium or a local Chromium executable selected with `CHROME`. The GTK test requires a graphical Linux session.

```sh
npm --prefix desktop ci
npm --prefix desktop run build
npm --prefix desktop test
cargo test --workspace --locked
cargo test --locked -p meowfik-desktop desktop_handoff -- --ignored
cargo build --locked --release -p meowfik-desktop
```

Check **Ctrl+,**, arrow keys, Escape and touch. Verify all five swatches fit at 360 px and that a draft survives switching. Test the compositor with both light and dark wallpaper before changing the window opacity.
