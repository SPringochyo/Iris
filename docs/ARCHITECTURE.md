# Архитектура Iris

Документ описывает, как устроено приложение, где проходят границы модулей и
какие инварианты нужно сохранять при доработке. Пользовательская документация
и инструкции запуска находятся в корневом `README.md`.

## 1. Карта модулей

```text
src/
├── main.rs                 точка входа GPUI
├── app.rs                  IrisApp, ReaderState, навигация, импорт, prefetch
├── model.rs                библиотека, книги, настройки, прогресс
├── search.rs               поиск по тексту и регулярным выражениям (см. REGEX_SEARCH.md)
├── i18n.rs                 русские/английские строки интерфейса
├── theme.rs                палитры и роли Material 3
├── text_field.rs           однострочное поле ввода на GPUI
├── doc/
│   ├── mod.rs              Document / Flow / Fixed / Sheets, PageWord
│   ├── pdf.rs              Poppler: pdfinfo, pdftotext, pdftoppm
│   ├── djvu.rs             djvu-rs: страницы и текстовые зоны
│   ├── office.rs           DOCX/PPTX → PDF через LibreOffice; XLSX напрямую
│   ├── markdown.rs         Markdown → Flow
│   ├── plain.rs            TXT/исходный код → Flow
│   ├── syntax.rs           подсветка syntect
│   ├── text.rs             определение кодировок
│   └── xml.rs              минимальное XML-дерево для OOXML
└── ui/
    ├── mod.rs              общие кнопки, значки, обложки, компоненты
    ├── md3.rs              токены форм/состояний Material 3
    ├── library.rs          библиотека, авторы, форматы, меню книги
    ├── reader.rs           читалка и панели
    ├── scrollbar.rs        вертикальный и горизонтальный скроллбары
    ├── text.rs             rich text, код, таблицы, изображения, выделение
    ├── settings.rs         глобальные настройки
    └── icons.rs            встроенные SVG
```

`IrisApp` — единственный владелец состояния приложения. Представления получают
ссылку на него и отправляют действия через `cx.listener`, не храня собственных
копий библиотеки.

## 2. Поток экранов и состояние

`IrisApp` содержит:

- `library: Library` — книги, закладки, настройки, сортировка/вид.
- `screen: Screen` — `Library` или `Reader`.
- `reader: Option<ReaderState>` — открытый документ и всё состояние чтения.
- поисковые `TextField`, `library_scroll`, очередь импорта, toast и фоновые
  задачи (обложки, метаданные, страницы).

Открытие книги:

1. `open_book` запускает `doc::parse_document` в background executor.
2. Парсер возвращает `Document`; для DOCX/PPTX это может быть PDF-backed
   `Content::Fixed`, для PDF/DjVu — нативный `Fixed`, для XLSX — `Sheets`,
   для Markdown/TXT/кода — `Flow`.
3. Создаётся `ReaderState`, прогресс книги помечается как открытый, запускаются
   рендер текущей страницы, загрузка word boxes и prefetch соседних страниц.
4. `back_to_library` синхронизирует прогресс, очищает reader и сохраняет
   библиотеку.

Маршрутизация чтения выполняется по `Content`, а не по `Document::format`.
Это важно, потому что DOCX/PPTX после конвертации имеют формат исходника, но
ведут себя как PDF.

## 3. Документы и кэш

### PDF

`doc/pdf.rs` использует системные утилиты Poppler:

- `pdfinfo` — заголовок, автор, число страниц, размер страницы;
- `pdftotext` с `-tsv` — поисковый текст и координаты слов;
- `pdftoppm` — PNG страницы в нужном DPI.

Страницы кэшируются в:

```text
.iris/cache/pages/<stable_id(path)>/pdf-<page>-<dpi>.png
```

Word boxes нормализованы в `0..1` по ширине/высоте страницы, поэтому остаются
корректными при любом масштабе отображения.

### DjVu

`doc/djvu.rs` использует `djvu-rs`; страница рендерится в RGBA и сохраняется в
`djvu-<page>-<width>.png`. Текстовая зона (`TextLayer`/`TextZone`) обходится
рекурсивно, координаты Word-зон нормализуются так же, как в PDF.

### DOCX и PPTX

DOCX/PPTX конвертируются один раз в PDF через headless LibreOffice:

```text
.iris/cache/office/<stable_id(source)>-<mtime>-<size>.pdf
```

Это даёт настоящую вёрстку страниц, стили, изображения/таблицы (DOCX) и
реальные слайды (PPTX). Конвертация выполняется в фоне с отдельным профилем
LibreOffice и таймаутом 90 секунд. Кэш инвалидируется по mtime/size источника.
Если LibreOffice отсутствует или конвертация не удалась, используются прежние
OOXML-flow/текстовые слайды как graceful fallback.

XLSX разбирается напрямую: до 50 листов, 4000 строк и 80 колонок на лист.

## 4. Fixed-страницы: рендер, масштаб, центрирование

`FixedDoc.source: Option<PathBuf>` указывает на PDF, из которого берутся
страницы и word boxes. `None` означает исходный PDF/DjVu.

`ReaderState` хранит:

- `page`, `zoom`, `page_scroll`;
- `page_image`, `image_error`;
- `page_words`, `page_words_page`, `page_words_in_flight`;
- `page_selection`, `page_selecting`;
- `wheel_accum`.

`render_page_image` вычисляет:

```text
avail_w / avail_h   доступное место с учётом scaled header/footer
fit_w / fit_h       страница при zoom = 1
page_w / page_h     fit * zoom
frame_w / frame_h   max(avail, page + padding)
```

Рамка всегда не меньше viewport и центрирует страницу. При zoom > 1 контейнер
прокручивается, а `center_page_scroll` выставляет offset в половину
`page_scroll.max_offset()`; это убирает прилипание к левому/верхнему краю.

Разделение масштабов:

- `ui_scale` применяется к chrome через `ui::metrics::px`;
- содержимое документа рендерится через локальный `px` внутри
  `DocumentPixelScope`, который не масштабируется интерфейсом;
- `reader.zoom` меняется только `Ctrl+wheel` и не записывается в `ui_scale`.

## 5. Выделение текста

### PDF/DjVu/DOCX/PPTX (fixed)

`doc::load_page_words` возвращает `Vec<PageWord>` с нормализованными
прямоугольниками. `ReaderState::ensure_page_words` загружает их в фоне.

На странице:

- `begin_page_selection` находит слово по координатам указателя;
- `update_page_selection` расширяет диапазон;
- `finish_page_selection` завершает drag;
- выделенные слова рисуются полупрозрачными прямоугольниками поверх страницы;
- `copy_page_selection` склеивает слова с пробелами и переводами строк;
- `Ctrl+C` копирует, `Ctrl+A` выделяет страницу, `Esc` снимает выделение.

Выделение фиксированной страницы живёт в пределах одной страницы и
очищается при переходе.

### Flow (Markdown/TXT/код и fallback DOCX/PPTX)

`ReaderState.flow_blocks` — `BTreeMap<FlowKey, String>` в порядке чтения.
`FlowSelection` хранит `anchor`/`focus` с байтовыми смещениями.

`ui/text.rs::selectable_rich_text` оборачивает `InteractiveText`:

- hover сообщает индекс символа;
- `capture_any_mouse_down` ставит якорь;
- hover во время drag расширяет focus;
- `mouse_up` завершает drag;
- `Selected`-диапазон передаётся в `RichStyle::with_selection`, который
  перекрашивает `TextRun::background_color` в цвет `Palette::selection`;
- `copy_flow_selection` собирает блоки между anchor/focus.

Code block использует тот же виджет через `CodeSelection`.

### XLSX

`SheetSelection` хранит якорь и focus в координатах `(row, col)`. Ячейки
получают обработчики mouse down/move/up; выбранный прямоугольник
подсвечивается. `Ctrl+C` копирует диапазон как TSV.

## 6. Режимы фиксированных страниц

`ReaderSettings::continuous` включает режим «Лента»: все страницы PDF/DjVu/
DOCX/PPTX идут вертикальным списком, подобно PDF в Firefox. В этом режиме
`fixed-scroll` использует `reader.scroll`, а `sync_continuous_page` пересчитывает
текущую страницу по вертикальному offset, обновляет прогресс и ставит в очередь
соседние page images. Кэшированные страницы показываются сразу, остальные —
плейсхолдерами до фоновой загрузки. Переключатель «Лента/Страницы» находится в
нижней панели; значение сохраняется в настройках. В режиме «Страницы»
используется постраничный `page_scroll` и центрирование.

`Book::spread` / `ReaderState::spread` (`SpreadMode::Single | EvenOdd | OddEven`)
включает двухстраничный разворот для `Content::Fixed` (включая слайд-фолбэк) и
хранится отдельно для каждого документа; переключается через панель
`ReaderPanel::Settings` (кнопка настроек в шапке читалки), в глобальных
настройках приложения этого параметра нет. В режиме презентации всегда
используется одна страница. Пары страниц и навигация считаются helper-функциями
`spread_pages`/`spread_step_page`: `EvenOdd` — чётная слева, нечётная справа
(первая страница одна на правой половине), `OddEven` — нечётная слева, чётная
справа. `render_page_image` рисует разворот в `page_scroll`, а
`render_fixed_continuous` — строки разворотов в `reader.scroll` с тем же
виртуализированным окном по строкам. `ensure_page_image` считает ключи обеих
видимых страниц, а `fixed_target_pages` загружает word boxes/links для всего
разворота. Выделение текста работает на обеих страницах и копирует диапазон
через существующий `PageSelection`.

Markdown/TXT/код и XLSX уже по своей природе непрерывны; колесо для них
прокручивает содержимое плавно, без перехода на полный экран.

Строки двухстраничной ленты используют `step = page_h + gap_y` по индексу
разворота; `reconcile_layout_after_resize`/`sync_continuous_page` переводят
offset в номер разворота, чтобы не расходиться со spacer-ами виртуализации.
В двухстраничном режиме страницы рендерятся в точном физическом размере (без
2× supersampling), а L1-кэш расширяется до 8 страниц / 64 МиБ и prefetch
охватывает соседние развороты (`page_within_prefetch_window`), чтобы видимые
страницы разворота не оставались подменами L2-превью. В одностраничном режиме
сохраняются прежние лимиты 5 страниц / 40 МиБ и 2× supersampling.

## 7. Навигация колесом и prefetch

`on_reader_wheel` вызывается из scroll-контейнеров:

- fixed: wheel — следующая/предыдущая страница (порог 24 px, Shift — панорама
  увеличенной страницы);
- flow: `Ctrl+wheel` меняет размер шрифта, обычный wheel оставляет нативный
  плавный скролл;
- XLSX: обычный wheel прокручивает строки и переключает лист на границе;
  `Ctrl+wheel` масштабирует ячейки;
- `Ctrl+wheel` на fixed меняет `reader.zoom` и перерисовывает страницу.

Prefetch:

- `page_jobs: HashSet<(book_id, PageKey)>` — уникальные задачи;
- `page_queue: VecDeque<PageJob>` — очередь;
- PDF/office: до двух параллельных задач, DjVu: одна;
- после загрузки текущей страницы prefetch ставит в очередь `page+1`, `page+2`,
  `page-1`;
- результаты всегда попадают в дисковый кэш; `page_image` обновляется только
  для текущей страницы;
- навигация на соседнюю страницу использует готовый PNG без видимой загрузки.

## 8. UI-система и настройки

`theme.rs` содержит роли `Palette` и три нейтральные темы; акцент задаёт
primary/container/selection. `ui/md3.rs` содержит форму/высоту/state-layer
токены. Компоненты (`action_button`, `icon_button`, `format_badge`, `kv_chip`,
FAB, навигационные строки, карточки, диалоги) используют полные скругления,
surface-роли и state layers.

Глобальные настройки (`Ctrl+,`):

- язык `RU/EN` (`i18n::set_lang`, строки читаются через `tr`/`current()`);
- масштаб интерфейса (`ui::metrics::set_scale`);
- акцент (`AccentColor`);
- тема (`ThemeKind`).

Язык документа не переводится; локализуется только chrome. Поисковые поля
получают новые placeholder при смене языка.

## 9. Добавление нового формата

1. Добавить вариант в `model::Format` и расширение в `Format::from_path`.
2. Реализовать загрузку в `doc/`, вернуть один из `Content`:
   - `Flow` — перетекаемый текст;
   - `Fixed` — страницы и, если возможно, `source`/word boxes;
   - `Sheets` — таблицы.
3. Обновить `BookProbe`, `parse_document`, `search_text`.
4. Для нового fixed-источника реализовать `page_words` и, при необходимости,
   обновить `FixedDoc.source`.
5. Добавить тесты парсеров и проверить `cargo test`, `cargo doc --no-deps`,
   ручной smoke-test выбора/зума/колеса.
