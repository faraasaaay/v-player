# Plan: a fast Windows video player in Rust and GPUI

Researched 26 December 2026. Nothing here has been built or tested yet. Versions move quickly, so re-check them in Phase 0.

## 1. Goal

A Windows desktop player that:

- plays stream URLs and local files, in all popular formats
- starts and seeks fast, and downloads ahead with several connections where that helps
- switches audio tracks and subtitles, and searches and downloads subtitles inside the app
- has a quiet, purpose-built interface
- is built, tested and packaged in GitHub Actions (only `cargo check` runs locally)

Out of scope: DRM-protected content, YouTube/`yt-dlp` integration, Windows 10, macOS, Linux, mobile.

FastStream is inspiration for **behavior only**. Its code is all rights reserved, so we do not copy or translate it.

## 2. Key decisions

| Area                      | Choice                                                        | Why                                                         |
| ------------------------- | ------------------------------------------------------------- | ----------------------------------------------------------- |
| UI                        | GPUI through `gpui-kit` 1.0 (includes `gpui-component`)       | Ready-made controls, and it pins a matching GPUI release    |
| Player engine             | libmpv 0.42 or newer                                          | Broad format support, ASS subtitles, and a D3D11 render API |
| mpv binding               | Our own small FFI layer, DLL loaded with `libloading`         | Full control of the D3D11 render calls, replaceable DLL     |
| libmpv build              | LGPL build (`mpv-dev-lgpl-x86_64` from zhongfly/mpv-winbuild) | Leaves more freedom for the app's license                   |
| Networking                | `tokio`, `reqwest`, `axum`                                    | Local proxy with parallel downloading                       |
| Storage                   | SQLite (`rusqlite`)                                           | History, resume positions, settings                         |
| Secrets                   | Windows Credential Manager (`keyring`)                        | No passwords in plain files                                 |
| App license               | MIT OR Apache-2.0                                             | Open source; keep LGPL libmpv DLL replaceable               |
| Target OS / hardware      | Windows 11 x64 (baseline `x86_64`, integrated GPU safe)       | `hwdec=auto-safe` with software fallback                    |

Pure Rust decoders (for example `alhazen-gpui`) are worth watching, but libmpv is the safer route to "plays everything". "Rust app" here means all our code is Rust; libmpv and FFmpeg are C.

License notes: the LGPL mpv build is LGPLv3. Ship the license texts, keep the DLL replaceable, and provide the matching source. Old upstream builds get pruned, so mirror the exact DLL and its source in our own release.

## 3. Architecture

```
 URL or file
     |
     v
 Source resolver
     |
     |-- local file, RTSP, RTMP ----------------+
     |                                          |
     '-- HTTP, HLS, DASH --> local proxy -------+
                             scheduler, cache   |
                                                v
                                             libmpv
                                                |  D3D11 texture
                                                v
                                     GPUI window (video + controls)
```

Workspace layout:

```
crates/
  app/        GPUI views, shortcuts, window handling
  player/     Player trait, mpv FFI, event loop
  surface/    D3D11 texture sharing (Windows only)
  net/        proxy, chunk scheduler, disk cache
  subtitles/  provider trait, OpenSubtitles, file hash
  store/      settings, history, playlists
```

Rules: the UI thread never waits on network, disk or mpv. mpv events and tokio run on their own threads and talk to the UI through channels.

## 4. The main risk: getting video into GPUI

Solve this before building anything else.

| Path                       | How                                                                  | Trade-off                                                         |
| -------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| A. Shared texture (target) | mpv renders with `MPV_RENDER_API_TYPE_D3D11`; GPUI draws the texture | Fast, controls overlay the video; likely needs a small GPUI patch |
| B. Child window            | mpv draws into its own `HWND`                                        | Simple and fast, but the window covers GPUI controls              |
| C. CPU readback            | Copy each frame into a GPUI image                                    | Works sooner, too costly for 4K                                   |

Plan: build A. Keep C as the fallback for machines where A fails. Use B only if a GPUI release supports layering native views under its content on Windows.

If A needs a patched GPUI, keep the patch minimal, apply it with `[patch.crates-io]`, pin exact versions and commit `Cargo.lock`.

References to study (check each license before reusing anything):

- mpv D3D11 render API: https://github.com/mpv-player/mpv/pull/17764
- GPUI video frame discussion: https://github.com/zed-industries/gpui/discussions/355
- GPUI plus libmpv zero-copy work: https://github.com/amitskr/RustTube/pull/8 and https://github.com/suyori-project/client-desktop/pull/13
- GPUI players: https://github.com/takagen99/OpenPlayer and https://github.com/PriyanshuAgarwal1407/Flick

## 5. Formats

| Type       | Target                                                             |
| ---------- | ------------------------------------------------------------------ |
| Containers | MP4, MKV, WebM, MOV, AVI, FLV, TS, M2TS, OGG                       |
| Video      | H.264, HEVC, VP9, AV1, MPEG-2, VC-1                                |
| Audio      | AAC, MP3, Opus, Vorbis, FLAC, ALAC, PCM, AC-3, E-AC-3, DTS, TrueHD |
| Subtitles  | SRT, ASS/SSA, WebVTT, PGS, VobSub                                  |
| Streaming  | HTTP(S), HLS, DASH, RTSP, RTMP, SRT                                |

Support for some items (DASH and SRT streaming in particular) depends on how the DLL was built. CI must prove each row with a sample before we claim it. GPU decoding depends on the user's graphics card; fall back to software decoding.

## 6. Fast streaming engine

Step one is mpv alone, well configured (`hwdec=auto-safe`, a large forward and back cache). That is the baseline the proxy has to beat.

**Direct files (MP4, MKV, WebM)**

1. Probe with a range request for size, range support and `ETag`.
2. Split into chunks stored in a sparse cache file, with a map of what has arrived.
3. Priority order: data the player is waiting for, then just ahead of the playhead, then the rest.
4. Start with 2 connections. Add more (up to 6) only while each one adds real speed.
5. On HTTP 429 or 503, reduce connections and back off.
6. On seek, reprioritize at once and cancel requests that no longer matter.
7. No range support or unknown size: fall back to one plain connection.

**HLS**: rewrite playlists to point at the proxy and prefetch several segments ahead. Handle byte-range segments, separate audio and subtitle renditions, and standard AES-128 keys. Live streams pass through with little or no prefetch.

**DASH**: pass through at first. Add segment prefetch after HLS is stable.

**Always**

- Carry the user's headers, cookies, referrer and proxy settings.
- Handle redirects and expiring signed links (ask for the URL to be resolved again).
- Listen on `127.0.0.1` only, on a random port, with a per-session token.
- Cap the cache (default 5 GB, adjustable) and delete least recently used data.
- Offer a "Direct connection" switch that bypasses the proxy.

Parallel connections help when a server limits each connection. They cannot exceed the user's bandwidth.

## 7. Player features

**Version 1**

- Open file, open folder, drag and drop, paste a URL with `Ctrl+V`
- Play, pause, seek, frame step, speed 0.25x to 4x
- Volume with boost, mute, output device choice
- Audio track selection and audio delay
- Subtitle selection, load from file, delay, size, position and style
- Online subtitle search and download
- Chapters, playlist, next and previous, shuffle, repeat
- Resume where you left off, recent items
- Fullscreen, always on top, mini player
- Aspect ratio, crop, zoom, rotate
- Remappable shortcuts, media keys, Windows media controls
- File associations, single instance, keep the screen awake while playing
- Stream info panel: codec, resolution, decoder, dropped frames, speed, connections

**Version 1.1 and later**

- Hover thumbnails on the seek bar
- A to B loop, screenshots, second subtitle track
- Equalizer, compressor, loudness normalization
- Brightness, contrast, saturation, hue, color-blindness filters
- Save a stream you have the right to keep
- HDR output (until then, tone-map to SDR)

## 8. Subtitles

- Provider: OpenSubtitles.com REST API, behind a trait so others can be added.
- Match order: file hash, then title, season and episode, then manual search.
- The hash needs the file size plus the first and last 64 KiB, so it also works for URLs that allow range requests.
- Every request sends an API key and an app `User-Agent`.
- Download limits are small without sign-in (about 5 a day per IP) and higher for signed-in users. Show the remaining count and never download automatically by default.
- The app key comes from a GitHub secret at build time. Anyone can extract it from the program, so never treat it as private.
- Also auto-load subtitle files next to a local video.
- Show the attribution OpenSubtitles asks for.

## 9. Interface design

**Idea:** the video is the interface. Everything else is quiet, and the one distinctive element is a seek bar that shows exactly what has been downloaded.

**Colors** (neutral, so nothing tints the picture)

| Role            | Value     |
| --------------- | --------- |
| Video surround  | `#000000` |
| Panel           | `#1C1C1C` |
| Raised or hover | `#2A2A2A` |
| Text            | `#EEEEEE` |
| Secondary text  | `#A3A3A3` |
| Downloaded data | `#4F93C4` |
| Warning         | `#D9A23D` |

The played part of the bar is white. Blue means only "already downloaded".

**Type:** Segoe UI Variable, the Windows system face, with tabular figures for timecodes. Sizes 12, 14, 16 and 22.

**Player window**

```
+--------------------------------------------------------------+
| File name                                        _   []   X  |
|                                                              |
|                                                              |
|                          video                               |
|                                                              |
|                                                              |
| 12:04  ======o---####-----####------------------    48:31    |
| |< Play >|  Volume          Speed  Audio  Subtitles  List  [] |
+--------------------------------------------------------------+
   = played    - not downloaded    # downloaded
```

**Side panel** (opens from the right, one at a time): Audio, Subtitles (with search), Playlist, Stream info. The video shrinks to make room, so nothing hides the picture.

**Start screen:** one URL field, an "Open file" button, and recent items as plain rows with their progress.

**Behavior**

- Controls hide after 2 seconds of no movement and return instantly.
- Single click pauses, double click toggles fullscreen, scroll changes volume.
- Motion only answers an action, and respects the Windows reduce-motion setting.
- Every control has a tooltip with its shortcut and works by keyboard.
- Errors say what failed and what to try: "The server refused the link (403). It may have expired. Paste it again."
- No gradients, glow, glass effects or decorative cards.

## 10. Speed targets

These are goals to measure on a real PC, not promises.

| Measure                                 | Target                   |
| --------------------------------------- | ------------------------ |
| Launch to usable window                 | under 0.5 s              |
| Local file to first frame               | under 0.3 s              |
| URL to first frame on a good connection | under 1.5 s              |
| Seek within downloaded data             | under 0.15 s             |
| 4K60 playback with GPU decoding         | no sustained frame drops |

## 11. Builds, caching and releases

**Local machine:** only check-only commands: `cargo fmt --all --check`, `cargo check --workspace --all-targets`, and `cargo clippy --workspace --all-targets --locked -- -D warnings`. No local `build`, `run`, `test` or release packaging.

- `cargo check` still compiles build scripts and procedural macros, so Windows needs the MSVC Build Tools and Windows SDK, and a `target` folder will appear.
- It does not link the app, so link errors and test failures show up only in Actions.
- Commit the `Cargo.lock` it produces, because CI uses `--locked`.
- The code must check without secrets or the mpv DLL (`option_env!` for the API key, DLL loaded at run time).

**Workflows**

| File          | Trigger                         | Does                                                      |
| ------------- | ------------------------------- | --------------------------------------------------------- |
| `ci.yml`      | Pull requests, pushes to `main` | Format, lint, test, release build, portable zip artifact  |
| `release.yml` | Tags like `v1.2.3`              | Checks the tag, tests, builds, publishes a GitHub Release |

### Caching

| What                               | How                                                          | Saved by                |
| ---------------------------------- | ------------------------------------------------------------ | ----------------------- |
| Rust dependencies (including GPUI) | `Swatinem/rust-cache`, same `shared-key` in both workflows   | `ci.yml` on `main` only |
| mpv files                          | `actions/cache`, keyed on the fetch script (URL and SHA-256) | Either workflow         |

- A tag run cannot read another tag's cache, but it can read the cache from `main`. So `main` writes and releases only read.
- Our own crates are recompiled each time; `rust-cache` keeps dependencies.
- A patched GPUI should be a git fork pinned by `rev`, not a copy inside the workspace, so it gets cached.
- The first build is slow. So is a build after a Rust or dependency update.
- GitHub removes caches unused for 7 days and limits a repository to 10 GB by default.
- Full LTO slows every release build. Start with thin LTO.
- The build must work without the API key secret, because pull requests from forks do not get it.

### `ci.yml`

```yaml
name: ci
on:
  push:
    branches: [main]
  pull_request:
permissions:
  contents: read
jobs:
  windows:
    runs-on: windows-2025
    steps:
      - uses: actions/checkout@v4 # pin all actions to commit SHAs
      - run: rustup toolchain install # reads rust-toolchain.toml
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: windows-release
          save-if: ${{ github.ref == 'refs/heads/main' }}
      - uses: actions/cache@v4
        with:
          path: vendor/mpv
          key: mpv-${{ hashFiles('scripts/fetch-libmpv.ps1') }}
      - run: ./scripts/fetch-libmpv.ps1 # downloads if missing, always verifies
      - run: cargo fmt --all --check
      - run: cargo clippy --workspace --all-targets --locked -- -D warnings
      - run: cargo test --workspace --locked
      - run: cargo build --release --locked
        env:
          OPENSUBTITLES_API_KEY: ${{ secrets.OPENSUBTITLES_API_KEY }}
      - run: ./scripts/package.ps1 # exe, DLLs, licenses into dist/
      - uses: actions/upload-artifact@v4
        with:
          name: player-windows-x64
          path: dist/
```

### `release.yml`

```yaml
name: release
on:
  push:
    tags: ["v*.*.*"]
permissions:
  contents: write
jobs:
  release:
    runs-on: windows-2025
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - run: rustup toolchain install
      - name: Check the tag
        shell: pwsh
        run: |
          git merge-base --is-ancestor $env:GITHUB_SHA origin/main
          if ($LASTEXITCODE -ne 0) { throw "Tagged commit is not on main" }
          $meta = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
          $version = ($meta.packages | Where-Object name -eq 'app').version
          if ("v$version" -ne $env:GITHUB_REF_NAME) {
            throw "Tag $env:GITHUB_REF_NAME does not match version $version"
          }
      - uses: Swatinem/rust-cache@v2
        with:
          shared-key: windows-release
          save-if: false
      - uses: actions/cache@v4
        with:
          path: vendor/mpv
          key: mpv-${{ hashFiles('scripts/fetch-libmpv.ps1') }}
      - run: ./scripts/fetch-libmpv.ps1
      - run: cargo test --workspace --locked
      - run: cargo build --release --locked
        env:
          OPENSUBTITLES_API_KEY: ${{ secrets.OPENSUBTITLES_API_KEY }}
      - run: ./scripts/package.ps1 -Installer # zip, setup.exe, SHA256SUMS.txt in release/
      - name: Publish
        shell: pwsh
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          $files = (Get-ChildItem release -File).FullName
          $extra = @()
          if ($env:GITHUB_REF_NAME.Contains('-')) { $extra += '--prerelease' }
          gh release create $env:GITHUB_REF_NAME $files --verify-tag --generate-notes @extra
```

These are sketches: the scripts do not exist yet, and nothing has been run. `package.ps1` must install Inno Setup if the runner lacks it.

### Making a release

1. Set the version in `Cargo.toml`, run `cargo check` so `Cargo.lock` updates, and merge to `main`.
2. Wait for `ci.yml` to pass. This also refreshes the cache.
3. Tag and push: `git tag v0.1.0` then `git push origin v0.1.0`.

Tags with a suffix, such as `v0.2.0-beta.1`, become pre-releases. Each release holds the installer, portable zip, checksums and licenses, plus the mpv source or a link to our mirrored copy. Mark the mirror release as a pre-release so it never shows as the latest version.

Also add `cargo deny` for licenses and security advisories.

### Testing

**Tests that can run in CI**

- Scheduler against a fake server: per-connection limits, no range support, 429, dropped connections, changing file.
- Playback of short generated samples for every row in section 5, without a display.
- Subtitle hash and API parsing with recorded responses.

**What CI cannot prove:** hosted runners have no real graphics card. GPU decoding, smoothness, HDR, audio devices and the look of the interface must be checked by downloading the build and running it on a real Windows PC.

Unsigned builds will trigger a Windows SmartScreen warning. Code signing can be added later.

## 12. Phases

Each phase ends with a downloadable build. Do not move on until its check passes.

| Phase               | Work                                                     | Check                                                    |
| ------------------- | -------------------------------------------------------- | -------------------------------------------------------- |
| 0. Proof            | CI, pinned DLL, GPUI window showing mpv video (path A)   | 4K file plays smoothly on a real PC with controls on top |
| 1. Local player     | Controls, tracks, subtitles from file, resume, shortcuts | Format samples pass                                      |
| 2. Streaming        | URL input, headers, HTTP, HLS, DASH, RTSP with mpv alone | Baseline speeds recorded                                 |
| 3. Accelerator      | Proxy, chunk scheduler, cache, seek bar map              | Faster on a throttled server, no worse on a normal one   |
| 4. HLS prefetch     | Playlist rewriting and segment prefetch                  | Fewer stalls than baseline                               |
| 5. Subtitles online | Hash, search, download, sign-in                          | Download and apply in under 3 clicks                     |
| 6. Polish           | Panels, settings, installer, accessibility               | A new user can play a URL without help                   |
| 7. Extras           | Version 1.1 list                                         | Each feature has its own test                            |

## 13. Risks

| Risk                                    | Response                                                 |
| --------------------------------------- | -------------------------------------------------------- |
| GPUI changes often                      | Pin exact versions; upgrade on purpose                   |
| Video surface patch is hard             | Ship path C first, keep the Player trait stable          |
| Proxy is not faster                     | Keep direct mode as the default for that server          |
| Links expire or block extra connections | Detect, fall back to one connection, explain to the user |
| Format missing from the DLL             | Catch in CI; choose another build                        |

## 14. Decisions (resolved 26 December 2026)

1. License: Open source (`MIT OR Apache-2.0`), keeping the LGPLv3 `libmpv-2.dll` replaceable.
2. Hardware target: Integrated GPU (no discrete GPU currently); use baseline `x86_64` LGPL build with `hwdec=auto-safe` and software fallback.
3. OS target: Windows 11 x64 only.
4. YouTube / `yt-dlp`: Excluded from scope.
