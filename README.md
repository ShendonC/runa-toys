<p align="center">
  <img src="docs/assets/runa-toys_header.png" alt="Runa Toys" width="760" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-11%20x64-0D0F1A?style=for-the-badge&logo=windows11&logoColor=FBBF24" alt="Windows 11" />
  <img src="https://img.shields.io/badge/Rust-Native%20Win32-0D0F1A?style=for-the-badge&logo=rust&logoColor=FBBF24" alt="Rust Native Win32" />
  <img src="https://img.shields.io/badge/Idle%20RAM-~1.2%E2%80%9310%20MB-0D0F1A?style=for-the-badge&color=34D399" alt="Ultra-lightweight RAM" />
  <img src="https://img.shields.io/badge/Idle%20CPU-0%25-0D0F1A?style=for-the-badge&color=FBBF24" alt="Zero Idle CPU" />
  <img src="https://img.shields.io/badge/License-MIT-0D0F1A?style=for-the-badge&color=F8FAFC" alt="MIT License" />
</p>

**Runa Toys** is an ultra-lightweight, zero-WebView2, zero-.NET native Rust replacement for the Microsoft PowerToys modules you actually use every day — engineered with Per-Monitor DPI V2 scaling, full negative multi-monitor coordinate safety, event-driven hooks (`0%` idle CPU), and the **Runa Suite Obsidian OLED + Solar Cyber Gold** visual language.

---

## Visual Showcase

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/control_panel.png" alt="Runa Toys Control Panel HUD" width="420" /><br />
      <sub><b>5-Module Control Panel HUD</b> — Left-click tray icon for live module switches, quick-launch triggers, frame accents &amp; RAM</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/snip_markup.png" alt="Snip & Quick Markup Overlay" width="420" /><br />
      <sub><b>Snip &amp; Quick Markup</b> — Instant <code>PrintScreen</code> / <code>Win+Shift+S</code> capture with vector pen, shapes, blur, step badges &amp; pin</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/color_picker_card.png" alt="Color Picker Inspector Card" width="360" /><br />
      <sub><b>Color Inspector Card</b> — WCAG AAA/AA contrast ratios, 5-step shades, HEX/RGB/HSL/HSV &amp; history</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/color_picker_loupe.png" alt="Color Picker Loupe" width="248" /><br />
      <sub><b>Zoomed Pixel Loupe</b> — Scroll wheel (7x / 11x / 15x), arrow-key 1px nudge &amp; live coordinates</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/peek_image.png" alt="Peek Image Preview" width="420" /><br />
      <sub><b>Peek Image Preview</b> — Dark transparency checkerboard, Ctrl+Scroll zoom &amp; pan</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/peek_code.png" alt="Peek Syntax-Highlighted Code Preview" width="420" /><br />
      <sub><b>Peek Code Preview</b> — Instant Quick Look in File Explorer &amp; Desktop with syntax highlighting</sub>
    </td>
  </tr>
</table>

---

## Modules & Default Hotkeys

| Module | Default Hotkey | What It Does |
| :--- | :--- | :--- |
| **Control Panel HUD** | `Left-click Tray` | Native Obsidian OLED 5-module dashboard with live module switches, one-click `Run` launch buttons, Always on Top accent swatches, border width stepper, sound toggle, and live RAM readout. |
| **Snip & Quick Markup** | `PrintScreen` / `Win+Shift+S` | Zero-latency virtual-screen capture (Rectangle, Window snap, Fullscreen, Freeform lasso) with `tiny-skia` vector Quick Markup (Pen, Highlighter, Vector Eraser, Shapes + `Shift` snap, Text, 1-2-3 Step Badges, Pixelate Blur/Redact, Undo/Redo), clipboard PNG+DIB export, Save / Auto-save PNG, floating always-on-top Pin windows (scroll zoom, `Ctrl+Scroll` opacity), and one-click Color Picker / OCR handoff. Also launchable via `--snip` and `--snip-edit`. |
| **Always on Top** | `Win+Ctrl+T` | Pins/unpins the active window (`HWND_TOPMOST`) with a click-through anti-aliased rounded frame (Solar Cyber Gold default), event-driven `SetWinEventHook` tracking (unhooked when 0 windows are pinned), fullscreen game guard, and OSD confirmation toast. |
| **Color Picker** | `Win+Shift+C` | Click-through pixel loupe with scroll-wheel zoom (`7x` / `11x` / `15x`), `Arrow` 1px cursor nudge, `Enter`/`Space` or left-click pick, automatic `WH_KEYBOARD_LL` fallback when Windows Shell pre-registers `Win+Shift+C`, plus a double-buffered Inspector Card featuring WCAG 2.1 contrast badges, 5-step shade/tint strip, `1–4` instant copy (`HEX`/`RGB`/`HSL`/`HSV`), `P` pick-again, and 10-color history. |
| **Peek Preview** | `Space` / `Ctrl+Space` | Instant Quick Look preview from File Explorer & Desktop (Win11 tabbed Explorer COM resolver). Dynamic 75% monitor aspect sizing, natural-sort sibling cycling (`Left`/`Right` or `Alt+Left`/`Alt+Right`), lightweight syntax highlighting for code/config/Markdown, transparent checkerboard + zoom/pan for images & WinRT multi-page PDFs (`Windows::Data::Pdf`), media metadata (`IPropertyStore`), and non-blocking folder entry previews. |
| **Text Extractor (OCR)** | `Win+Shift+T` *(off by default)* | Full virtual-screen dimmed cutout selector with precision corner brackets and native Windows WinRT `OcrEngine`. Disabled by default so native Snipping Tool OCR stays untouched; enable anytime in the Control Panel, tray menu, or directly from the Snip overlay. |

---

## Benchmark vs. Microsoft PowerToys & Windows Snipping Tool

| Metric | Runa Toys (`v0.3.0`) | Microsoft PowerToys | Windows 11 Snipping Tool |
| :--- | :---: | :---: | :---: |
| **Runtime Stack** | Single native Win32 Rust `.exe` | .NET Runtime + WinUI 3 + WebView2 | WinUI 3 / XAML UWP Host |
| **Active Working Set** | **~0.8–1.2 MB idle / ~7–11 MB active** | ~250–600+ MB (6–10 processes) | ~80–180 MB background/editor |
| **Idle CPU Usage** | **0.0%** (zero polling timers) | Periodic background polling | Background app / WinRT wakeups |
| **Binary Size** | **~3.8 MB** (with `tiny-skia` vector engine) | ~300+ MB installed | Bundled Store package |
| **Overlay Latency** | **Instant (`< 25 ms`)** | Several seconds cold start | Noticeable WinUI cold-launch delay |
| **Quick Markup & Pin** | Inline vector markup, blur/redact, 1-2-3 steps, **Pin-to-Screen** + Color Picker / OCR handoff | No native snip/pin tool | Opens separate heavy editor window; no pin-to-screen |

---

## Quick Start

### Build from Source

Requires Windows 11 x64 and the Rust MSVC toolchain (`cargo`):

```powershell
cargo test
cargo build --release
```

### Verify Environment & Live Win32 GUI Smoke Suite

```powershell
.\target\release\runa-toys.exe --self-test --json
.\target\release\runa-toys.exe --self-test-gui --json
```

### Launch

```powershell
.\target\release\runa-toys.exe
# Or trigger Snip directly from CLI / shortcut (forwards to running hub if active):
.\target\release\runa-toys.exe --snip
.\target\release\runa-toys.exe --snip-edit
```

- **Left-click** the Solar Cyber Gold tray icon to open the **Control Panel HUD**.
- **Right-click** the tray icon for quick actions, module toggles, and direct access to `config.json` and `runa-toys.log`.

---

## Configuration, Logs & Runa Suite Integration

- **Configuration:** `%APPDATA%\runa-toys\config.json` (UTF-8 without BOM, schema `v5`, atomic temp+rename saves).
- **Runtime Log:** `%APPDATA%\runa-toys\runa-toys.log` (truncated on launch, capped `< 64 KB`, local OS timezone timestamps).
- **Runa Suite / `runa-core`:** Designed standalone-first per `ADR-021`/`ADR-022`; exposes machine-readable `--self-test --json` and `--self-test-gui --json` diagnostics ready for `runa-core` supervision or standalone Windows Startup (`HKCU\...\Run`).

---

## License

MIT — see [LICENSE](LICENSE).
