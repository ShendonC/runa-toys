# AGENTS.md — runa-toys

## Project Scope
- Standalone native Windows 11 x64 Rust tray utility (`target\release\runa-toys.exe`).
- Replaces PowerToys AlwaysOnTop, ColorPicker, TextExtractor, Peek, plus Snip & Quick Markup with zero WebView2, Electron, or .NET runtime dependencies.
- Per-Monitor DPI V2 aware and full virtual-screen negative-coordinate safe across mixed-DPI multi-monitor setups.

## Module Layout
- `build.rs` + `assets/runa-toys.rc` — Zero-dependency Win32 `.ico` + `VS_VERSION_INFO` resource embedding via Windows SDK `rc.exe`.
- `src/main.rs` — Entry point, CLI flags (`--snip`, `--snip-edit`, `--self-test --json`, `--self-test-gui --json`, `--version`, `--help`), single-instance mutex (`Local\RunaToysSingleInstance`), hub message loop, hotkey registration & `WH_KEYBOARD_LL` fallback orchestration.
- `src/theme.rs` — Runa Suite Obsidian OLED 90/10 (`#06070D`/`#0D0F1A`/`#131626`) + Solar Cyber Gold (`#FBBF24`/`#F59E0B`) palette, `rgb()` Win32 `COLORREF` packing, Per-Monitor DPI scaling, typography, and vector GDI icon primitives.
- `src/settings.rs` — Double-buffered, DPI-aware native Win32 5-module Control Panel HUD (`WM_APP + 70..74`: Snip, Always on Top, Color Picker, Peek, OCR) opened on tray left-click or menu.
- `src/log.rs` — Bounded startup/event logger (`%APPDATA%\runa-toys\runa-toys.log`, `< 64 KB`, OS local time via `GetLocalTime`).
- `src/config.rs` — Atomic JSON configuration persistence (`%APPDATA%\runa-toys\config.json`, UTF-8 no BOM; schema `v5` with Snip & PrintScreen/Win+Shift+S takeover enabled by default).
- `src/screen.rs` — Virtual-screen math, safe `draw_text_str` (NUL-terminated, empty-safe), GDI `BitBlt` capture, clipboard, DWM dark/rounded styling, single-instance Obsidian OLED OSD toast, `TrackMouseEvent` (`TME_LEAVE`), OS local time formatter, memory stats.
- `src/tray.rs` — Bespoke embedded 32x32 Solar Cyber Gold tray `HICON` (`assets/runa-toys_tray_32.png`), left-click Control Panel launcher, non-reentrant context menu.
- `src/always_on_top.rs` — Topmost toggle, fullscreen game guard, click-through rounded border overlay, live overlay refresh, event-driven `SetWinEventHook`.
- `src/color_picker.rs` — Scroll-zoomable (`7x`/`11x`/`15x`) & arrow-nudgeable pixel loupe, HEX/RGB/HSL/HSV + WCAG 2.1 contrast math, 5-step shade/tint strip, double-buffered Inspector Card with 10-color history.
- `src/text_extractor.rs` — Fullscreen dimmed cutout selector with active-monitor instruction pill, corner brackets, and native WinRT `OcrEngine` worker.
- `src/peek.rs` — Unified `WH_KEYBOARD_LL` hook (Explorer/Desktop Peek, `PrintScreen` / `Win+Shift+S` Snip intercept with `0xE8` mask key, `Esc` cancel guard, and hotkey fallbacks), Win11 tabbed Explorer & Desktop (`SWC_DESKTOP`) COM selection resolver, Quick Look dynamic sizing, lightweight code syntax highlighting, transparent checkerboard + zoom/pan for Image & WinRT PDF, `IPropertyStore` media metadata, non-blocking folder preview.
- `src/snip/` — Snip & Quick Markup subsystem (`mod.rs`, `hud.rs`, `capture.rs`, `markup.rs`, `clipboard.rs`, `pin.rs`) with anti-aliased `tiny-skia` `HudCanvas` + Lucide-style vector icon engine, GDI virtual-screen capture, Region/Window/Fullscreen/Freeform modes, `tiny-skia` vector annotations (pen, highlighter, eraser, shapes + `Shift` snap, text, 1-2-3 step badges, blur/redact, undo/redo), PNG+DIB clipboard export, Save/Auto-save PNG, and floating always-on-top pinned screenshot windows.

## Engineering Rules
- Wrap every `extern "system"` callback in `std::panic::catch_unwind` and never hold a `RefCell` borrow across Win32 calls that can dispatch window messages.
- Keep `WM_APP` message IDs strictly disjoint across modules (`tray: +1`, `color_picker: +20..24`, `text_extractor: +30`, `peek: +40..48`, `snip: +50..69`, `settings: +70..74`).
- Keep zero polling timers at idle and release all preview/screenshot buffers immediately when overlays close.
- Encoding: UTF-8 **with BOM** for `.md`/`.ps1`/`.py`; UTF-8 **without BOM** for `.rs`/`.toml`/`.json`/`.svg`/`.rc`/`.gitignore`/`LICENSE`.
- Verification gate: `$env:RUSTFLAGS='-D warnings'; cargo test; cargo build --release`, then `--self-test --json` and `--self-test-gui --json`.
