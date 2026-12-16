//! Persistent library model: books, bookmarks, formats, settings, progress,
//! import scanning, metadata helpers and localization of status labels.

use crate::doc::display_title_from_path;
use crate::i18n::Language;
use crate::theme::{AccentColor, MONO, SANS, SERIF, ThemeKind};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Format {
    Pdf,
    Djvu,
    Markdown,
    Docx,
    Pptx,
    Xlsx,
    Txt,
    Source,
    #[default]
    Unknown,
}

impl Format {
    pub fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_lowercase();

        match ext.as_str() {
            "pdf" => return Self::Pdf,
            "djvu" | "djv" => return Self::Djvu,
            "md" | "markdown" | "mdown" | "mkd" | "mkdn" => return Self::Markdown,
            "docx" | "doc" => return Self::Docx,
            "pptx" | "ppt" => return Self::Pptx,
            "xlsx" | "xls" => return Self::Xlsx,
            "txt" | "text" | "log" | "rtf" => return Self::Txt,
            _ => {}
        }

        if is_source_name(&name) || SOURCE_EXTENSIONS.contains(&ext.as_str()) {
            Self::Source
        } else {
            Self::Unknown
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Djvu => "DjVu",
            Self::Markdown => "Markdown",
            Self::Docx => lang.pick("Word", "Word"),
            Self::Pptx => lang.pick("PowerPoint", "PowerPoint"),
            Self::Xlsx => lang.pick("Excel", "Excel"),
            Self::Txt => lang.pick("Текст", "Text"),
            Self::Source => lang.pick("Код", "Code"),
            Self::Unknown => lang.pick("Файл", "File"),
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Djvu => "DJVU",
            Self::Markdown => "MD",
            Self::Docx => "DOCX",
            Self::Pptx => "PPTX",
            Self::Xlsx => "XLSX",
            Self::Txt => "TXT",
            Self::Source => "CODE",
            Self::Unknown => "TXT",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::Pdf => 0xB4483D,
            Self::Djvu => 0x8A5A2B,
            Self::Markdown => 0x4A6FA5,
            Self::Docx => 0x3C6BA5,
            Self::Pptx => 0xC46A2B,
            Self::Xlsx => 0x3E7D55,
            Self::Txt => 0x6D716F,
            Self::Source => 0x5A5FA8,
            Self::Unknown => 0x8A8378,
        }
    }

    pub fn is_fixed(self) -> bool {
        matches!(self, Self::Pdf | Self::Djvu | Self::Pptx)
    }

    pub fn is_sheet(self) -> bool {
        matches!(self, Self::Xlsx)
    }

    pub fn is_flow(self) -> bool {
        !self.is_fixed() && !self.is_sheet()
    }
}

pub const SOURCE_EXTENSIONS: &[&str] = &[
    "rs",
    "toml",
    "ron",
    "py",
    "pyi",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "mts",
    "cts",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "hxx",
    "cs",
    "fs",
    "fsx",
    "java",
    "kt",
    "kts",
    "scala",
    "groovy",
    "gradle",
    "go",
    "rb",
    "rake",
    "php",
    "swift",
    "m",
    "mm",
    "lua",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "sql",
    "html",
    "htm",
    "xhtml",
    "css",
    "scss",
    "sass",
    "less",
    "xml",
    "svg",
    "json",
    "jsonc",
    "json5",
    "yaml",
    "yml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "nix",
    "hs",
    "lhs",
    "ml",
    "mli",
    "ex",
    "exs",
    "erl",
    "hrl",
    "clj",
    "cljs",
    "cljc",
    "edn",
    "dart",
    "r",
    "rmd",
    "jl",
    "zig",
    "v",
    "sv",
    "svh",
    "vhdl",
    "vhd",
    "asm",
    "s",
    "vue",
    "svelte",
    "astro",
    "elm",
    "purs",
    "nim",
    "cr",
    "d",
    "f",
    "f90",
    "f95",
    "for",
    "pas",
    "pp",
    "pl",
    "pm",
    "tcl",
    "awk",
    "sed",
    "make",
    "cmake",
    "mk",
    "pro",
    "pri",
    "proto",
    "graphql",
    "gql",
    "thrift",
    "tf",
    "tfvars",
    "hcl",
    "dockerignore",
    "gitignore",
    "gitattributes",
    "editorconfig",
    "env",
    "lock",
    "map",
    "diff",
    "patch",
    "tex",
    "sty",
    "bib",
];

fn is_source_name(name: &str) -> bool {
    matches!(
        name,
        "makefile"
            | "cmakelists.txt"
            | "dockerfile"
            | "containerfile"
            | "cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "gemfile"
            | "rakefile"
            | "procfile"
            | "justfile"
            | "build.gradle"
            | "settings.gradle"
            | "flake.nix"
            | ".gitignore"
            | ".gitattributes"
            | ".editorconfig"
            | ".env"
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: u64,
    pub label: String,
    pub section: usize,
    pub page: usize,
    pub fraction: f32,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Book {
    pub id: u64,
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub format: Format,
    pub added_at: i64,
    pub opened_at: Option<i64>,
    pub progress: f32,
    pub page: usize,
    pub total_pages: usize,
    pub favorite: bool,
    pub finished: bool,
    pub cover: Option<PathBuf>,
    pub size: u64,
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(default)]
    pub missing: bool,
    #[serde(default)]
    pub meta_enriched: bool,
    #[serde(default)]
    pub spread: SpreadMode,
}

impl Book {
    pub fn new(path: &Path) -> Self {
        let path = canonical_or_original(path);
        let format = Format::from_path(&path);
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let title = if format == Format::Source {
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Исходный файл")
                .to_string()
        } else {
            display_title_from_path(&path)
        };
        let missing = !path.exists();
        Self {
            id: stable_id(&path),
            path,
            title,
            author: String::new(),
            format,
            added_at: now_ts(),
            opened_at: None,
            progress: 0.0,
            page: 0,
            total_pages: 0,
            favorite: false,
            finished: false,
            cover: None,
            size,
            bookmarks: Vec::new(),
            missing,
            meta_enriched: false,
            spread: SpreadMode::Single,
        }
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("файл")
            .to_string()
    }

    pub fn author_or_unknown(&self, lang: Language) -> String {
        if self.author.trim().is_empty() {
            lang.pick("Автор не указан", "Unknown author").to_string()
        } else {
            self.author.clone()
        }
    }

    pub fn percent(&self) -> u32 {
        (self.progress.clamp(0.0, 1.0) * 100.0).round() as u32
    }

    pub fn is_reading(&self) -> bool {
        !self.finished && self.progress > 0.003
    }

    pub fn status_label(&self, lang: Language) -> &'static str {
        if self.finished {
            lang.pick("Прочитано", "Finished")
        } else if self.is_reading() {
            lang.pick("Читаю", "Reading")
        } else {
            lang.pick("Не начата", "Not started")
        }
    }

    pub fn mark_opened(&mut self) {
        self.opened_at = Some(now_ts());
        if self.progress >= 0.995 {
            self.finished = true;
            self.progress = 1.0;
        }
    }
}

fn canonical_or_original(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn stable_id(path: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.to_string_lossy().hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontChoice {
    #[default]
    Serif,
    Sans,
    Mono,
}

impl FontChoice {
    pub fn family(self) -> &'static str {
        match self {
            FontChoice::Serif => SERIF,
            FontChoice::Sans => SANS,
            FontChoice::Mono => MONO,
        }
    }
}

pub const MIN_CODE_FONT_SIZE: f32 = 9.0;
pub const MAX_CODE_FONT_SIZE: f32 = 36.0;

/// Page presentation for fixed-layout documents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpreadMode {
    /// One page at a time.
    #[default]
    Single,
    /// Two pages per spread, even page on the left and odd page on the right.
    EvenOdd,
    /// Two pages per spread, odd page on the left and even page on the right.
    OddEven,
}

impl SpreadMode {
    pub const ALL: [SpreadMode; 3] = [SpreadMode::Single, SpreadMode::EvenOdd, SpreadMode::OddEven];

    pub fn two_page(self) -> bool {
        !matches!(self, SpreadMode::Single)
    }

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            SpreadMode::Single => lang.pick("Одна страница", "Single page"),
            SpreadMode::EvenOdd => lang.pick("Чет-нечет", "Even-odd"),
            SpreadMode::OddEven => lang.pick("Нечет-чет", "Odd-even"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReaderSettings {
    pub theme: ThemeKind,
    pub font_size: f32,
    pub line_height: f32,
    pub font: FontChoice,
    pub text_width: f32,
    pub justify: bool,
    #[serde(default)]
    pub continuous: bool,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub accent: AccentColor,
    #[serde(default = "default_code_font_size")]
    pub code_font_size: f32,
}

/// Default interface scale.
pub fn default_ui_scale() -> f32 {
    1.0
}

/// Default monospace font size for source-code documents.
pub fn default_code_font_size() -> f32 {
    14.0
}

impl Default for ReaderSettings {
    fn default() -> Self {
        Self {
            theme: ThemeKind::Light,
            font_size: 19.0,
            line_height: 1.68,
            font: FontChoice::Serif,
            text_width: 720.0,
            justify: false,
            continuous: false,
            language: Language::Ru,
            ui_scale: default_ui_scale(),
            accent: AccentColor::default(),
            code_font_size: default_code_font_size(),
        }
    }
}

impl ReaderSettings {
    pub fn font_family(&self) -> &'static str {
        self.font.family()
    }

    pub fn line_px(&self) -> f32 {
        self.font_size * self.line_height
    }

    pub fn increase_font(&mut self) {
        self.font_size = (self.font_size + 1.0).clamp(14.0, 34.0);
    }

    pub fn decrease_font(&mut self) {
        self.font_size = (self.font_size - 1.0).clamp(14.0, 34.0);
    }

    pub fn increase_code_font(&mut self) {
        self.code_font_size =
            (self.code_font_size + 1.0).clamp(MIN_CODE_FONT_SIZE, MAX_CODE_FONT_SIZE);
    }

    pub fn decrease_code_font(&mut self) {
        self.code_font_size =
            (self.code_font_size - 1.0).clamp(MIN_CODE_FONT_SIZE, MAX_CODE_FONT_SIZE);
    }

    pub fn reset_code_font(&mut self) {
        self.code_font_size = default_code_font_size();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortMode {
    #[default]
    Recent,
    Added,
    Title,
    Author,
}

impl SortMode {
    pub const ALL: [SortMode; 4] = [
        SortMode::Recent,
        SortMode::Added,
        SortMode::Title,
        SortMode::Author,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            SortMode::Recent => lang.pick("Недавние", "Recent"),
            SortMode::Added => lang.pick("По добавлению", "Date added"),
            SortMode::Title => lang.pick("По названию", "Title"),
            SortMode::Author => lang.pick("По автору", "Author"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub books: Vec<Book>,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub settings: ReaderSettings,
    #[serde(default)]
    pub sort: SortMode,
    #[serde(default)]
    pub view: ViewMode,
    #[serde(default)]
    pub sidebar_hidden: bool,
}

pub fn add_folder_root(folders: &mut Vec<PathBuf>, folder: &Path) -> bool {
    let canonical = canonical_or_original(folder);
    if folders.iter().any(|existing| existing == &canonical) {
        return false;
    }
    folders.push(canonical);
    true
}

pub fn remove_folder_books(books: &mut Vec<Book>, folder: &Path) -> usize {
    let before = books.len();
    books.retain(|book| !(book.path.starts_with(folder) && !book.is_reading()));
    before - books.len()
}

pub fn data_root() -> PathBuf {
    static ROOT: LazyLock<PathBuf> = LazyLock::new(resolve_data_root);
    ROOT.clone()
}

fn resolve_data_root() -> PathBuf {
    if let Ok(dir) = std::env::var("IRIS_DATA_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join(".iris");
        if local.is_dir() || cwd.join("Cargo.toml").is_file() {
            return local;
        }
    }
    default_user_data_dir().unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".iris")
    })
}

fn default_user_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .filter(|s| !s.is_empty())
        {
            return Some(PathBuf::from(dir).join("Iris"));
        }
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            return Some(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Iris"),
            );
        }
        return None;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(xdg).join("iris"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("iris"),
            );
        }
        None
    }
}

pub fn ensure_dirs() -> std::io::Result<()> {
    let root = data_root();
    fs::create_dir_all(root.join("cache/covers"))?;
    fs::create_dir_all(root.join("cache/pages"))?;
    fs::create_dir_all(root.join("cache/media"))?;
    Ok(())
}

pub fn library_path() -> PathBuf {
    data_root().join("library.json")
}

pub fn load_library() -> Library {
    let path = library_path();
    let Ok(bytes) = fs::read(&path) else {
        return Library::default();
    };
    match serde_json::from_slice::<Library>(&bytes) {
        Ok(library) => library,
        Err(_) => {
            let backup = data_root().join(format!("library.broken.{}.json", now_ts()));
            let _ = fs::rename(&path, backup);
            Library::default()
        }
    }
}

pub fn save_library(library: &Library) -> std::io::Result<()> {
    ensure_dirs()?;
    let path = library_path();
    static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".library.{}.{}.tmp",
        std::process::id(),
        SAVE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let file = fs::File::create(&tmp)?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, library).map_err(std::io::Error::other)?;
        writer.flush()?;
        drop(writer);
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn import_paths(existing: &mut Vec<Book>, paths: &[PathBuf]) -> ImportReport {
    let mut report = ImportReport::default();
    let mut known: std::collections::HashSet<PathBuf> =
        existing.iter().map(|book| book.path.clone()).collect();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let format = Format::from_path(path);
        if format == Format::Unknown && !looks_like_text(path) {
            report.skipped += 1;
            continue;
        }
        let canonical = canonical_or_original(path);
        if !known.insert(canonical.clone()) {
            report.duplicates += 1;
            continue;
        }
        existing.push(Book::new(&canonical));
        report.added += 1;
    }
    report
}

#[derive(Default, Debug)]
pub struct ImportReport {
    pub added: usize,
    pub duplicates: usize,
    pub skipped: usize,
}

pub fn looks_like_text(path: &Path) -> bool {
    const SAMPLE_LEN: u64 = 8192;
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut sample = Vec::with_capacity(SAMPLE_LEN as usize);
    if file.take(SAMPLE_LEN).read_to_end(&mut sample).is_err() {
        return false;
    }
    if sample.contains(&0) {
        return false;
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(&sample, false);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let (text, _, _) = encoding.decode(&sample);
    let mut total = 0usize;
    let mut control = 0usize;
    for ch in text.chars() {
        total += 1;
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            control += 1;
        }
    }
    control * 20 < total.max(1)
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".iris",
    "node_modules",
    "target",
    "dist",
    "build",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
    ".idea",
    ".vscode",
];

pub fn scan_folder(root: &Path, limit: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    scan_folder_inner(root, limit, &mut files, 0);
    files.sort();
    files
}

fn scan_folder_inner(root: &Path, limit: usize, out: &mut Vec<PathBuf>, depth: usize) {
    if out.len() >= limit || depth > 12 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if SKIP_DIRS.contains(&name.to_lowercase().as_str()) {
                continue;
            }
            scan_folder_inner(&path, limit, out, depth + 1);
        } else if meta.is_file() {
            let format = Format::from_path(&path);
            if format != Format::Unknown || looks_like_text(&path) {
                out.push(path);
            }
        }
    }
}

pub fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} МБ", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} КБ", bytes / 1024)
    } else {
        format!("{bytes} Б")
    }
}

fn human_size_lang(lang: Language, bytes: u64) -> String {
    match lang {
        Language::Ru => human_size(bytes),
        Language::En => {
            if bytes >= 1024 * 1024 {
                format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
            } else if bytes >= 1024 {
                format!("{} KB", bytes / 1024)
            } else {
                format!("{bytes} B")
            }
        }
    }
}

/// Human-readable file size in the selected language.
pub fn human_size_for(bytes: u64, lang: Language) -> String {
    human_size_lang(lang, bytes)
}

pub fn relative_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let delta = (now_ts() - ts).max(0);
    match delta {
        0..=59 => "только что".to_string(),
        60..=3599 => format!("{} мин назад", delta / 60),
        3600..=86399 => {
            let hours = delta / 3600;
            if hours == 1 {
                "час назад".to_string()
            } else {
                format!("{hours} ч назад")
            }
        }
        86400..=172799 => "вчера".to_string(),
        172800..=604799 => format!("{} дн назад", delta / 86400),
        _ => {
            let days = delta / 86400;
            if days < 30 {
                format!("{days} дн назад")
            } else if days < 365 {
                format!("{} мес назад", days / 30)
            } else {
                format!("{} г назад", days / 365)
            }
        }
    }
}

pub fn relative_time_for(ts: i64, lang: Language) -> String {
    if ts <= 0 {
        return String::new();
    }
    let delta = (now_ts() - ts).max(0);
    match lang {
        Language::Ru => relative_time(ts),
        Language::En => match delta {
            0..=59 => "just now".to_string(),
            60..=3599 => format!("{} min ago", delta / 60),
            3600..=86399 => {
                let hours = delta / 3600;
                if hours == 1 {
                    "1 hour ago".to_string()
                } else {
                    format!("{hours} hours ago")
                }
            }
            86400..=172799 => "yesterday".to_string(),
            172800..=604799 => format!("{} days ago", delta / 86400),
            _ => {
                let days = delta / 86400;
                if days < 30 {
                    format!("{days} days ago")
                } else if days < 365 {
                    let months = (days / 30).max(1);
                    if months == 1 {
                        "1 month ago".to_string()
                    } else {
                        format!("{months} months ago")
                    }
                } else {
                    let years = (days / 365).max(1);
                    if years == 1 {
                        "1 year ago".to_string()
                    } else {
                        format!("{years} years ago")
                    }
                }
            }
        },
    }
}

pub fn accent_for(title: &str) -> u32 {
    const PALETTES: [u32; 8] = [
        0x2D6A5F, 0x7B5A3D, 0x4A5E7F, 0x7A4A5C, 0x5E6B3D, 0x8A5A2B, 0x3F6A78, 0x6B4E7A,
    ];
    let mut hasher = DefaultHasher::new();
    title.hash(&mut hasher);
    PALETTES[(hasher.finish() as usize) % PALETTES.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_settings_roundtrip_preserves_new_fields() {
        let accent = AccentColor::parse("#783CB4").unwrap();
        let mut settings = ReaderSettings {
            language: Language::En,
            ui_scale: 1.25,
            accent,
            code_font_size: 18.0,
            ..ReaderSettings::default()
        };
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: ReaderSettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.language, Language::En);
        assert!((decoded.ui_scale - 1.25).abs() < f32::EPSILON);
        assert_eq!(decoded.accent, accent);
        assert!((decoded.code_font_size - 18.0).abs() < f32::EPSILON);

        settings.increase_code_font();
        assert!((settings.code_font_size - 19.0).abs() < f32::EPSILON);
        settings.decrease_code_font();
        settings.decrease_code_font();
        assert!((settings.code_font_size - 17.0).abs() < f32::EPSILON);
        settings.reset_code_font();
        assert!((settings.code_font_size - default_code_font_size()).abs() < f32::EPSILON);
    }

    #[test]
    fn book_spread_roundtrips_and_legacy_books_default_single() {
        let mut book = Book::new(Path::new("/tmp/iris-spread-test.pdf"));
        assert_eq!(book.spread, SpreadMode::Single);
        book.spread = SpreadMode::OddEven;
        let encoded = serde_json::to_string(&book).unwrap();
        let decoded: Book = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.spread, SpreadMode::OddEven);

        let mut legacy = serde_json::to_value(&book).unwrap();
        legacy.as_object_mut().unwrap().remove("spread");
        let decoded: Book = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.spread, SpreadMode::Single);
    }

    #[test]
    fn library_sidebar_hidden_defaults_false_and_roundtrips() {
        let legacy: Library = serde_json::from_str("{}").unwrap();
        assert!(!legacy.sidebar_hidden);

        let library = Library {
            sidebar_hidden: true,
            ..Library::default()
        };
        let encoded = serde_json::to_string(&library).unwrap();
        let decoded: Library = serde_json::from_str(&encoded).unwrap();
        assert!(decoded.sidebar_hidden);
        assert!(decoded.folders.is_empty());
    }

    #[test]
    fn remove_folder_books_keeps_reading_and_outside_books() {
        let mut books = vec![
            Book::new(Path::new("/tmp/lib/folder/a.pdf")),
            Book::new(Path::new("/tmp/lib/folder/sub/b.txt")),
            Book::new(Path::new("/tmp/lib/other/c.txt")),
        ];
        books[1].progress = 0.5;
        books[1].finished = false;
        let removed = remove_folder_books(&mut books, Path::new("/tmp/lib/folder"));
        assert_eq!(removed, 1);
        let paths: Vec<PathBuf> = books.iter().map(|book| book.path.clone()).collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/tmp/lib/folder/sub/b.txt"),
                PathBuf::from("/tmp/lib/other/c.txt"),
            ]
        );
    }

    #[test]
    fn library_folders_roundtrip_and_deduplicate() {
        let mut folders = Vec::new();
        assert!(add_folder_root(&mut folders, Path::new("/tmp/books_root")));
        assert!(!add_folder_root(&mut folders, Path::new("/tmp/books_root")));
        assert!(add_folder_root(&mut folders, Path::new("/tmp/other_root")));
        assert_eq!(folders.len(), 2);

        let library = Library {
            folders: folders.clone(),
            ..Library::default()
        };
        let encoded = serde_json::to_string(&library).unwrap();
        let decoded: Library = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.folders, folders);
    }

    #[test]
    fn human_size_formats_both_languages() {
        assert_eq!(human_size(512), "512 Б");
        assert_eq!(human_size_for(1024, Language::Ru), "1 КБ");
        assert_eq!(human_size_for(1024 * 1024, Language::En), "1.0 MB");
    }
}
