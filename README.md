# v-player

A quiet, fast Windows 11 (x64) video player built in Rust with GPUI (`gpui-kit`) and dynamically loaded `libmpv` (LGPL).

## Status: Phase 0 Proof

- Workspace crates: `app`, `player` (`v-player-core`), `surface` (`v-player-surface`), `net` (`v-player-net`), `subtitles` (`v-player-subtitles`), `store` (`v-player-store`).
- Video rendering: prefers `libmpv`'s `MPV_RENDER_API_TYPE_D3D11` (`d3d11va` / `auto-safe` hardware decoding on integrated GPUs) with automatic fallback to `MPV_RENDER_API_TYPE_SW`.
  - Current presentation uses staging readback into `RenderImage` while GPUI's Windows `DirectXRenderer::draw_surfaces` stub is unpatched; `D3d11Surface` already exposes a shared `ID3D11Texture2D` handle ready for Path A zero-copy.
- Out of scope: DRM, YouTube/`yt-dlp`, Windows 10, macOS, Linux, mobile.

## Development Workflow

Local checks only run type-checking (builds, tests, and packaging run in GitHub Actions):

```powershell
cargo check --workspace --all-targets
```

To test a CI build locally, download the `v-player-windows-x64` artifact from GitHub Actions, extract it, and run `v-player.exe`.

## License

Dual-licensed under `MIT OR Apache-2.0`. See [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE), and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
