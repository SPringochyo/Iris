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
| `Ctrl+F` | focus library search / open search panel in the reader |
| `Ctrl+Q` | quit application and save progress |
| `Esc` | close settings → exit presentation mode → clear text selection → close book menu → close reader side panel → return to library → go up in "Folders" → reset filters |

### Main Screen (Library)

| Keys | Action |
| --- | --- |
| `Tab` | hide / show sidebar (only on the main screen without open modals) |
| `Ctrl+O` | add books via the system file dialog |
| `Backspace` | go up one level in "Folders" (when search input is not focused) |

### Reader

| Keys / Mouse | Action |
| --- | --- |
| `F5` / `F11` | enter / exit presentation mode (PDF, DjVu, DOCX, PPTX, presentations) |
| `Ctrl+B` | add a bookmark at the current position |
| `Ctrl+C` | copy selected text / cell range (as TSV in XLSX) |
| `Ctrl+A` | select entire page / document / spreadsheet |
| `Mouse wheel` | smooth scrolling of text or continuous pages; page turning in "Pages" mode |
| `Ctrl+Mouse wheel` | zoom document (not UI) |
| `Shift+Mouse wheel` | horizontal panning on a zoomed page |
| `←` / `→`, `PageUp` / `PageDown`, `Space`, `Shift+Space`, `Home`, `End` | page navigation in PDF/DjVu/DOCX/PPTX |
| `↓` / `Enter`, `↑` / `Backspace` | next / previous page in presentation mode |
| `PageUp` / `PageDown`, `Space`, `Home`, `End` | scrolling in text documents (Markdown, TXT, code) |

### Text Inputs (Search)

| Keys | Action |
| --- | --- |
| `←` / `→`, `Shift+←` / `Shift+→`, `Home`, `End` | move cursor and select text |
| `Backspace`, `Delete` | delete characters |
| `Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+X` | select all, copy, paste, cut |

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
