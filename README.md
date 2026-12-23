# Rscan — Lightweight Windows Document Scanner in Rust

**Rscan** is a fast, lightweight, low-memory native Windows application written in **Rust**, featuring a Fluent UI inspired by the modern **Windows Scan** app.

## Features

- **Native Windows Scanner Support**: Uses the native Win32 **WIA 2.0 COM** API (`IWiaDevMgr2` / `IWiaTransfer`) to automatically detect USB, Wi-Fi, eSCL/Mopria, and WSD scanners without heavy vendor software suites.
- **Multilingual UI & Installer**: Full support for **English**, **French**, **Spanish**, and **German**, selectable during installation and switchable inside the app.
- **Modern Windows Scan-inspired UI**:
  - Left Fluent settings sidebar (scanner selector, quick profiles, source Flatbed / Feeder / Duplex, file format, PDF compression & estimated size, Windows OCR toggle, color mode, DPI resolution, and expandable *Show more* section).
  - Center preview canvas with an **8-handle interactive crop frame**, **zoom & pan** (`Ctrl + Scroll`), and real-time physical dimensions (`mm` / `px`).
  - Right **page thumbnail panel** to reorder, select, or delete pages before exporting.
- **Smart Image Processing**:
  - **Auto-Crop**, **Auto-Deskew**, **Live Background Whitening**, **Crisp Document Text**, **±90° Rotation**, and **Assisted ID Card Mode (Front + Back on 1 A4 page)**.
- **Searchable PDF & Multi-Format Export**:
  - **PDF** (compact **multi-page PDFs** with adjustable compression and optional offline **Windows.Media.Ocr** searchable text layer).
  - **JPEG**, **PNG**, and **TIFF**, plus **Import / Drag-and-Drop** of existing images, **Save As** dialog, 5 recent folders, and **Copy to Clipboard** (`Ctrl+C`).
- **Automatic GitHub Updates**: Silently checks for new releases on startup (or manually from the sidebar footer) and updates in one click.
- **Automatic Light / Dark Theme**: Syncs in real time with the Windows 10/11 system theme, with a manual toggle in the toolbar.
- **Built-in Virtual Scanner**: Test every feature even without a physical scanner connected.

## Installation (Windows Installer)

Download the latest multilingual installer (`Rscan-Setup-0.2.0.exe`) from the [Releases](https://github.com/ADTCyan/Rscan/releases) page.
- Choose **English, Français, Español, or Deutsch** during setup.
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
- `Ctrl + C`: Copy current page to clipboard
- `Ctrl + Scroll`: Zoom preview in / out
