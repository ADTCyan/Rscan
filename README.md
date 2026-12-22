# Rscan — Lightweight Windows Document Scanner in Rust

**Rscan** is a fast, lightweight, low-memory native Windows application written in **Rust**, featuring a Fluent UI inspired by the modern **Windows Scan** app.

## Features

- **Native Windows Scanner Support**: Uses the native Win32 **WIA 2.0 COM** API (`IWiaDevMgr2` / `IWiaTransfer`) to automatically detect USB, Wi-Fi, eSCL/Mopria, and WSD scanners without heavy vendor software suites.
- **Modern Windows Scan-inspired UI**:
  - Left Fluent settings sidebar (scanner selector, quick profiles, source Flatbed / Feeder / Duplex, file format, color mode, DPI resolution, and expandable *Show more* section for paper size, brightness, contrast, filename prefix, and output folder).
  - Right preview workspace with an **8-handle interactive crop frame**, rule-of-thirds guides, real-time physical dimensions in millimeters/pixels, and ±90° rotation.
- **Multi-Format Export**:
  - **PDF** (including compact **multi-page PDFs** with direct JPEG `DCTDecode` embedding at exact physical dimensions based on DPI).
  - **JPEG**, **PNG**, and **TIFF**.
- **Quick Scan Profiles**: Save and reuse custom presets persisted in `%APPDATA%\Rscan\config.json`.
- **Automatic Light / Dark Theme**: Syncs in real time with the Windows 10/11 system theme, with a manual toggle in the toolbar.
- **Built-in Virtual Scanner**: Includes a *Virtual Scanner (Demo mode)* so you can test preview, cropping, rotation, and multi-page PDF assembly even without a physical scanner connected.

## Installation (Windows Installer)

Download the latest installer (`Rscan-Setup-0.1.0.exe`) from the [Releases](https://github.com/ADTCyan/Rscan/releases) page.
- Modern installer with optional Desktop shortcut and Start Menu entry.
- Installs per-user by default (no administrator rights required) or system-wide.
- Clean uninstaller available under *Windows Settings → Apps → Installed apps*.

To rebuild the installer from source:

```powershell
powershell -ExecutionPolicy Bypass -File .\build_installer.ps1
```

## Build & Run from Source

```powershell
powershell -ExecutionPolicy Bypass -File .\build_and_run.ps1
```

The standalone optimized executable is output to `Rscan.exe` (and `target\release\rscan.exe`).

## Keyboard Shortcuts

- `Ctrl + Enter`: Start scanning
- `Ctrl + S`: Save the scanned document
