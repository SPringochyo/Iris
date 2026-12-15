Русский | [English](README.md)

# Iris

Десктопная читалка для форматов PDF, DJVU, DOCX, PPTX, XLSX, MARKDOWN, TXT и разных файлов исходного кода с подсветкой синтаксиса.
Приложение использует как зависимость конвертер в PDF от LibreOffice

## Установка

Готовые сборки публикуются в GitHub Releases для каждого тега `v*`:

### Linux (`.deb` — Ubuntu / Debian)

```bash
sudo apt install ./iris_*_amd64.deb
```

LibreOffice указан как опциональная зависимость (`Suggests: libreoffice-writer, libreoffice-impress`) и не устанавливается автоматически. Для полной вёрстки DOCX/PPTX:

```bash
sudo apt install libreoffice-writer libreoffice-impress
```

### Linux (`.tar.gz` — установка одной командой в терминале)

```bash
curl -fsSL https://github.com/SPringochyo/Iris/releases/latest/download/iris-linux-x86_64.tar.gz -o /tmp/iris.tar.gz \
  && tar -xzf /tmp/iris.tar.gz -C /tmp \
  && sudo /tmp/iris-linux-x86_64/install.sh \
  && rm -rf /tmp/iris.tar.gz /tmp/iris-linux-x86_64
```

Флаги `install.sh`:
- `--user` — установка в `~/.local` без `sudo`;
- `--prefix /opt/iris` — установка в указанный каталог;
- `--with-libreoffice` — дополнительно установить опциональный LibreOffice через системный пакетный менеджер.

Для PDF на Linux также требуется `poppler` / `poppler-utils` (`pdftoppm`, `pdfinfo`, `pdftotext`, `pdftohtml`).

### Windows (`.exe`)

Скачайте и запустите `iris-windows-x86_64-setup.exe` из GitHub Releases. В установщик уже включена библиотека `pdfium.dll`, поэтому PDF (страницы, оглавление, поиск и выделение текста) работают «из коробки», а также приложение регистрируется в меню **«Открыть с помощью»** (без перезаписи текущих программ по умолчанию). В мастере установки можно дополнительно отметить опциональную установку LibreOffice (через `winget` или прямое скачивание) для полной вёрстки DOCX/PPTX; без него DOCX/PPTX открываются во встроенном облегчённом режиме.

### Сборка и запуск из исходников

Требуется стабильный Rust (edition 2024) и драйвер GPU с поддержкой Vulkan:

```bash
cargo run --release
```

Запуск с открытием файла или каталога:

```bash
cargo run --release -- /path/to/book.pdf
cargo run --release -- /path/to/books
```

Установка зависимостей на Arch Linux (Poppler для PDF, опциональный LibreOffice для DOCX/PPTX):

```bash
sudo pacman -S poppler libreoffice-fresh
```

## Полное удаление

### Linux (вместе со всеми созданными папками, кэшем и пакетом `.deb`)

Если приложение уже установлено:

```bash
/usr/local/share/iris/uninstall-full.sh
```

Для установки через `.deb` или `--user`:

```bash
/usr/share/iris/uninstall-full.sh        # установка из .deb
~/.local/share/iris/uninstall-full.sh    # установка с --user
```

Или одной командой прямо из репозитория:

```bash
curl -fsSL https://raw.githubusercontent.com/SPringochyo/Iris/master/packaging/linux/uninstall-full.sh | bash
```

Скрипт [`packaging/linux/uninstall-full.sh`](packaging/linux/uninstall-full.sh) удаляет:
- `.deb`-пакет `iris` (если установлен через `apt` / `dpkg`);
- бинарник `bin/iris`, `iris.desktop`, иконки `iris.svg`/`iris.png`, `share/iris` и `share/doc/iris` из `/usr/local`, `/usr`, `~/.local` (или переданного `--prefix PATH`);
- каталоги данных и кэша: `$IRIS_DATA_DIR`, `$XDG_DATA_HOME/iris`, `~/.local/share/iris`, `~/.cache/iris`, `~/.config/iris`, а также `~/.iris` и `./.iris` (если они содержат `library.json` или `cache/`).

Если нужно удалить только файлы программы без пользовательских данных и кэша (для установки из `.tar.gz`):

```bash
/usr/local/share/iris/uninstall.sh          # или с флагом --user / --prefix PATH
```

### Windows

- Через стандартное удаление Windows («Приложения и возможности» / `unins000.exe`) с подтверждением удаления данных в `%LOCALAPPDATA%\Iris`.
- Или полностью одной командой в PowerShell (удаляет программу, `%LOCALAPPDATA%\Iris`, `%APPDATA%\Iris` и `IRIS_DATA_DIR`):

```powershell
powershell -ExecutionPolicy Bypass -File "$env:ProgramFiles\Iris\uninstall-full.ps1"
```

Либо из корня репозитория:

```powershell
powershell -ExecutionPolicy Bypass -File .\packaging\windows\uninstall-full.ps1
```

## Горячие клавиши и управление

### Глобальные

| Клавиши | Действие |
| --- | --- |
| `Ctrl+,` | открыть / закрыть глобальные настройки |
| `Ctrl+F` | фокус в поиск библиотеки / открыть панель поиска в читалке |
| `Ctrl+Q` | выход из приложения с сохранением прогресса |
| `Esc` | закрыть настройки → выйти из режима презентации → снять выделение текста → закрыть меню книги → закрыть боковую панель читалки → вернуться в библиотеку → подняться вверх в «Каталогах» → сбросить фильтры |

### Главный экран (Библиотека)

| Клавиши | Действие |
| --- | --- |
| `Tab` | скрыть / показать боковую панель (только на главном экране без открытых модальных окон) |
| `Ctrl+O` | добавить книги через системный диалог |
| `Backspace` | перейти на уровень выше в разделе «Каталоги» (вне поля поиска) |

### Читалка

| Клавиши / мышь | Действие |
| --- | --- |
| `F5` / `F11` | включить / выключить режим презентации (PDF, DjVu, DOCX, PPTX, презентации) |
| `Ctrl+B` | добавить закладку в текущей позиции |
| `Ctrl+C` | скопировать выделенный текст / диапазон ячеек (в XLSX как TSV) |
| `Ctrl+A` | выделить всю страницу / документ / лист таблицы |
| `Колесо мыши` | плавная прокрутка текста или ленты; перелистывание страниц в режиме «Страницы» |
| `Ctrl+колесо мыши` | масштаб документа (не интерфейса) |
| `Shift+колесо мыши` | горизонтальное панорамирование увеличенной страницы |
| `←` / `→`, `PageUp` / `PageDown`, `Space`, `Shift+Space`, `Home`, `End` | навигация по страницам в PDF/DjVu/DOCX/PPTX |
| `↓` / `Enter`, `↑` / `Backspace` | следующая / предыдущая страница в режиме презентации |
| `PageUp` / `PageDown`, `Space`, `Home`, `End` | прокрутка в текстовых документах (Markdown, TXT, код) |

### Поля ввода (поиск)

| Клавиши | Действие |
| --- | --- |
| `←` / `→`, `Shift+←` / `Shift+→`, `Home`, `End` | перемещение курсора и выделение |
| `Backspace`, `Delete` | удаление символов |
| `Ctrl+A`, `Ctrl+C`, `Ctrl+V`, `Ctrl+X` | выделить всё, копировать, вставить, вырезать |

## Где хранятся данные

- **Локальный режим (разработка)**: при запуске из каталога, где есть `Cargo.toml` или существующая папка `.iris/`, данные хранятся в `./.iris/`.
- **Установленное приложение**:
  - **Linux**: `$XDG_DATA_HOME/iris` (по умолчанию `~/.local/share/iris`)
  - **Windows**: `%LOCALAPPDATA%\Iris` (резервный вариант — `%APPDATA%\Iris`)
- Путь хранения можно явно задать через переменную окружения `IRIS_DATA_DIR`.

Структура каталога данных:

```text
<data_root>/
├── library.json          # список книг, добавленные каталоги, прогресс, закладки, настройки
└── cache/
    ├── covers/           # кэш обложек PDF/DjVu (уменьшаются до 480 px по длинной стороне)
    ├── pages/            # кэш отрисованных страниц (очищается при выходе из документа)
    ├── office/           # кэш PDF-конвертации DOCX/PPTX через LibreOffice
    └── media/            # изображения из DOCX (очищаются при выходе из документа)
```

Исходные файлы книг и документов приложение не изменяет. Весь каталог `cache/` можно удалить вручную — он пересоберётся автоматически.

## ИИ 

Данный проект является моим очередным экспериментом с нейросетями, на данный момент я использовал Deepseek и Gemini.

## Лицензия

Проект выпускается под лицензией [MIT](LICENSE).
