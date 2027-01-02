//! Helpers to draw images on a test screen and to drive a session.

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use europa_core::{
    Cell, CellExecState, CellPixels, Discovery, ImageSlot, IopubMsg, KernelEvent, KernelStatus,
    MsgId, Notebook, Output, ProcessExit, PythonSource, RenderOptions, RenderedCell, ReplyStatus,
    SourceLanguage,
};
use image::DynamicImage;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::layout::Size;
use ratatui::Terminal;
use ratatui_image::errors::Errors;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;

use crate::image_protocol::ColorDepth;
use crate::image_view::{Encoder, ImageRenderer, RatatuiEncoder};
use crate::notebook_file::Baseline;
use crate::session::{self, CellPainter, Effect, Msg, Phase, Question, Session, Then, Work};
use crate::viewer_view::Screen;

/// A PNG whose color follows from the coordinates.
pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([
            (x * 3 % 256) as u8,
            (y * 5 % 256) as u8,
            ((x + y) % 256) as u8,
        ])
    });
    encode(image, image::ImageFormat::Png)
}

/// A PNG all of whose pixels are fully transparent.
pub(crate) fn png_transparent(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 0]));
    encode(image, image::ImageFormat::Png)
}

/// A JPEG of one color, which the encoder reproduces to within a few levels
/// whatever the size.
pub(crate) fn jpeg_solid(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([216, 40, 40]));
    encode(image, image::ImageFormat::Jpeg)
}

fn encode(image: impl Into<image::DynamicImage>, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    image
        .into()
        .write_to(&mut std::io::Cursor::new(&mut bytes), format)
        .expect("encodes");
    bytes
}

/// A display data output holding the image `bytes` under `mime`, with the
/// metadata `metadata` as a JSON object for that type.
pub(crate) fn image_output_with(mime: &str, bytes: &[u8], metadata: &str) -> Output {
    let data = base64_simd::STANDARD.encode_to_string(bytes);
    let json = format!(
        r#"{{"nbformat":4,"nbformat_minor":5,"metadata":{{}},"cells":[{{"cell_type":"code","id":"c1","metadata":{{}},"source":"","outputs":[{{"output_type":"display_data","data":{{"{mime}":"{data}"}},"metadata":{{"{mime}":{metadata}}}}}],"execution_count":null}}]}}"#
    );
    let notebook = europa_core::parse(json.as_bytes()).expect("fixture notebook loads");
    let Some(Cell::Code(code)) = notebook.cells.first() else {
        panic!("no code cell");
    };
    code.outputs[0].clone()
}

/// A display data output holding the PNG `bytes`.
pub(crate) fn png_output(bytes: &[u8]) -> Output {
    image_output_with("image/png", bytes, "{}")
}

/// A display data output holding the JPEG `bytes`.
pub(crate) fn jpeg_output(bytes: &[u8]) -> Output {
    image_output_with("image/jpeg", bytes, "{}")
}

/// A renderer for `protocol` that works on cells of 10 by 20 pixels.
pub(crate) fn renderer(protocol: ProtocolType, depth: ColorDepth, limit: usize) -> ImageRenderer {
    ImageRenderer::with_parts(
        protocol,
        CellPixels::DEFAULT,
        depth,
        limit,
        Box::new(RatatuiEncoder),
    )
}

/// Renders the outputs the way the application does, handing the pixels to
/// the renderer.
pub(crate) fn render(
    renderer: &mut ImageRenderer,
    outputs: &[Output],
    width: u16,
    max_lines: usize,
) -> RenderedCell {
    let options = RenderOptions {
        max_output_lines: NonZeroUsize::new(max_lines).expect("non-zero"),
        cell_pixels: renderer.cell_pixels(),
        ..RenderOptions::new(NonZeroU16::new(width).expect("non-zero"))
    };
    europa_render::render_outputs_with_images(outputs, &options, &mut |source, image| {
        renderer.insert(source, image);
    })
}

/// The slot of the first image of the outputs, rendered at the width 80.
pub(crate) fn first_slot(renderer: &mut ImageRenderer, outputs: &[Output]) -> ImageSlot {
    let cell = render(renderer, outputs, 80, 200);
    cell.images[0]
}

/// Draws the slot on a screen of `screen` columns and lines that is marked
/// with `x` everywhere, and returns the frame that was completed.
///
/// The buffer of the completed frame is taken instead of the one of the
/// backend, because the latter has left out the cells that were skipped.
pub(crate) fn draw_frame(
    renderer: &mut ImageRenderer,
    outputs: &[Output],
    slot: &ImageSlot,
    area: Rect,
    top: i32,
    screen: (u16, u16),
) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(screen.0, screen.1)).expect("terminal");
    let frame = terminal
        .draw(|frame| {
            for cell in &mut frame.buffer_mut().content {
                cell.set_symbol("x");
            }
            renderer.draw(frame.buffer_mut(), area, outputs, slot, top);
        })
        .expect("draws");
    frame.buffer.clone()
}

/// The debug text of a buffer, without the underline color that building the
/// whole workspace adds to every cell.
pub(crate) fn describe(buffer: &Buffer) -> String {
    format!("{buffer:?}").replace(", underline: Reset", "")
}

/// A PNG of one color, so that images of one size can still differ.
pub(crate) fn png_solid(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb(color));
    encode(image, image::ImageFormat::Png)
}

/// A stdout output with `text`.
pub(crate) fn stdout(text: &str) -> Output {
    Output::new_stream("stdout", text)
}

/// What the cells of a frame hold, as one character each, for comparing and
/// for snapshots of the protocols whose data is long and not the same twice.
///
/// `I` is a cell with the data of iTerm2, `K` one with a Kitty placeholder,
/// `S` one with Sixel data, `-` a cell that is skipped, `x` the mark and `.`
/// anything else, tested in that order, because the wrapper of tmux can
/// surround the data of iTerm2 with an escape that Sixel data starts with.
/// The count of Sixel bands, and the row of the first column of each line of
/// Kitty placeholders, follow the lines, because the ids and the data are
/// different every time.
pub(crate) fn describe_protocol_frame(buffer: &Buffer) -> String {
    use ratatui::buffer::CellDiffOption;

    const PLACEHOLDER: char = '\u{10EEEE}';
    let area = buffer.area;
    let mut text = String::new();
    let mut bands = Vec::new();
    let mut rows = Vec::new();
    for y in area.top()..area.bottom() {
        let mut first_placeholder = None;
        for x in area.left()..area.right() {
            let cell = &buffer[(x, y)];
            let symbol = cell.symbol();
            text.push(if symbol.contains("]1337;File") {
                'I'
            } else if symbol.contains(PLACEHOLDER) {
                if first_placeholder.is_none() {
                    // The first cell of an image also carries the sequence that sends it,
                    // so the row is the character after the placeholder, not the second.
                    let mut chars = symbol.chars().skip_while(|c| *c != PLACEHOLDER);
                    first_placeholder = chars.nth(1).map(|row| row as u32);
                }
                'K'
            } else if symbol.contains("\u{1b}P") {
                bands.push(symbol.matches('-').count());
                'S'
            } else if cell.diff_option == CellDiffOption::Skip {
                '-'
            } else if symbol == "x" {
                'x'
            } else {
                '.'
            });
        }
        if let Some(row) = first_placeholder {
            rows.push(format!("{row:X}"));
        }
        text.push('\n');
    }
    if !bands.is_empty() {
        text.push_str(&format!("sixel bands {bands:?}\n"));
    }
    if !rows.is_empty() {
        text.push_str(&format!("kitty rows {}\n", rows.join(" ")));
    }
    text
}

/// An encoder that never succeeds.
pub(crate) struct FailingEncoder;

impl Encoder for FailingEncoder {
    fn encode(&self, _: &Picker, _: DynamicImage, _: Size) -> Result<SlicedProtocol, Errors> {
        Err(Errors::NoFontSize)
    }
}

/// An encoder that only succeeds for half-blocks, like a protocol that
/// cannot be encoded on this machine.
pub(crate) struct HalfblockOnly;

impl Encoder for HalfblockOnly {
    fn encode(
        &self,
        picker: &Picker,
        image: DynamicImage,
        size: Size,
    ) -> Result<SlicedProtocol, Errors> {
        if picker.protocol_type() == ProtocolType::Halfblocks {
            RatatuiEncoder.encode(picker, image, size)
        } else {
            Err(Errors::NoFontSize)
        }
    }
}

/// An encoder that fails for slots of one width, and encodes the others.
pub(crate) struct FailsForColumns(pub(crate) u16);

impl Encoder for FailsForColumns {
    fn encode(
        &self,
        picker: &Picker,
        image: DynamicImage,
        size: Size,
    ) -> Result<SlicedProtocol, Errors> {
        if size.width == self.0 {
            Err(Errors::NoFontSize)
        } else {
            RatatuiEncoder.encode(picker, image, size)
        }
    }
}

/// A renderer for `protocol` with an encoder of the test.
pub(crate) fn renderer_with(protocol: ProtocolType, encoder: Box<dyn Encoder>) -> ImageRenderer {
    ImageRenderer::with_parts(
        protocol,
        CellPixels::DEFAULT,
        ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
        encoder,
    )
}

/// A code cell as JSON with `source`, `execution_count` and `outputs`.
pub(crate) fn code_cell(source: &str, execution_count: Option<i64>, outputs: &[String]) -> String {
    let source_json = json_string(source);
    let count = match execution_count {
        Some(n) => n.to_string(),
        None => "null".to_owned(),
    };
    format!(
        r#"{{"cell_type":"code","metadata":{{}},"source":{source_json},"outputs":[{}],"execution_count":{count}}}"#,
        outputs.join(",")
    )
}

/// A Markdown cell as JSON with `source`.
pub(crate) fn markdown_cell(source: &str) -> String {
    let source_json = json_string(source);
    format!(r#"{{"cell_type":"markdown","metadata":{{}},"source":{source_json}}}"#)
}

/// A raw cell as JSON with `source`.
pub(crate) fn raw_cell(source: &str) -> String {
    let source_json = json_string(source);
    format!(r#"{{"cell_type":"raw","metadata":{{}},"source":{source_json}}}"#)
}

/// A cell of an unknown kind as JSON.
pub(crate) fn unknown_cell(cell_type: &str) -> String {
    let kind_json = json_string(cell_type);
    format!(r#"{{"cell_type":{kind_json},"metadata":{{}},"source":""}}"#)
}

/// A stream output as JSON.
pub(crate) fn stream(name: &str, text: &str) -> String {
    let name_json = json_string(name);
    let text_json = json_string(text);
    format!(r#"{{"output_type":"stream","name":{name_json},"text":{text_json}}}"#)
}

/// An error output as JSON.
pub(crate) fn error_output(ename: &str, evalue: &str) -> String {
    let ename_json = json_string(ename);
    let evalue_json = json_string(evalue);
    format!(
        r#"{{"output_type":"error","ename":{ename_json},"evalue":{evalue_json},"traceback":[]}}"#
    )
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A notebook made of the cell JSON fragments in `cells`.
pub(crate) fn notebook(cells: &[String]) -> Notebook {
    let text = format!(
        r#"{{"nbformat":4,"nbformat_minor":5,"metadata":{{}},"cells":[{}]}}"#,
        cells.join(",")
    );
    europa_core::parse(text.as_bytes()).expect("notebook loads")
}

/// A notebook where every cell holds 10 source lines and 20 stdout lines.
pub(crate) fn large_notebook(cells: usize) -> Notebook {
    let made: Vec<String> = (0..cells)
        .map(|_| {
            let source: String = (0..10).map(|n| format!("x = {n}\n")).collect();
            let out: String = (0..20).map(|n| format!("line {n}\n")).collect();
            code_cell(&source, Some(0), &[stream("stdout", &out)])
        })
        .collect();
    notebook(&made)
}

/// Records which cells were rendered, keeping pixels when asked.
pub(crate) struct RecordingRenderer<'a> {
    /// Notebook the cells are read from.
    pub(crate) notebook: &'a Notebook,
    /// How code source is highlighted.
    pub(crate) language: SourceLanguage,
    /// Indices rendered so far.
    pub(crate) calls: Vec<usize>,
    /// Keeps pixels when set.
    pub(crate) images: Option<ImageRenderer>,
    /// Execution states of the cells; the others are idle.
    pub(crate) states: BTreeMap<usize, CellExecState>,
}

impl crate::viewer::CellRenderer for RecordingRenderer<'_> {
    fn render(&mut self, index: usize, options: &RenderOptions) -> crate::viewer::Shown {
        self.calls.push(index);
        let language = self.language;
        let cell = &self.notebook.cells[index];
        let number = index + 1;
        let images = &mut self.images;
        let state = self
            .states
            .get(&index)
            .copied()
            .unwrap_or(CellExecState::Idle);
        let cell = crate::cell_display::cell_display(
            cell,
            number,
            language,
            state,
            options,
            &mut |source, image| {
                if let Some(kept) = images.as_mut() {
                    kept.insert(source, image);
                }
            },
        );
        crate::viewer::Shown { cell, state }
    }
}

impl RecordingRenderer<'_> {
    /// Recorded indices, emptied afterwards.
    pub(crate) fn take_calls(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.calls)
    }
}

/// Open `notebook` with `options` and a recorder without images.
pub(crate) fn open_with(
    notebook: &Notebook,
    columns: u16,
    rows: u16,
    options: RenderOptions,
) -> (crate::viewer::Viewer, RecordingRenderer<'_>) {
    open_with_images_opt(notebook, columns, rows, options, None)
}

/// Open `notebook` with `options`, giving the recorder `images`.
fn open_with_images_opt(
    notebook: &Notebook,
    columns: u16,
    rows: u16,
    options: RenderOptions,
    images: Option<ImageRenderer>,
) -> (crate::viewer::Viewer, RecordingRenderer<'_>) {
    let mut recorder = RecordingRenderer {
        notebook,
        language: notebook.source_language(),
        calls: Vec::new(),
        images,
        states: BTreeMap::new(),
    };
    let viewer = crate::viewer::Viewer::open(
        "test.ipynb".to_owned(),
        notebook.cells.len(),
        columns,
        rows,
        options,
        &mut recorder,
    );
    (viewer, recorder)
}

/// Open `notebook` for a dark background with default options.
pub(crate) fn open(
    notebook: &Notebook,
    columns: u16,
    rows: u16,
) -> (crate::viewer::Viewer, RecordingRenderer<'_>) {
    let width = NonZeroU16::new(columns.max(1)).expect("non-zero");
    open_with(notebook, columns, rows, RenderOptions::new(width))
}

/// What a frame of `viewer` is drawn from, the way the application builds it.
pub(crate) fn screen<'a>(viewer: &'a crate::viewer::Viewer, notebook: &'a Notebook) -> Screen<'a> {
    Screen {
        viewer,
        notebook,
        kernel: "no kernel",
        source: None,
        unsaved: false,
        notice: None,
        question: None,
        message: None,
    }
}

/// Draw `screen` and describe the frame after its position line.
pub(crate) fn frame_of(screen: &Screen<'_>, renderer: &mut ImageRenderer) -> String {
    let viewer = screen.viewer;
    let mut terminal =
        Terminal::new(TestBackend::new(viewer.columns, viewer.rows)).expect("terminal");
    terminal
        .draw(|frame| {
            crate::viewer_view::view(screen, frame.buffer_mut(), renderer);
        })
        .expect("draws");
    format!(
        "{:?}\n{}",
        viewer.position,
        describe(terminal.backend().buffer())
    )
}

/// Draw `viewer` and describe the frame after its position line.
pub(crate) fn frame_in(
    viewer: &crate::viewer::Viewer,
    notebook: &Notebook,
    renderer: &mut ImageRenderer,
) -> String {
    frame_of(&screen(viewer, notebook), renderer)
}

/// Draw `viewer` with a half-block renderer.
pub(crate) fn frame(viewer: &crate::viewer::Viewer, notebook: &Notebook) -> String {
    let mut renderer = ImageRenderer::with_parts(
        ProtocolType::Halfblocks,
        CellPixels::DEFAULT,
        ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
        Box::new(RatatuiEncoder),
    );
    frame_in(viewer, notebook, &mut renderer)
}

/// Open `notebook` with `images` kept by the recorder.
pub(crate) fn open_with_images(
    notebook: &Notebook,
    columns: u16,
    rows: u16,
    options: RenderOptions,
    images: ImageRenderer,
) -> (crate::viewer::Viewer, RecordingRenderer<'_>) {
    open_with_images_opt(notebook, columns, rows, options, Some(images))
}

/// An input key for `code` without modifiers.
pub(crate) fn key(code: ratatui::crossterm::event::KeyCode) -> crate::viewer::Input {
    use ratatui::crossterm::event::KeyModifiers;
    let event = ratatui::crossterm::event::KeyEvent::new(code, KeyModifiers::NONE);
    crate::viewer::Input::Key(crate::keymap::key_from(event).expect("mapped"))
}

/// A key event with `code` and `modifiers`.
pub(crate) fn key_with(
    code: ratatui::crossterm::event::KeyCode,
    modifiers: ratatui::crossterm::event::KeyModifiers,
) -> ratatui::crossterm::event::KeyEvent {
    ratatui::crossterm::event::KeyEvent::new(code, modifiers)
}

/// Draws cells as the application does, recording which ones it drew.
#[derive(Default)]
pub(crate) struct TestPainter {
    /// How the source of the cell drawn last was highlighted.
    pub(crate) language: Option<SourceLanguage>,
    /// Indices drawn so far.
    pub(crate) calls: Vec<usize>,
}

impl CellPainter for TestPainter {
    fn paint(
        &mut self,
        index: usize,
        cell: &Cell,
        language: SourceLanguage,
        state: CellExecState,
        options: &RenderOptions,
    ) -> RenderedCell {
        self.calls.push(index);
        self.language = Some(language);
        crate::cell_display::cell_display(cell, index + 1, language, state, options, &mut |_, _| {})
    }
}

impl TestPainter {
    /// Recorded indices, emptied afterwards.
    pub(crate) fn take_calls(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.calls)
    }
}

/// The notebook file as it was opened, for sessions without one.
pub(crate) fn base() -> Baseline {
    Baseline::of(b"as it was opened", SystemTime::UNIX_EPOCH)
}

/// Open `notebook` as the session of `/proj/nb/test.ipynb`.
pub(crate) fn session(notebook: Notebook, columns: u16, rows: u16) -> (Session, TestPainter) {
    let mut painter = TestPainter::default();
    let width = NonZeroU16::new(columns.max(1)).expect("non-zero");
    let session = Session::open(
        notebook,
        Path::new("/proj/nb/test.ipynb"),
        base(),
        columns,
        rows,
        RenderOptions::new(width),
        &mut painter,
    );
    (session, painter)
}

/// Apply `msg` to `session`, which has to keep what it promises.
pub(crate) fn update(session: &mut Session, msg: Msg, painter: &mut TestPainter) -> Vec<Effect> {
    let effects = session::update(session, msg, painter);
    assert_invariants(session);
    effects
}

/// Assert what the documentation of [`Session`] says holds between two
/// messages.
pub(crate) fn assert_invariants(session: &Session) {
    let phase = session.phase;
    let sending = session.sending;
    let runs = session.exec.running().is_some();
    let ready = phase == Phase::Ready && runs;
    let unsaved = session.exec.is_dirty();
    for (name, holds) in [
        (
            "question",
            match (session.question, session.work) {
                (None, work) => work != Some(Work::Reload),
                (Some(Question::Conflict { .. }), None) => true,
                (Some(Question::Quit), Some(Work::Reload)) => false,
                (Some(Question::Conflict { gone, .. }), Some(work)) => {
                    work == Work::Reload && !gone && !runs
                }
                (Some(Question::Quit), None) => unsaved,
                (Some(Question::Quit), Some(Work::Save { writes, then })) => {
                    then == Then::QuitIfClean && (writes || unsaved)
                }
            },
        ),
        (
            "python",
            session.python.is_some() || matches!(phase, Phase::Off | Phase::Finding),
        ),
        ("cells", !runs || !matches!(phase, Phase::Off | Phase::Dead)),
        ("sending", !sending || ready),
        ("interrupt_due", !session.interrupt_due || sending),
        ("interrupted", !session.interrupted || (ready && !sending)),
        ("silent", !session.silent || phase == Phase::Ready),
        (
            "held",
            session.held.is_empty() || sending || phase == Phase::Starting,
        ),
    ] {
        assert!(
            holds,
            "{name} breaks in {phase:?}, sending: {sending}, a cell runs: {runs}"
        );
    }
}

/// Press the key `code` in `session`.
pub(crate) fn press(
    session: &mut Session,
    painter: &mut TestPainter,
    code: KeyCode,
) -> Vec<Effect> {
    let event = KeyEvent::new(code, KeyModifiers::NONE);
    let key = crate::keymap::key_from(event).expect("mapped");
    update(session, Msg::Key(key), painter)
}

/// Press `Ctrl-C` in `session`.
pub(crate) fn ctrl_c(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    let event = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let key = crate::keymap::key_from(event).expect("mapped");
    update(session, Msg::Key(key), painter)
}

/// Press `c` twice in a row, as `ii` interrupts, returning what the second
/// press asks for.
pub(crate) fn press_twice(
    session: &mut Session,
    painter: &mut TestPainter,
    c: char,
) -> Vec<Effect> {
    assert_eq!(press(session, painter, KeyCode::Char(c)), []);
    press(session, painter, KeyCode::Char(c))
}

/// The search finds the Python of `/proj/.venv`.
pub(crate) fn found() -> Msg {
    Msg::Found(Ok(Discovery {
        python: PathBuf::from("/proj/.venv/bin/python"),
        source: PythonSource::DotVenv,
        skipped: Vec::new(),
    }))
}

/// The kernel started.
pub(crate) fn started() -> Msg {
    Msg::Started(Ok(()))
}

/// The send gave the message id `id`.
pub(crate) fn sent(id: &str) -> Msg {
    Msg::Sent(Ok(MsgId::new(id)))
}

/// The reply to the request `parent`.
pub(crate) fn reply(parent: &str, status: ReplyStatus) -> Msg {
    Msg::Kernel(KernelEvent::ExecuteReply {
        parent: MsgId::new(parent),
        status,
        execution_count: None,
    })
}

/// The kernel is idle again after the request `parent`.
pub(crate) fn idle(parent: &str) -> Msg {
    Msg::Kernel(KernelEvent::Status {
        parent: Some(MsgId::new(parent)),
        state: KernelStatus::Idle,
    })
}

/// Run the selected cell of a session without a kernel as far as its send,
/// returning the effects of the start.
pub(crate) fn until_execute(session: &mut Session, painter: &mut TestPainter) -> Vec<Effect> {
    assert_eq!(press(session, painter, KeyCode::Char('r')), [Effect::Find]);
    let _ = update(session, found(), painter);
    update(session, started(), painter)
}

/// A renderer that draws images with half-blocks.
pub(crate) fn halfblocks() -> ImageRenderer {
    renderer(
        ProtocolType::Halfblocks,
        ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
    )
}

/// The rows of a frame drawn from `screen`, the way a terminal shows them.
pub(crate) fn rows_of(screen: &Screen<'_>) -> Vec<String> {
    rows_with(screen, &mut halfblocks())
}

/// The rows of a frame drawn from `screen` with the renderer `images`.
pub(crate) fn rows_with(screen: &Screen<'_>, images: &mut ImageRenderer) -> Vec<String> {
    let (columns, rows) = (screen.viewer.columns, screen.viewer.rows);
    let mut buf = Buffer::empty(Rect::new(0, 0, columns, rows));
    crate::viewer_view::view(screen, &mut buf, images);
    (0..rows)
        .map(|y| {
            let mut text = String::new();
            let mut x = 0;
            while x < columns {
                let symbol = buf[(x, y)].symbol();
                text.push_str(symbol);
                // The cells after a wide character hold nothing of their own.
                let width = ratatui::text::Span::raw(symbol).width().max(1);
                x += u16::try_from(width).expect("a narrow symbol");
            }
            text
        })
        .collect()
}

/// Output `text` on the stdout of the request `parent`.
pub(crate) fn kernel_stream(parent: &str, text: &str) -> Msg {
    Msg::Kernel(KernelEvent::Iopub(IopubMsg::Stream {
        parent: MsgId::new(parent),
        name: "stdout".to_owned(),
        text: text.to_owned(),
    }))
}

/// Draw the screen of `session` with a half-block renderer.
pub(crate) fn session_frame(session: &Session) -> String {
    frame_of(&session.screen(), &mut halfblocks())
}

/// The kernel was killed.
pub(crate) fn died() -> Msg {
    Msg::Kernel(KernelEvent::Died {
        exit: ProcessExit::Signal(9),
        stderr_tail: "Killed\n".to_owned(),
    })
}
