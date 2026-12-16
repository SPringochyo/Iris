[Русский](README-RU.md) | English

# Iris

A desktop reader for PDF, DJVU, DOCX, PPTX, XLSX, Markdown, TXT, and various source code files with syntax highlighting.
The application relies on LibreOffice as a dependency to handle conversion to PDF.

## Installation

Prebuilt packages are published to GitHub Releases for every `v*` tag:

### Linux (`.deb` — Ubuntu / Debian)

```bash
sudo apt install ./iris_*_amd64.deb
```

LibreOffice is listed as an optional dependency (`Suggests: libreoffice-writer, libreoffice-impress`) and is not installed automatically. For full DOCX/PPTX layout rendering:

```bash
sudo apt install libreoffice-writer libreoffice-impress
```

### Linux (`.tar.gz` — single-command terminal install)

```bash
curl -fsSL https://github.com/SPringochyo/Iris/releases/latest/download/iris-linux-x86_64.tar.gz -o /tmp/iris.tar.gz \
  && tar -xzf /tmp/iris.tar.gz -C /tmp \
  && sudo /tmp/iris-linux-x86_64/install.sh \
  && rm -rf /tmp/iris.tar.gz /tmp/iris-linux-x86_64
```

`install.sh` flags:
- `--user` — install into `~/.local` without `sudo`;
- `--prefix /opt/iris` — install into a custom directory;
- `--with-libreoffice` — additionally install optional LibreOffice via the system package manager.

PDF support on Linux also requires `poppler` / `poppler-utils` (`pdftoppm`, `pdfinfo`, `pdftotext`, `pdftohtml`).

### Windows (`.exe`)

Download and run `iris-windows-x86_64-setup.exe` from GitHub Releases. The installer bundles `pdfium.dll` so PDF rendering, table of contents, search, and text selection work out of the box, and registers Iris in the **"Open with"** menu (without overriding your current default applications). In the setup wizard, you can optionally select installing LibreOffice (via `winget` or direct download) for full DOCX/PPTX layout rendering; without it, DOCX/PPTX files open in the built-in lightweight mode.

### Building and Running from Source

Requires stable Rust (edition 2024) and a GPU driver with Vulkan support:

```bash
cargo run --release
```

Launch directly with a file or folder:

```bash
cargo run --release -- /path/to/book.pdf
cargo run --release -- /path/to/books
```

Installing dependencies on Arch Linux (Poppler for PDF, optional LibreOffice for DOCX/PPTX):

```bash
sudo pacman -S poppler libreoffice-fresh
```

## Updating

[`packaging/linux/update.sh`](packaging/linux/update.sh) updates Iris to the latest GitHub release without deleting user data: library, settings, reading progress and caches. For `.tar.gz` installations it removes only program files (`uninstall.sh`) and then installs the fresh version (`install.sh`); for `.deb` installations it downloads and installs the latest `.deb` via `apt`/`dpkg`.

### Linux

```bash
curl -fsSL https://raw.githubusercontent.com/SPringochyo/Iris/master/packaging/linux/update.sh | bash
```

For a `~/.local` or custom-prefix installation, pass the same flags as during installation:

```bash
curl -fsSL https://raw.githubusercontent.com/SPringochyo/Iris/master/packaging/linux/update.sh | bash -s -- --user
curl -fsSL https://raw.githubusercontent.com/SPringochyo/Iris/master/packaging/linux/update.sh | bash -s -- --prefix /opt/iris
```

New installations also include the script locally:

```bash
/usr/local/share/iris/update.sh          # standard installation
~/.local/share/iris/update.sh            # installation with --user
/usr/share/iris/update.sh                # installation from .deb
```

For an offline update from downloaded release files:

```bash
./packaging/linux/update.sh --archive /path/to/iris-linux-x86_64.tar.gz --prefix /usr/local
./packaging/linux/update.sh --deb /path/to/iris_*_amd64.deb
```

Restart any running Iris window after updating to use the new version.

### Windows

The recommended approach is an in-place update with a fresh Inno Setup installer: it replaces `iris.exe`, `pdfium.dll`, shortcuts and registry entries while preserving user data in `%LOCALAPPDATA%\Iris` (library, settings, progress and cache). No forced uninstall of the previous version is needed.

1. Download the latest `iris-windows-x86_64-setup.exe` from GitHub Releases and run it.
2. Or use the PowerShell script [`packaging/windows/update.ps1`](packaging/windows/update.ps1), which downloads the latest installer and runs it silently:

```powershell
powershell -ExecutionPolicy Bypass -File "$env:ProgramFiles\Iris\update.ps1"
```

For a per-user installation the path is `%LOCALAPPDATA%\Programs\Iris\update.ps1`. The script is bundled with new versions; when updating from an older release, download the installer or run the script from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File .\packaging\windows\update.ps1
```

Or from an already downloaded installer:

```powershell
powershell -ExecutionPolicy Bypass -File .\packaging\windows\update.ps1 -InstallerPath .\iris-windows-x86_64-setup.exe
```

For a system-wide installation in `Program Files`, run PowerShell as Administrator. The script temporarily moves data folders aside while the installer runs and restores them afterwards, so data is preserved even when updating from older versions. Full data removal still uses [`uninstall-full.ps1`](packaging/windows/uninstall-full.ps1).

## Full Uninstall

### Linux (including all created directories, cache, and `.deb` package)

If the app is already installed:

```bash
/usr/local/share/iris/uninstall-full.sh
```

For `.deb` or `--user` installations:

```bash
/usr/share/iris/uninstall-full.sh        # installed from .deb
~/.local/share/iris/uninstall-full.sh    # installed with --user
```

Or run in one command directly from the repository:

```bash
curl -fsSL https://raw.githubusercontent.com/SPringochyo/Iris/master/packaging/linux/uninstall-full.sh | bash
```

The [`packaging/linux/uninstall-full.sh`](packaging/linux/uninstall-full.sh) script removes:
- the `iris` `.deb` package (if installed via `apt` / `dpkg`);
- the `bin/iris` binary, `iris.desktop`, `iris.svg`/`iris.png` icons, `share/iris`, and `share/doc/iris` from `/usr/local`, `/usr`, `~/.local` (or a specified `--prefix PATH`);
- data and cache directories: `$IRIS_DATA_DIR`, `$XDG_DATA_HOME/iris`, `~/.local/share/iris`, `~/.cache/iris`, `~/.config/iris`, as well as `~/.iris` and `./.iris` (when they contain `library.json` or `cache/`).

If you only want to remove the program files without user data and cache (for `.tar.gz` installations):

```bash
/usr/local/share/iris/uninstall.sh          # or with --user / --prefix PATH
```

### Windows

- Via standard Windows uninstall ("Apps & features" / `unins000.exe`), confirming removal of data in `%LOCALAPPDATA%\Iris`.
- Or completely in a single PowerShell command (removes the app, `%LOCALAPPDATA%\Iris`, `%APPDATA%\Iris`, and `IRIS_DATA_DIR`):

```powershell
powershell -ExecutionPolicy Bypass -File "$env:ProgramFiles\Iris\uninstall-full.ps1"
```

Or from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File .\packaging\windows\uninstall-full.ps1
```

## Keybindings and Controls

### Global

| Keys | Action |
| --- | --- |
| `Ctrl+,` | open / close global settings |
| `Ctrl+F` | focus library search / open or close the search panel in the reader |
| `Ctrl+Q` | quit application and save progress |
| `Esc` | close settings → cancel active RMB pan → exit presentation mode → clear text selection → close book menu → close reader side panel → return to library → go up in "Folders" → reset filters |

### Main Screen (Library)

| Keys | Action |
| --- | --- |
| `Tab` | hide / show sidebar (only on the library screen without open settings or book menu) |
| `Ctrl+O` | add books via the system file dialog |
| `Backspace` | go up one level in "Folders" (when search input is not focused and no book menu is open) |

| Mouse / Drag-and-Drop | Action |
| --- | --- |
| Left click on a cover, title, row, or folder | open the book or subfolder |
| More button (three dots) on a book (also shown on hover) | open the book menu |
| `✕` next to a folder in the sidebar | remove the folder from the library; its books are removed except books currently marked "Reading" (files on disk are not deleted) |
| Drag files or folders into the window | scan and add supported files/folders to the library |
| Mouse wheel / scrollbar | scroll the book grid or list |

### Reader

The settings button at the top right of a fixed-layout document opens reading settings for that document: "Document pages" selects "Single page", "Even-odd" (even page on the left, odd on the right), or "Odd-even" (odd on the left, even on the right). The choice is saved per document and works in both "Pages" and "Scroll" modes; presentation mode always shows a single page.

| Keys / Mouse | Action |
| --- | --- |
| `F5` / `F11` | enter / exit presentation mode (fixed-layout documents: PDF, DjVu, converted DOCX/PPTX, including slide fallback; disabled for Flow text and XLSX) |
| `Ctrl+B` | add a bookmark at the current position |
| `Ctrl+C` | copy selected text / cell range (as TSV in XLSX) |
| `Ctrl+A` | select entire page / flow document / spreadsheet sheet |
| `Ctrl+=` / `Ctrl++`, `Ctrl+-`, `Ctrl+0` | zoom document in / out / reset (in TXT/source changes reading font size; UI scale is unchanged) |
| `Ctrl+Mouse wheel` | zoom document: up — zoom in, down — zoom out (in TXT/source changes reading font size; in Markdown, fixed documents and XLSX changes document zoom; UI scale is unchanged) |
| `Mouse wheel` | fixed "Pages" mode: turn pages; "Лента" mode: scroll page stack; Flow: smooth scroll; XLSX: scroll rows and switch sheets at edges |
| `Shift+Mouse wheel` | horizontal scrolling for wide Flow/source, and horizontal panning of a zoomed page/spread in page mode and of a zoomed page/spread with horizontal overflow in continuous mode; without horizontal overflow continuous wheel scrolls the page stack |
| Right mouse button drag | pan/scroll without inertia: page mode pans only the page (no page turn); continuous mode scrolls the page stack and updates current page; Flow/source/Sheets scroll their content |
| Left click on a link | open an external URL, jump to an internal anchor/page/sheet, or open a supported local file in Iris |
| Left drag | select text on a page/Flow or a cell range in XLSX |
| `←` / `→`, `PageUp` / `PageDown`, `Space`, `Shift+Space`, `Home`, `End` | fixed-layout page navigation (by spreads in two-page mode; `Shift+Space` — previous; `Home`/`End` — first/last) |
| `↓` / `Enter`, `↑` / `Backspace` | next / previous page in presentation mode |
| `PageUp` / `PageDown`, `Space`, `Home`, `End` | scroll in Flow documents (Markdown, TXT, source) |
| `←` / `→` | horizontal scroll of Flow/source (80 px step) |

### Text Inputs (Search)

| Keys | Action |
| --- | --- |
| `←` / `→`, `Shift+←` / `Shift+→`, `Home`, `End` | move cursor and select text |
| `Backspace`, `Delete` | delete characters |
| `Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+X` | select all, copy, paste, cut |

In the search panel, `Aa` toggles case sensitivity and `.*` toggles regular-expression mode; the clear button resets the query. While a search field is focused, `Ctrl+A` / `Ctrl+C` / `Ctrl+V` / `Ctrl+X` apply to the field instead of the document.

## Where Data Is Stored

- **Local mode (development)**: when launched from a directory containing `Cargo.toml` or an existing `.iris/` folder, data is stored in `./.iris/`.
- **Installed application**:
  - **Linux**: `$XDG_DATA_HOME/iris` (defaults to `~/.local/share/iris`)
  - **Windows**: `%LOCALAPPDATA%\Iris` (fallback: `%APPDATA%\Iris`)
- The storage path can be explicitly overridden via the `IRIS_DATA_DIR` environment variable.

Data directory layout:

```text
<data_root>/
├── library.json          # book list, added folders, reading progress, bookmarks, settings
└── cache/
    ├── covers/           # PDF/DjVu cover cache (downscaled to max 480 px on the longest side)
    ├── pages/            # rendered page cache (cleared when exiting a document)
    ├── office/           # LibreOffice PDF conversion cache for DOCX/PPTX
    └── media/            # embedded images from DOCX (cleared when exiting a document)
```

The application never modifies original book or document files. You can safely delete the entire `cache/` directory manually — it will be rebuilt automatically.

## AI

This project is my latest experiment with AI coding assistants; so far I have used Deepseek and Gemini.

## License

This project is released under the [MIT](LICENSE) License.
