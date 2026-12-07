<!--
SPDX-License-Identifier: MPL-2.0
This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# Repository Guidelines

## Project Structure

Zeuxis is a Windows 11 x64 and ARM64 screenshot utility. The root Rust crate in `src/` implements capture, the tray UI, encoding, and output. Start in `src/capture.rs` for frame acquisition or `src/output.rs` for saving captures. The workspace also contains `distribution/` for shared update logic, `installer/` for per-user setup, and `packaging/` for the `zeuxis-pack` release tool.

`native/` holds the C codec bridges, application icon, and Windows manifest. When adding UI text, update both `locales/en.json` and `locales/sv.json`. The build checks that their message IDs match.

## Build and Run

Use a native Visual Studio developer shell with the C++ build tools, Windows SDK, and the matching Rust MSVC toolchain with `rust-docs`. Put the target architecture’s static libjxl and libwebp SDKs' `bin` directories on `PATH`, or point `ZEUXIS_JXL_DIR` and `ZEUXIS_WEBP_DIR` at the SDK roots.

- `cargo build --release --locked` builds `target\release\zeuxis.exe`.
- `.\target\release\zeuxis.exe` starts the tray app. Append `displays` to list detected displays.
- Set `ZEUXIS_SETTINGS_DIR` to a scratch directory to isolate local settings.

## Coding Style

Use Rust 2024 with four-space indentation. Use `snake_case` for modules and functions, `UpperCamelCase` for types, and `SCREAMING_SNAKE_CASE` for constants. Check formatting with `cargo fmt --all -- --check`. Run `cargo clippy --locked --all-targets -- -D warnings` for the app.

## Testing

Use Rust's `#[test]` harness. Keep unit tests beside the behavior they cover and integration tests in the relevant crate's `tests/` directory. Name tests after the expected behavior, as in `black_matte_keeps_precision_and_respects_association`.

- `cargo test --release --locked --workspace` runs the automated suite across all crates, as in release CI.
- `cargo test --release --locked -- --ignored --test-threads=1 --nocapture` runs the app's desktop tests. Close the Zeuxis tray app first and keep the desktop unlocked. The suite saves screenshots under `target\qualification`.

## Commits and Pull Requests

Write a short, plain-language subject that can stand alone as a release note. Start with an action verb and describe the change, as in `Generate release notes from commits and show them after updates`. The changelog generator uses the subject of each non-merge commit and omits the body.

In a pull request, summarize the behavior change and list the checks you ran. Link a related issue when available. For a visible UI change, include a screenshot that shows the result.
