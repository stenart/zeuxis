<!--
SPDX-License-Identifier: MPL-2.0
This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# Zeuxis

Zeuxis is a Windows 11 x64 and ARM64 screenshot utility written in Rust. Open `zeuxis.exe` to start the notification-area app. Press **Ctrl+Shift+F5** to freeze the desktop and choose what to capture. Right-click its tray icon for quick actions and settings. The default destination is **Pictures\Zeuxis**.

| Action | Default shortcut | One-shot command |
|---|---|---|
| Open the chooser | Ctrl+Shift+F5 | `zeuxis capture choose` |
| Capture the screen under the pointer | Ctrl+Shift+F6 | `zeuxis capture screen` |
| Capture all screens | Ctrl+Shift+F7 | `zeuxis capture all` |
| Capture the foreground window | Ctrl+Shift+F8 | `zeuxis capture window` |
| Drag a rectangle | Ctrl+Shift+F9 | `zeuxis capture area` |

In the chooser, click a mode button or press **1–4**. Click a screen or window to capture it, or drag and release to capture an area. **Esc** cancels. Screen and region captures use the frozen desktop.

Under **Capture & overlay**, choose what to include in window captures. **Window and title bar** captures the window directly with the transparency Windows provides. **Client area only** crops that capture to the Windows client rectangle. A title bar drawn by the application itself can be part of the client area. **As shown on screen (with border)** captures visible desktop pixels inside the window frame, including its visible border and anything covering it. These choices apply to the chooser and the foreground-window shortcut.

**Image transparency** applies to saved files and clipboard images. **Auto** keeps an alpha channel when the image contains any non-opaque pixels. **On** requires an alpha channel even for a fully opaque capture. The encoder chain skips formats that cannot retain it. **Off** composites the capture onto black and writes an opaque image.

One-shot commands work with the tray closed. Open **Settings** from the tray or run `zeuxis settings`. The region magnifier samples the frozen desktop. Adjust its zoom, pixel grid, and coordinate display under **Capture & overlay**.

Under **General**, choose the theme, interface language, text smoothing, and whether to show a preview after saving. The tray menu follows the applied theme and uses Windows' native menu colors when a contrast theme is active. The default **Grayscale (OLED friendly)** smooths glyph edges using equal coverage in all three color channels. It works across panel layouts, including rotated displays. Choose **Windows default** to use the system font-rendering preference.

After an interactive save, a thumbnail appears near the lower-right corner of the capture monitor, with buttons to open the saved file or its folder. Hover to keep it visible or use the close button to dismiss it. A capture with multiple local outputs previews the first file and shows how many were saved. `--no-dialog` suppresses the preview.

**Shortcuts** records a chord when you press a binding button. Press Esc to cancel recording or Clear to disable a shortcut. **Apply** and **OK** become available when you edit a setting. **Apply** saves changes across all pages and keeps the window open. **OK** saves and closes it. **Cancel** discards edits since the last Apply. Settings live in `%APPDATA%\Zeuxis\settings.json`. First launch migrates an existing local configuration. The filename counter stays on this computer. Use `ZEUXIS_SETTINGS_DIR` for an isolated configuration.

```powershell
.\zeuxis.exe capture screen --output D:\Screenshots --verify
.\zeuxis.exe displays
```

Add `--profile "Studio"` to use a named workflow you created in Settings. Without that option the command uses the profile assigned to its capture action. `--output` overrides the profile's destination for this invocation. `--verify` checks exact output against the source frame, converted lossless output against the converted samples, and lossy output for a successful decode. Published files are checked against the verified encoded bytes. `--no-dialog` reports unapproved conversions and other failures to the caller. A successfully saved original remains available if another output fails.

## Outputs and workflows

A fresh configuration saves **Exact original + clipboard image**. Existing configurations retain their original shortcut, folder, clipboard, multi-screen, and OpenEXR settings. Select **Exact original** for a file alone. Select **Custom** to name outputs, edit encoder order, and choose sample depth, color handling, alpha handling, and encoder settings. JPEG XL effort ranges from 1 to 11 for lossless encoding and from 1 to 10 for lossy encoding. The default is 3. Lossless effort 11 can take considerably longer. Conventional JPEG uses the Windows Imaging Component. A transparent or FP16 source needs an appropriate alpha or depth conversion for JPEG.

The clipboard image is generated in memory. It places PNG and a 32-bit DIBV5 on the clipboard for conventional paste. Separate display captures produce one SDR desktop preview plus references to the saved originals. Encoded clipboard outputs, file lists, and path text are also available. Zeuxis identifies conversion risks for each output. You can approve the current conversion, remember its listed changes for that output, or skip it.

**File naming** accepts relative subfolders and tokens. For example, `{date:%Y-%m}/{app}-{time:%H-%M-%S}-{counter}` groups captures by month. Other tokens include `{window}`, `{mode}`, `{display}`, `{width}`, and `{height}`. Zeuxis supplies the successful encoder's extension and adds a suffix for existing filenames. Capture counters are shared by one-shot and tray captures in the same configuration.

Use `{zone}` for the local IANA time zone. The filename uses a division slash (∕), so `Europe∕Stockholm` stays in one path component. The `{rfc3339}` and `{iso8601}` tokens both include the local date, time, milliseconds, and UTC offset at capture. For example, `{rfc3339}_{zone}` can produce `2026-12-07T14-05-09.123+01-00_Europe∕Stockholm.png`. Choose **Time separator** on the same page to use a filename-safe colon (꞉), giving `14꞉05꞉09.123+01꞉00`. You can use `{time:%T}` for just the clock time with your chosen separator.

The built-in **Default** workflow is read-only. Choose **Add profile** on the **Workflows** page to make an editable copy, then customize its formats, clipboard behavior, and tasks. Earlier installations with a customized Default keep that workflow and its shortcut assignments under an available **Custom** name. Assign each quick action a profile under **Shortcuts**. **Destinations** provides the default Pictures folder and named local folders through Apache OpenDAL. File delivery stages each image in its destination directory and publishes it without overwriting an existing file.

## Fidelity

Windows Graphics Capture supplies the source pixels. Zeuxis uses BGRA8 for a confirmed 8-bit SDR display with a resolved color profile. Advanced Color, uncertain display precision, and individual windows use binary16 linear scRGB. The encoder receives the original frame independently of the Direct2D preview. [Windows capture guidance](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)

| Format preference | Eligibility |
|---|---|
| Lossless WebP | 8-bit opaque or straight-alpha samples within the encoder's dimensions. Exact mode retains RGB under zero alpha and the muxer embeds the supplied ICC profile. |
| Lossless JPEG XL | Preserves the frame's channel precision, original color encoding, and alpha association. Native HDR samples go directly to libjxl as FP16, including negative and above-white values. |
| PNG | Exact integer samples with representable color and alpha semantics. Windows' floating-point scRGB capture path requires a floating-point file. |
| Lossless OpenEXR | Final fallback for eligible linear half-float frames. When automatic fallback is off, a dialog lets you enable it and save the retained frame or cancel. |

The default multi-screen policy combines compatible frames in physical desktop coordinates, with transparent pixels in gaps. Incompatible encodings produce separate files. Settings also offer **Always one image**, **Always per display**, and **Disable multi-screen captures**. An incompatible single-image request offers a policy change. The disabled policy confines region dragging to its starting display. Each monitor supplies its own frame timestamp.

## Build and test

Use a native Visual Studio developer shell with the C++ build tools, Windows SDK, and the matching Rust MSVC toolchain (`x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`). The native bridge links static libjxl 0.13.0 and libwebp 1.6.0 for the selected architecture. The Windows workflow uses checksum-pinned archives and builds WebP from source on ARM64.

The build finds the SDKs from their `bin` directories on `PATH`. Alternatively, set `ZEUXIS_JXL_DIR` and `ZEUXIS_WEBP_DIR` to the respective directories containing `include` and `lib`. The release executable statically links the codecs. [libjxl releases](https://github.com/libjxl/libjxl/releases) · [libwebp downloads](https://developers.google.com/speed/webp/download)

```powershell
cargo build --release --locked
cargo test --release --locked
cargo clippy --locked --all-targets -- -D warnings
```

The executable is `target\release\zeuxis.exe`. MF2 compiles the English and Swedish catalogs during the build. The Windows SDK resource compiler embeds the application icon. The optional desktop suite requires an unlocked interactive desktop with the Zeuxis tray closed. It briefly opens windows and overlays, uses isolated settings for preference changes, and saves local screenshots under `target\qualification`.

```powershell
cargo test --release --locked -- --ignored --test-threads=1 --nocapture
```

The clipboard ownership test uses a private window station. On a system that denies station creation, set `ZEUXIS_TEST_REPLACE_CLIPBOARD=1` only when you want the test to replace the interactive clipboard contents with a two-pixel image.

## Installation and updates

Run `Zeuxis-Setup-x64.exe` or `Zeuxis-Setup-arm64.exe` for a per-user installation. The installer works offline and offers independent Start menu and Desktop shortcuts. The installed executable is `%LOCALAPPDATA%\Programs\Zeuxis\zeuxis.exe` on a default Windows profile. Uninstall from **Settings → Apps → Installed apps → Zeuxis**. The uninstaller offers to keep settings and capture numbering. Screenshots and output folders are preserved.

Installed release builds check GitHub for stable releases once a day while the tray or Settings is open. Under **General**, enable or disable automatic updates or choose 6 hours, 12 hours, daily, or weekly. A focused Settings window offers **Update** and **Cancel**. Otherwise a Windows notification opens the confirmation, and the tray menu offers the available version. Confirming downloads the signed update and restarts Zeuxis after capture and editing finish. Standalone copies and builds without an update source make no automatic requests.

**About & licenses** shows the installed build, matching source link for release builds, and the bundled MPL-2.0 and third-party notices. These texts are available offline.

After an upgrade, the next tray or Settings launch opens **Settings → Changelog** once with the installed version selected. Reopen the page to select an earlier version or choose **All releases** for the full history. The notes are included in the executable and work offline.

### Generating the changelog

Write each commit subject as a short description of the change. Run the generator from the root of a full Git checkout. Add `--current` to export just the workspace version.

```powershell
cargo run --locked -p zeuxis-pack -- changelog
cargo run --locked -p zeuxis-pack -- changelog --current
```

Stable `vMAJOR.MINOR.PATCH` tags on the release branch mark each release boundary. Each section lists the non-merge commit subjects introduced since the previous tag, including commits from merged branches. Before the first tag, the workspace version covers the full history. After a tag, new commits appear under **Unreleased** until the workspace version advances. Tagged builds publish the current section as the GitHub release description and attach the complete `CHANGELOG.md`.

## Packaging a Windows release

Use the native developer shell and static codec SDKs described above, with `rust-docs` installed for the Rust standard library notices. Set `SEVENZIP` to the 7-Zip executable if `7z` is unavailable on `PATH`.

```powershell
cargo fetch --locked
cargo run --release --locked -p zeuxis-pack
```

The packager compares architecture-specific 7-Zip filters with LZMA2 (BCJ2 and BCJ on x64, ARM64 on ARM64), Brotli 11, and Zstandard 22 against the finished executable. It checks every decompression, builds the setup program with the winning decoder, and runs the packaged verifier. The output is `target\dist\Zeuxis-Setup-x64.exe` or `target\dist\Zeuxis-Setup-arm64.exe`.

The first official release needs a public GitHub repository and an Ed25519 signing key. Run `cargo run --release --locked -p zeuxis-pack -- keygen <new-private-file>` once in private storage. Save the printed public key as the GitHub Actions variable `ZEUXIS_UPDATE_PUBLIC_KEY`. Store the contents of the private file in the `release` environment secret `ZEUXIS_SIGNING_KEY` and limit that environment to `v*` tags. Keep the private key outside the checkout and reuse it for subsequent releases.

Set the workspace version and push its matching `vMAJOR.MINOR.PATCH` tag. The Windows release workflow embeds `GITHUB_REPOSITORY`, tests and packages both native targets, signs each installer’s manifest, and fetches the staged release assets for signature and SHA-256 verification before publishing. Installed copies use the matching `zeuxis-update-<arch>.json` and `.sig`. Branch and pull-request jobs run without the signing secret. For local release packaging, set `ZEUXIS_RELEASE_REPO` to `owner/repo` and `ZEUXIS_UPDATE_PUBLIC_KEY` before building. `zeuxis-pack sign target/dist` uses `ZEUXIS_SIGNING_KEY` to sign the finished artifact. Local fixture tests exercise signature and digest verification before publication.

Run `cargo test --release --locked --workspace` for the lifecycle and loopback update fixtures. The packaged-dialog test requires a clean interactive Windows account. Set `ZEUXIS_TEST_SETUP` to the absolute path of the finished installer and run `cargo test --release --locked -p zeuxis-installer --test native_setup -- --ignored --test-threads=1`.

## Windows qualification

On December 7, 2026, the initial capture build round-tripped a 3440 × 1440 display in both 10-bit HDR PQ and 10-bit SDR signal modes. HDR was restored and confirmed after the SDR test. Both used FP16 capture and JPEG XL. A known 8-bit SDR window fixture round-tripped through WebP. The desktop suite also exercised window transparency, a dismissed popup retained in a frozen frame, region dragging, save retry, OpenEXR consent and cancellation, settings persistence, and one-shot capture.

The workflow build also saved a 3440 × 1440 capture as verified exact JPEG XL and a verified decodable WIC JPEG through a named OpenDAL folder. The native desktop tests cover Apply and Cancel, switching to Swedish and dark mode, binding recording and conflict rollback, the Explorer restart notification, clipboard PNG and DIBV5 ownership after process exit, and retained-frame retry. The NVIDIA App recognized both the chooser and the area selector as a game. Its panel stayed closed while each was observed. A brief notification could still appear.

Codec regression tests cover every finite binary16 bit pattern in RGB with both alpha associations. Mixed SDR/HDR crops, incompatible ICC profiles, negative origins, desktop gaps, and all four multi-screen policies have synthetic coverage. Qualification on simultaneous physical SDR and HDR monitors, including differing DPI and rotation, remains open.

| Release measurement on one 3440 × 1440 display | Initial build | Workflow build | Target |
|---|---:|---:|---:|
| Launch to registered hotkeys | 15.2 ms | 16.7 ms median, 18.2 ms p95 (20 launches) | <250 ms |
| Idle private working set at startup / after capture | 1.86 / 2.08 MiB | 2.04 / 2.48 MiB | <30 MiB |
| First resident hotkey to selectable overlay | 294.6 ms | 239.7 ms | |
| Resident hotkey to selectable overlay, p95 over 20 consecutive actions | 264.0 ms | 44.9 ms | <150 ms |
| Resident hotkey to selectable overlay, p95 with 2.9 seconds between actions | | 261.3 ms | <150 ms |

Individual suite launches ranged from 17.2 to 280.6 ms. The 20-launch series reused the installed binary and OS file cache. Both overlay series used real WGC frames, the native toolbar, and the magnifier. The longer gap allowed the GPU worker to exit between actions.

The native overlay shares the capture process's D3D11 device. After each capture the session closes. The helper keeps the device available for a 2.5-second burst of quick actions, then exits. Timing traces placed most of the remaining latency in GPU initialization on cold start and waiting for the first Windows capture frame on repeat actions. Direct2D upload and presentation took roughly 12–23 ms in the traced trials, so the implementation retains Direct2D and native settings controls. Set `ZEUXIS_TRACE=1` to inspect timing stages locally.

The chooser now uses DirectComposition drawing surfaces. It paints its toolbar before revealing it and updates the parts of the frozen scene affected by a selection or magnifier change. With Screen or All screens selected, moving the pointer within the same selection requires no scene redraw.

On the same display, three measured switches from Area to Screen or All screens took 0.7–3.8 ms to acknowledge, compared with 5.5–8.6 ms before the change. Physical panel refresh rate was not measured. Across 20 consecutive hotkeys, the first selectable overlay took 254.2 ms and p95 was 63.5 ms. Startup to registered hotkeys took 19.5 ms, with a private working set of 2.09 MiB at startup and 2.66 MiB after capture.
