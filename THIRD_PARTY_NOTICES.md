# Third-Party Notices

## v-player

Licensed under either of:

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT License (`LICENSE-MIT`)

at your option.

## libmpv / FFmpeg (dynamically loaded, replaceable)

`v-player` dynamically loads `libmpv-2.dll` at runtime via `libloading`. Users may replace `libmpv-2.dll` next to `v-player.exe` with any ABI-compatible build.

The bundled build is the LGPL `x86_64` archive from `zhongfly/mpv-winbuild`:

- Release tag: `2026-12-25-af4a2cd749`
- Archive: `mpv-dev-lgpl-x86_64-20261225-git-af4a2cd749.7z`
- SHA-256: `f50b754efb9a9dbb86e24c203e4a3bb3aee4fc60968061d75882cf8efdc9db79`
- mpv commit: `af4a2cd74959d5f734f3d772dae7362c661cf740`
- Upstream build: https://github.com/zhongfly/mpv-winbuild/releases/tag/2026-12-25-af4a2cd749

When distributing official releases, mirror both the exact `libmpv-2.dll` archive and matching source code on a pre-release mirror tag so upstream pruning never breaks reproducibility.

## GPUI Kit & Icons

`v-player` uses `gpui-kit` (Apache-2.0) and its bundled Lucide icons (ISC License).
