//! Frame snapshots for the first screen.

use std::num::{NonZeroU16, NonZeroUsize};

use europa_core::{
    Background, CellExecState, IopubMsg, KernelEvent, MsgId, PythonSource, RenderOptions,
    ReplyStatus,
};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::Modifier;

use crate::message::Message;
use crate::notebook_file::SaveError;
use crate::notice;
use crate::session::{Msg, Timer};
use crate::tests::common::{self, halfblocks, rows_of, update};
use crate::tests::scripted;
use crate::viewer::Key;
use crate::viewer_view::Screen;

fn opts_40_12() -> (u16, u16) {
    (40, 12)
}

#[test]
fn open_kinds_snapshot() {
    let (columns, rows) = opts_40_12();
    let notebook = common::notebook(&[
        common::code_cell("x = 1\n", Some(0), &[common::stream("stdout", "hi\n")]),
        common::markdown_cell("# Title\n"),
        common::raw_cell("raw\n"),
        common::unknown_cell("widget"),
        common::code_cell("", None, &[]),
    ]);
    let (viewer, _) = common::open(&notebook, columns, rows);
    insta::assert_snapshot!("open_kinds", common::frame(&viewer, &notebook));
}

#[test]
fn open_empty_snapshot() {
    let notebook = common::notebook(&[]);
    let (viewer, _) = common::open(&notebook, 40, 12);
    insta::assert_snapshot!("open_empty", common::frame(&viewer, &notebook));
}

#[test]
fn open_small_snapshot() {
    let notebook = common::notebook(&[common::code_cell("x\n", Some(1), &[])]);
    let (viewer, _) = common::open(&notebook, 40, 12);
    insta::assert_snapshot!("open_small", common::frame(&viewer, &notebook));
}

#[test]
fn truncated_output_snapshot() {
    let text: String = (0..12).map(|n| format!("line {n}\n")).collect();
    let notebook = common::notebook(&[common::code_cell(
        "x\n",
        Some(1),
        &[common::stream("stdout", &text)],
    )]);
    let options = RenderOptions {
        max_output_lines: NonZeroUsize::new(5).expect("non-zero"),
        ..RenderOptions::new(NonZeroU16::new(40).expect("non-zero"))
    };
    let (viewer, _) = common::open_with(&notebook, 40, 12, options);
    insta::assert_snapshot!("truncated_output", common::frame(&viewer, &notebook));
}

#[test]
fn background_dark_snapshot() {
    let cells = [common::code_cell(
        "x\n",
        Some(1),
        &[
            common::stream("stderr", "warn\n"),
            common::error_output("E", "bad"),
        ],
    )];
    let notebook = common::notebook(&cells);
    let (viewer, _) = common::open(&notebook, 40, 12);
    insta::assert_snapshot!("background_dark", common::frame(&viewer, &notebook));
}

#[test]
fn background_light_snapshot() {
    let cells = [common::code_cell(
        "x\n",
        Some(1),
        &[
            common::stream("stderr", "warn\n"),
            common::error_output("E", "bad"),
        ],
    )];
    let notebook = common::notebook(&cells);
    let options = RenderOptions {
        background: Background::Light,
        ..RenderOptions::new(NonZeroU16::new(40).expect("non-zero"))
    };
    let (viewer, _) = common::open_with(&notebook, 40, 12, options);
    insta::assert_snapshot!("background_light", common::frame(&viewer, &notebook));
}

#[test]
fn status_many_snapshot() {
    let many = common::large_notebook(100);
    let (viewer, _) = common::open(&many, 40, 12);
    insta::assert_snapshot!("status_many", common::frame(&viewer, &many));
}

#[test]
fn status_one_snapshot() {
    let one = common::notebook(&[common::code_cell("x\n", Some(1), &[])]);
    let (viewer, _) = common::open(&one, 40, 12);
    insta::assert_snapshot!("status_one", common::frame(&viewer, &one));
}

#[test]
fn status_none_snapshot() {
    let many = common::large_notebook(100);
    let (viewer, _) = common::open(&many, 40, 1);
    insta::assert_snapshot!("status_none", common::frame(&viewer, &many));
}

#[test]
fn status_narrow_snapshot() {
    let many = common::large_notebook(100);
    let (viewer, _) = common::open(&many, 12, 12);
    insta::assert_snapshot!("status_narrow", common::frame(&viewer, &many));
}

fn ten_cells_notebook() -> europa_core::Notebook {
    let cells: Vec<String> = (0..10)
        .map(|i| {
            common::code_cell(
                &(0..10).map(|n| format!("x = {n}\n")).collect::<String>(),
                Some(i as i64),
                &[common::stream(
                    "stdout",
                    &(0..20).map(|n| format!("line {n}\n")).collect::<String>(),
                )],
            )
        })
        .collect();
    common::notebook(&cells)
}

fn apply(
    viewer: &mut crate::viewer::Viewer,
    recorder: &mut common::RecordingRenderer<'_>,
    key: crate::viewer::Key,
) {
    let _ = crate::viewer::update(viewer, crate::viewer::Input::Key(key), recorder);
    let _ = recorder.take_calls();
}

#[test]
fn next_cell_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..3 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    }
    for _ in 0..4 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    }
    apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    insta::assert_snapshot!("next_cell", common::frame(&viewer, &notebook));
}

#[test]
fn prev_cell_middle_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..3 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    }
    for _ in 0..4 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    }
    apply(&mut viewer, &mut recorder, crate::viewer::Key::PrevCell);
    insta::assert_snapshot!("prev_cell_middle", common::frame(&viewer, &notebook));
}

#[test]
fn prev_cell_first_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    apply(&mut viewer, &mut recorder, crate::viewer::Key::PrevCell);
    insta::assert_snapshot!("prev_cell_first", common::frame(&viewer, &notebook));
}

#[test]
fn next_cell_bottom_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..20 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    }
    insta::assert_snapshot!("next_cell_bottom", common::frame(&viewer, &notebook));
}

#[test]
fn gg_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..5 {
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    }
    apply(&mut viewer, &mut recorder, crate::viewer::Key::GPrefix);
    apply(&mut viewer, &mut recorder, crate::viewer::Key::GPrefix);
    insta::assert_snapshot!("gg", common::frame(&viewer, &notebook));
}

#[test]
fn big_g_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    apply(&mut viewer, &mut recorder, crate::viewer::Key::Bottom);
    insta::assert_snapshot!("big_g", common::frame(&viewer, &notebook));
}

#[test]
fn g_then_other_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    apply(&mut viewer, &mut recorder, crate::viewer::Key::GPrefix);
    apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    insta::assert_snapshot!("g_then_other", common::frame(&viewer, &notebook));
}

#[test]
fn modified_key_snapshot() {
    let notebook = ten_cells_notebook();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    apply(&mut viewer, &mut recorder, crate::viewer::Key::GPrefix);
    apply(&mut viewer, &mut recorder, crate::viewer::Key::Other);
    insta::assert_snapshot!("modified_key", common::frame(&viewer, &notebook));
}

fn step(
    notebook: &europa_core::Notebook,
    viewer: &mut crate::viewer::Viewer,
    recorder: &mut common::RecordingRenderer<'_>,
    code: ratatui::crossterm::event::KeyCode,
) {
    let _ = notebook;
    let input = common::key(code);
    let _ = crate::viewer::update(viewer, input, recorder);
    let _ = recorder.take_calls();
}

#[test]
fn move_j_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    let _ = recorder.take_calls();
    step(
        &notebook,
        &mut viewer,
        &mut recorder,
        ratatui::crossterm::event::KeyCode::Char('j'),
    );
    insta::assert_snapshot!("move_j", common::frame(&viewer, &notebook));
}

#[test]
fn move_k_top_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    let _ = recorder.take_calls();
    step(
        &notebook,
        &mut viewer,
        &mut recorder,
        ratatui::crossterm::event::KeyCode::Char('k'),
    );
    insta::assert_snapshot!("move_k_top", common::frame(&viewer, &notebook));
}

#[test]
fn move_j_bottom_snapshot() {
    let cells: Vec<String> = (0..3)
        .map(|_| {
            common::code_cell(
                &(0..10).map(|n| format!("x = {n}\n")).collect::<String>(),
                Some(0),
                &[common::stream(
                    "stdout",
                    &(0..20).map(|n| format!("line {n}\n")).collect::<String>(),
                )],
            )
        })
        .collect();
    let notebook = common::notebook(&cells);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..100 {
        step(
            &notebook,
            &mut viewer,
            &mut recorder,
            ratatui::crossterm::event::KeyCode::Char('j'),
        );
    }
    insta::assert_snapshot!("move_j_bottom", common::frame(&viewer, &notebook));
}

#[test]
fn move_arrows_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    let _ = recorder.take_calls();
    step(
        &notebook,
        &mut viewer,
        &mut recorder,
        ratatui::crossterm::event::KeyCode::Down,
    );
    step(
        &notebook,
        &mut viewer,
        &mut recorder,
        ratatui::crossterm::event::KeyCode::Up,
    );
    insta::assert_snapshot!("move_arrows", common::frame(&viewer, &notebook));
}

#[test]
fn tall_cell_snapshot() {
    let tall_source: String = (0..49).map(|n| format!("line {n}\n")).collect();
    let notebook = common::notebook(&[common::code_cell(&tall_source, Some(0), &[])]);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    let _ = recorder.take_calls();
    for _ in 0..5 {
        step(
            &notebook,
            &mut viewer,
            &mut recorder,
            ratatui::crossterm::event::KeyCode::Char('j'),
        );
    }
    insta::assert_snapshot!("tall_cell", common::frame(&viewer, &notebook));
}

#[test]
fn resize_width_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let _ = crate::viewer::update(
        &mut viewer,
        crate::viewer::Input::Resize {
            columns: 40,
            rows: 40,
            cell_pixels: europa_core::CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    insta::assert_snapshot!("resize_width", common::frame(&viewer, &notebook));
}

#[test]
fn resize_height_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let _ = crate::viewer::update(
        &mut viewer,
        crate::viewer::Input::Resize {
            columns: 80,
            rows: 20,
            cell_pixels: europa_core::CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    insta::assert_snapshot!("resize_height", common::frame(&viewer, &notebook));
}

#[test]
fn resize_mid_cell_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..10 {
        step(
            &notebook,
            &mut viewer,
            &mut recorder,
            ratatui::crossterm::event::KeyCode::Char('j'),
        );
    }
    let _ = crate::viewer::update(
        &mut viewer,
        crate::viewer::Input::Resize {
            columns: 40,
            rows: 40,
            cell_pixels: europa_core::CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    insta::assert_snapshot!("resize_mid_cell", common::frame(&viewer, &notebook));
}

#[test]
fn resize_one_row_snapshot() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let _ = crate::viewer::update(
        &mut viewer,
        crate::viewer::Input::Resize {
            columns: 80,
            rows: 1,
            cell_pixels: europa_core::CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    insta::assert_snapshot!("resize_one_row", common::frame(&viewer, &notebook));
}

#[test]
fn status_bottom_snapshot() {
    let cells: Vec<String> = (0..3)
        .map(|_| {
            common::code_cell(
                &(0..10).map(|n| format!("x = {n}\n")).collect::<String>(),
                Some(0),
                &[common::stream(
                    "stdout",
                    &(0..20).map(|n| format!("line {n}\n")).collect::<String>(),
                )],
            )
        })
        .collect();
    let notebook = common::notebook(&cells);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..100 {
        step(
            &notebook,
            &mut viewer,
            &mut recorder,
            ratatui::crossterm::event::KeyCode::Char('j'),
        );
    }
    insta::assert_snapshot!("status_bottom", common::frame(&viewer, &notebook));
}

#[test]
fn image_edge_snapshots() {
    let bytes = common::png(64, 120);
    let data = base64_simd::STANDARD.encode_to_string(&bytes);
    let output = format!("{{\"output_type\":\"display_data\",\"data\":{{\"image/png\":\"{data}\"}},\"metadata\":{{}}}}");
    let image_cell = common::code_cell("a\nb\n", Some(1), &[output]);
    let rest: Vec<String> = (0..2)
        .map(|_| {
            common::code_cell(
                &(0..10).map(|n| format!("x = {n}\n")).collect::<String>(),
                Some(1),
                &[common::stream(
                    "stdout",
                    &(0..20).map(|n| format!("line {n}\n")).collect::<String>(),
                )],
            )
        })
        .collect();
    let mut cells = vec![image_cell];
    cells.extend(rest);
    let notebook = common::notebook(&cells);
    let options = europa_core::RenderOptions::new(std::num::NonZeroU16::new(40).expect("non-zero"));
    let pixels = europa_core::CellPixels {
        width: std::num::NonZeroU16::new(10).expect("non-zero"),
        height: std::num::NonZeroU16::new(20).expect("non-zero"),
    };
    let options = europa_core::RenderOptions {
        cell_pixels: pixels,
        ..options
    };
    let renderer = crate::image_view::ImageRenderer::with_parts(
        ratatui_image::picker::ProtocolType::Halfblocks,
        pixels,
        crate::image_protocol::ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
        Box::new(crate::image_view::RatatuiEncoder),
    );
    let (mut viewer, mut recorder) = common::open_with_images(&notebook, 40, 12, options, renderer);
    let _ = recorder.take_calls();
    if let Some(images) = recorder.images.as_mut() {
        let _ = common::frame_in(&viewer, &notebook, images);
    }
    step(
        &notebook,
        &mut viewer,
        &mut recorder,
        ratatui::crossterm::event::KeyCode::Char('j'),
    );
    if let Some(images) = recorder.images.as_mut() {
        let text = common::frame_in(&viewer, &notebook, images);
        insta::assert_snapshot!("image_edge_top", text);
    }
    for _ in 0..5 {
        step(
            &notebook,
            &mut viewer,
            &mut recorder,
            ratatui::crossterm::event::KeyCode::Char('j'),
        );
    }
    if let Some(images) = recorder.images.as_mut() {
        let text = common::frame_in(&viewer, &notebook, images);
        insta::assert_snapshot!("image_edge_bottom", text);
    }
}

#[test]
fn narrow_widths_do_not_fail() {
    for width in [1, 2] {
        let notebook = common::notebook(&[common::code_cell("x\n", Some(1), &[])]);
        let (viewer, _) = common::open(&notebook, width, 12);
        let _ = common::frame(&viewer, &notebook);
    }
}

#[test]
fn view_does_not_render() {
    let notebook = common::large_notebook(10);
    let (viewer, mut recorder) = common::open(&notebook, 40, 12);
    let _ = recorder.take_calls();
    let _ = common::frame(&viewer, &notebook);
    assert!(recorder.take_calls().is_empty());
}

#[test]
fn file_names_lose_controls() {
    use std::path::Path;
    assert_eq!(
        crate::viewer_view::status_name(Path::new("dir/a\u{1b}b.ipynb")),
        "a␛b.ipynb"
    );
    assert_eq!(
        crate::viewer_view::status_name(Path::new("plain.ipynb")),
        "plain.ipynb"
    );
}

#[test]
fn a_frame_fits_a_buffer_of_another_size_than_the_viewer() {
    // The terminal can shrink before its resize event arrives, and output can
    // redraw the screen meanwhile.
    let data = base64_simd::STANDARD.encode_to_string(common::png(640, 480));
    let image = format!(
        "{{\"output_type\":\"display_data\",\"data\":{{\"image/png\":\"{data}\"}},\"metadata\":{{}}}}"
    );
    let mut cells = vec![common::code_cell("plot()\n", Some(1), &[image])];
    cells.push(common::code_cell(
        &"x = 1234567890123456789012345678901234567890123456789012345678901234567890\n".repeat(5),
        Some(2),
        &[],
    ));
    let notebook = common::notebook(&cells);
    let options = RenderOptions::new(NonZeroU16::new(80).expect("non-zero"));
    let images = common::renderer(
        ratatui_image::picker::ProtocolType::Halfblocks,
        crate::image_protocol::ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
    );
    let (viewer, mut recorder) = common::open_with_images(&notebook, 80, 40, options, images);
    let images = recorder.images.as_mut().expect("images");
    for (columns, rows) in [(60, 20), (100, 50), (80, 1), (1, 40)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, columns, rows));
        crate::viewer_view::view(&common::screen(&viewer, &notebook), &mut buf, images);
    }
}

/// The status line of a frame drawn from `screen`, the way a terminal shows it.
fn status_line(screen: &crate::viewer_view::Screen<'_>) -> String {
    common::rows_of(screen).pop().expect("a status line")
}

#[test]
fn a_wide_file_name_leaves_the_range_whole() {
    let notebook = common::large_notebook(100);
    let (mut viewer, _) = common::open(&notebook, 40, 12);
    viewer.file_name = "分析と集計.ipynb".to_owned();
    let line = status_line(&common::screen(&viewer, &notebook));
    assert!(line.ends_with("1/100"), "{line:?}");
    assert!(line.contains("no kernel"), "{line:?}");
    assert_eq!(
        ratatui::text::Span::raw(line.as_str()).width(),
        40,
        "{line:?}"
    );
}

/// The status line for every state of the kernel.
fn status_phases(unsaved: bool) -> Vec<String> {
    let notebook = common::large_notebook(10);
    let (viewer, _) = common::open(&notebook, 80, 12);
    let phases: [(&str, Option<PythonSource>); 8] = [
        ("no kernel", None),
        ("finding python", None),
        ("starting", Some(PythonSource::DotVenv)),
        ("idle", Some(PythonSource::DotVenv)),
        ("busy", Some(PythonSource::PathPython3)),
        ("dead", Some(PythonSource::DotVenv)),
        ("restarting", Some(PythonSource::DotVenv)),
        ("not responding", Some(PythonSource::DotVenv)),
    ];
    phases
        .iter()
        .map(|(kernel, source)| {
            status_line(&Screen {
                kernel,
                source: source.as_ref(),
                unsaved,
                ..common::screen(&viewer, &notebook)
            })
        })
        .collect()
}

#[test]
fn status_phases_snapshot() {
    let lines = status_phases(false);
    assert!(
        lines[4].contains("busy (python3 on PATH)  cell 1  1/10"),
        "{}",
        lines[4]
    );
    insta::assert_snapshot!("status_phases", lines.join("\n"));
}

#[test]
fn status_unsaved_snapshot() {
    let lines = status_phases(true);
    for (line, saved) in lines.iter().zip(status_phases(false)) {
        let right = saved.trim_start_matches("test.ipynb").trim_start();
        let told = format!("  unsaved  {right}");
        assert!(line.ends_with(&told), "{line:?}");
    }
    insta::assert_snapshot!("status_unsaved", lines.join("\n"));
}

#[test]
fn status_unsaved_narrow_snapshot() {
    let notebook = common::large_notebook(100);
    let (viewer, _) = common::open(&notebook, 30, 12);
    let source = PythonSource::PathPython3;
    let line = status_line(&Screen {
        kernel: "not responding",
        source: Some(&source),
        unsaved: true,
        ..common::screen(&viewer, &notebook)
    });
    assert!(line.starts_with("unsaved  not responding"), "{line:?}");
    assert!(!line.contains("test"), "{line:?}");
    assert!(!line.contains("python3"), "{line:?}");
    insta::assert_snapshot!("status_unsaved_narrow", line);
}

#[test]
fn status_narrow_source_snapshot() {
    let notebook = common::large_notebook(100);
    let (viewer, _) = common::open(&notebook, 30, 12);
    let source = PythonSource::PathPython3;
    let line = status_line(&Screen {
        kernel: "busy",
        source: Some(&source),
        ..common::screen(&viewer, &notebook)
    });
    assert!(!line.contains("python3"), "{line:?}");
    assert!(line.starts_with("test.ipyn"), "{line:?}");
    assert!(line.ends_with("busy  cell 1  1/100"), "{line:?}");
    insta::assert_snapshot!("status_narrow_source", line);
}

#[test]
fn an_empty_notebook_has_no_selected_cell_in_the_status_line() {
    let notebook = common::notebook(&[]);
    let (viewer, _) = common::open(&notebook, 40, 12);
    let line = status_line(&common::screen(&viewer, &notebook));
    assert!(line.ends_with("no kernel  /0"), "{line:?}");
    assert!(!line.contains("cell"), "{line:?}");
}

#[test]
fn run_states_snapshot() {
    let cells: Vec<String> = (1..=5)
        .map(|n| common::code_cell(&format!("step({n})\n"), Some(n), &[]))
        .collect();
    let notebook = common::notebook(&cells);
    let mut recorder = common::RecordingRenderer {
        notebook: &notebook,
        language: notebook.source_language(),
        calls: Vec::new(),
        images: None,
        states: std::collections::BTreeMap::from([
            (0, CellExecState::Queued),
            (1, CellExecState::Running),
            (2, CellExecState::Done),
            (3, CellExecState::Error),
        ]),
    };
    let viewer = crate::viewer::Viewer::open(
        "test.ipynb".to_owned(),
        notebook.cells.len(),
        80,
        24,
        RenderOptions::new(NonZeroU16::new(80).expect("non-zero")),
        &mut recorder,
    );
    insta::assert_snapshot!("run_states", common::frame(&viewer, &notebook));
}

#[test]
fn selected_cell_snapshot() {
    let notebook = common::notebook(&[
        common::code_cell("x = 1\n", Some(1), &[]),
        common::markdown_cell("# T\n"),
        common::raw_cell("r\n"),
    ]);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    insta::assert_snapshot!("selected_cell", common::frame(&viewer, &notebook));
}

/// The lines above the status line that are reversed, and whether all of the
/// columns of each are.
fn reversed_rows(screen: &Screen<'_>) -> Vec<(u16, bool)> {
    let (columns, rows) = (screen.viewer.columns, screen.viewer.rows);
    let mut buf = Buffer::empty(Rect::new(0, 0, columns, rows));
    crate::viewer_view::view(screen, &mut buf, &mut halfblocks());
    let reversed = |x, y| buf[(x, y)].modifier.contains(Modifier::REVERSED);
    (0..rows - 1)
        .filter(|&y| (0..columns).any(|x| reversed(x, y)))
        .map(|y| (y, (0..columns).all(|x| reversed(x, y))))
        .collect()
}

#[test]
fn only_the_border_of_the_selected_cell_is_reversed() {
    let notebook = common::notebook(&[
        common::code_cell("x = 1\n", Some(1), &[]),
        common::markdown_cell("# T\n"),
        common::raw_cell("r\n"),
    ]);
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    for border in [0, 2, 4] {
        assert_eq!(
            reversed_rows(&common::screen(&viewer, &notebook)),
            [(border, true)]
        );
        apply(&mut viewer, &mut recorder, crate::viewer::Key::NextCell);
    }
}

/// A notebook of a code cell with the lines `a` and `b` before one that is
/// taller than the screen.
fn short_before_tall() -> europa_core::Notebook {
    let tall: String = (0..30).map(|n| format!("line {n}\n")).collect();
    common::notebook(&[
        common::code_cell("a\nb\n", Some(1), &[]),
        common::code_cell(&tall, Some(2), &[]),
    ])
}

#[test]
fn the_border_of_the_selected_cell_stays_on_the_first_line() {
    let notebook = short_before_tall();
    let (mut viewer, mut recorder) = common::open(&notebook, 40, 12);
    // The border and the line under it, for each line down. The last line of
    // the first cell goes under its border before the next cell takes over.
    for (border, next) in [
        (">> 1 code [1] ", "a"),
        (">> 1 code [1] ", "b"),
        (">> 1 code [1] ", "== 2 code [2] "),
        (">> 2 code [2] ", "line 0"),
        (">> 2 code [2] ", "line 1"),
        (">> 2 code [2] ", "line 2"),
    ] {
        let screen = common::screen(&viewer, &notebook);
        let rows = rows_of(&screen);
        assert!(rows[0].starts_with(border), "{rows:?}");
        assert!(rows[1].starts_with(next), "{rows:?}");
        assert_eq!(reversed_rows(&screen), [(0, true)]);
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    }
}

#[test]
fn a_border_does_not_stay_on_the_only_line_of_the_cells() {
    let notebook = short_before_tall();
    // The status line takes one line, and the notice another.
    for (rows, notice) in [(2, None), (3, Some("a notice"))] {
        let (mut viewer, mut recorder) = common::open(&notebook, 40, rows);
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
        let screen = Screen {
            notice,
            ..common::screen(&viewer, &notebook)
        };
        assert_eq!(rows_of(&screen)[0].trim_end(), "a", "{notice:?}");
        assert_eq!(reversed_rows(&screen), []);
    }
}

#[test]
fn an_image_does_not_go_under_a_border_that_stays() {
    let tall: String = (0..30).map(|n| format!("line {n}\n")).collect();
    let notebook = common::notebook(&[
        common::code_cell("plot()\n", Some(1), &[plot()]),
        common::code_cell(&tall, Some(2), &[]),
    ]);
    let options = RenderOptions::new(NonZeroU16::new(40).expect("non-zero"));
    let (mut viewer, mut recorder) =
        common::open_with_images(&notebook, 40, 12, options, halfblocks());
    // The image takes two lines, after the border, the source and the
    // separator.
    for places in [
        vec![(3, 2)],
        vec![(2, 2)],
        vec![(1, 2)],
        vec![(1, 1)],
        vec![],
    ] {
        let placements = crate::viewer_view::placements(&common::screen(&viewer, &notebook));
        let found: Vec<(u16, u16)> = placements.iter().map(|at| (at.y, at.height)).collect();
        assert_eq!(found, places, "{:?}", viewer.position);
        apply(&mut viewer, &mut recorder, crate::viewer::Key::Down);
    }
}

/// A message of 31 lines for a terminal of `columns` by `rows`.
fn long_message(columns: u16, rows: u16) -> Message {
    let text = (1..=31).map(|n| format!("message line {n}\n")).collect();
    Message::new(text, columns, rows)
}

#[test]
fn notice_snapshot() {
    let notebook = common::large_notebook(3);
    let (viewer, _) = common::open(&notebook, 40, 12);
    let screen = Screen {
        notice: Some("This cell has no code to run."),
        ..common::screen(&viewer, &notebook)
    };
    insta::assert_snapshot!("notice", common::frame_of(&screen, &mut halfblocks()));
}

#[test]
fn a_notice_shows_only_its_first_line() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 20, 12);
    for (notice, shown) in [
        ("a notice that is wider than it", "! a notice that is w"),
        ("first\nsecond", "! first             "),
        ("a\u{1b}b", "! a\u{241b}b               "),
    ] {
        let screen = Screen {
            notice: Some(notice),
            ..common::screen(&viewer, &notebook)
        };
        let rows = rows_of(&screen);
        assert_eq!(rows[10], shown);
        assert_eq!(rows[9].trim_end(), "x = 8", "{notice:?}");
    }
}

#[test]
fn message_top_snapshot() {
    let notebook = common::large_notebook(3);
    let (viewer, _) = common::open(&notebook, 80, 24);
    let message = long_message(80, 24);
    let screen = Screen {
        message: Some(&message),
        ..common::screen(&viewer, &notebook)
    };
    insta::assert_snapshot!("message_top", common::frame_of(&screen, &mut halfblocks()));
}

#[test]
fn message_bottom_snapshot() {
    let notebook = common::large_notebook(3);
    let (viewer, _) = common::open(&notebook, 80, 24);
    let mut message = long_message(80, 24);
    for _ in 0..8 {
        message.scroll(true, 24);
    }
    let screen = Screen {
        message: Some(&message),
        ..common::screen(&viewer, &notebook)
    };
    insta::assert_snapshot!(
        "message_bottom",
        common::frame_of(&screen, &mut halfblocks())
    );
}

#[test]
fn message_narrow_snapshot() {
    let notebook = common::large_notebook(3);
    let (viewer, _) = common::open(&notebook, 30, 12);
    let message = long_message(30, 12);
    let screen = Screen {
        message: Some(&message),
        ..common::screen(&viewer, &notebook)
    };
    insta::assert_snapshot!(
        "message_narrow",
        common::frame_of(&screen, &mut halfblocks())
    );
}

#[test]
fn a_notice_does_not_fit_a_terminal_of_one_row() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 80, 1);
    let screen = Screen {
        notice: Some("This cell has no code to run."),
        ..common::screen(&viewer, &notebook)
    };
    assert!(rows_of(&screen)[0].starts_with("test.ipynb"));
}

#[test]
fn a_message_takes_the_place_of_cells_notices_and_images() {
    let notebook = common::notebook(&[common::code_cell("plot()\n", Some(1), &[plot()])]);
    let options = RenderOptions::new(NonZeroU16::new(80).expect("non-zero"));
    let (viewer, mut recorder) = common::open_with_images(&notebook, 80, 24, options, halfblocks());
    let images = recorder.images.as_mut().expect("images");
    let message = long_message(80, 24);
    let screen = Screen {
        notice: Some("kept for later"),
        message: Some(&message),
        ..common::screen(&viewer, &notebook)
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
    crate::viewer_view::view(&screen, &mut buf, images);
    assert_eq!(crate::viewer_view::placements(&screen), []);
    let rows = rows_of(&screen);
    assert_eq!(rows[0].trim_end(), "message line 1");
    assert_eq!(rows[22].trim_end(), "message line 23");
    assert!(!rows
        .iter()
        .any(|row| row.contains("kept") || row.contains("plot")));

    let (viewer, _) = common::open(&notebook, 80, 1);
    let message = long_message(80, 1);
    let screen = Screen {
        message: Some(&message),
        ..common::screen(&viewer, &notebook)
    };
    assert!(rows_of(&screen)[0].starts_with("q close  j/k scroll  /31"));
}

/// A display data output with a PNG of 64 by 40 pixels, as JSON.
fn plot() -> String {
    let data = base64_simd::STANDARD.encode_to_string(common::png(64, 40));
    format!(
        "{{\"output_type\":\"display_data\",\"data\":{{\"image/png\":\"{data}\"}},\"metadata\":{{}}}}"
    )
}

#[test]
fn the_data_of_a_kitty_image_is_in_its_first_frame() {
    let notebook = common::notebook(&[common::code_cell("plot()\n", Some(1), &[plot()])]);
    let options = RenderOptions::new(NonZeroU16::new(80).expect("non-zero"));
    let images = common::renderer(
        ratatui_image::picker::ProtocolType::Kitty,
        crate::image_protocol::ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
    );
    let (viewer, mut recorder) = common::open_with_images(&notebook, 80, 24, options, images);
    let images = recorder.images.as_mut().expect("images");
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).expect("terminal");
    let screen = common::screen(&viewer, &notebook);
    // The terminal keeps the image, so its data is sent once.
    for sent in [1, 0] {
        crate::app::draw_frame(&mut terminal, &screen, images).expect("draws");
        let cells = &terminal.backend().buffer().content;
        let frame: String = cells.iter().map(|cell| cell.symbol()).collect();
        assert_eq!(frame.matches("a=T").count(), sent);
    }
}

#[test]
fn an_interrupted_cell_snapshot() {
    let source = "print('start')\nwhile True:\n    time.sleep(1)";
    let notebook = common::notebook(&[common::code_cell(source, None, &[])]);
    let (mut session, mut painter) = common::session(notebook, 80, 12);
    let _ = common::until_execute(&mut session, &mut painter);
    for msg in [common::sent("m1"), common::kernel_stream("m1", "start\n")] {
        let _ = update(&mut session, msg, &mut painter);
    }
    let _ = common::ctrl_c(&mut session, &mut painter);
    let raised = Msg::Kernel(KernelEvent::Iopub(IopubMsg::Error {
        parent: MsgId::new("m1"),
        ename: "KeyboardInterrupt".to_owned(),
        evalue: String::new(),
        traceback: vec!["KeyboardInterrupt".to_owned()],
    }));
    let _ = update(&mut session, raised, &mut painter);
    let done = common::reply("m1", ReplyStatus::Error);
    let _ = update(&mut session, done, &mut painter);
    session.settle(&mut painter);
    insta::assert_snapshot!("interrupted_cell", common::session_frame(&session));
}

#[test]
fn an_interrupt_notice_snapshot() {
    let cells: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|source| common::code_cell(source, None, &[]))
        .collect();
    let (mut session, mut painter) = common::session(common::notebook(&cells), 80, 12);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char('R'));
    for msg in [common::found(), common::started(), common::sent("m1")] {
        let _ = update(&mut session, msg, &mut painter);
    }
    let _ = common::ctrl_c(&mut session, &mut painter);
    session.settle(&mut painter);
    let rows = common::rows_of(&session.screen());
    let told = "! Interrupt sent. 2 queued cell(s) not run.";
    assert!(rows.iter().any(|row| row.trim_end() == told), "{rows:?}");
    insta::assert_snapshot!("notice_interrupt", common::session_frame(&session));
}

#[test]
fn a_still_running_notice_snapshot() {
    let notebook = common::notebook(&[common::code_cell("time.sleep(99)", None, &[])]);
    let (mut session, mut painter) = common::session(notebook, 80, 12);
    let _ = common::until_execute(&mut session, &mut painter);
    let _ = update(&mut session, common::sent("m1"), &mut painter);
    let _ = common::ctrl_c(&mut session, &mut painter);
    let _ = update(&mut session, Msg::Timer(Timer::StillRunning), &mut painter);
    session.settle(&mut painter);
    let rows = common::rows_of(&session.screen());
    let told = "! Still running. Ctrl-C interrupts again, 00 restarts the kernel.";
    assert!(rows.iter().any(|row| row.trim_end() == told), "{rows:?}");
    insta::assert_snapshot!("notice_still_running", common::session_frame(&session));
}

#[test]
fn a_restarted_session_snapshot() {
    let cells: Vec<String> = ["x = 1", "print('waiting')\ntime.sleep(99)"]
        .iter()
        .map(|source| common::code_cell(source, None, &[]))
        .collect();
    let (mut session, mut painter) = common::session(common::notebook(&cells), 80, 12);
    let _ = common::press(&mut session, &mut painter, KeyCode::Char('R'));
    let counted = |parent, execution_count| {
        Msg::Kernel(KernelEvent::Iopub(IopubMsg::ExecuteInput {
            parent: MsgId::new(parent),
            execution_count,
        }))
    };
    for msg in [
        common::found(),
        common::started(),
        common::sent("m1"),
        counted("m1", 1),
        common::reply("m1", ReplyStatus::Ok),
        common::sent("m2"),
        counted("m2", 2),
        common::kernel_stream("m2", "waiting\n"),
    ] {
        let _ = update(&mut session, msg, &mut painter);
    }
    let _ = common::press_twice(&mut session, &mut painter, '0');
    let restarted = Msg::Kernel(KernelEvent::Restarted {
        info: scripted::info(),
    });
    let _ = update(&mut session, restarted, &mut painter);
    session.settle(&mut painter);
    insta::assert_snapshot!("restarted", common::session_frame(&session));
}

/// The list decides when the screen is cleared of Sixel and iTerm2 images, so
/// it has to name the cells that the drawing gives to them.
#[test]
fn placements_are_the_cells_that_images_are_drawn_in() {
    let lines = common::stream("stdout", &"line\n".repeat(4));
    let cell = |source| common::code_cell(source, Some(1), &[lines.clone(), plot()]);
    let notebook = common::notebook(&[cell("a"), cell("b")]);
    let options = RenderOptions::new(NonZeroU16::new(80).expect("non-zero"));
    let (mut viewer, mut recorder) =
        common::open_with_images(&notebook, 80, 18, options, halfblocks());
    for _ in 0..8 {
        for notice in [None, Some("a notice")] {
            let screen = Screen {
                notice,
                ..common::screen(&viewer, &notebook)
            };
            let mut buf = Buffer::empty(Rect::new(0, 0, 80, 18));
            let images = recorder.images.as_mut().expect("images");
            crate::viewer_view::view(&screen, &mut buf, images);
            let drawn: Vec<(u16, u16)> = buf
                .area
                .positions()
                .filter(|&at| matches!(buf[at].bg, ratatui::style::Color::Rgb(..)))
                .map(|at| (at.x, at.y))
                .collect();
            let placements = crate::viewer_view::placements(&screen);
            let named: Vec<(u16, u16)> = placements
                .iter()
                .flat_map(|placed| {
                    let area = Rect::new(placed.x, placed.y, placed.width, placed.height);
                    area.positions().map(|at| (at.x, at.y))
                })
                .collect();
            assert_eq!(named, drawn, "{:?}, {notice:?}", viewer.position);
        }
        let _ = crate::viewer::update(
            &mut viewer,
            common::key(ratatui::crossterm::event::KeyCode::Down),
            &mut recorder,
        );
    }
}

/// The questions in the order a user can meet them.
const QUESTIONS: [&str; 6] = [
    notice::CHANGED,
    notice::CHANGED_UNSAVED,
    notice::REFUSED,
    notice::READING,
    notice::GONE,
    notice::UNSAVED_RESULTS,
];

#[test]
fn questions_snapshot() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 80, 12);
    let lines: Vec<String> = QUESTIONS
        .iter()
        .map(|question| {
            let screen = Screen {
                question: Some(question),
                ..common::screen(&viewer, &notebook)
            };
            let mut rows = rows_of(&screen);
            // Nothing of it is cut off.
            assert_eq!(rows[10].trim_end(), format!("? {question}"));
            rows.remove(10)
        })
        .collect();
    insta::assert_snapshot!("questions", lines.join("\n"));
}

#[test]
fn question_snapshots() {
    let changed = Msg::Saved(Err(SaveError::Changed));
    let gone = Msg::Saved(Err(SaveError::Gone));
    for (name, last) in [
        ("question_changed", [Msg::Key(Key::Save), changed]),
        ("question_gone", [Msg::Key(Key::Save), gone]),
        ("question_quit", [Msg::Key(Key::Quit), Msg::Key(Key::Quit)]),
    ] {
        let notebook = common::notebook(&[common::code_cell("x = 1", None, &[])]);
        let (mut session, mut painter) = common::session(notebook, 80, 12);
        let _ = common::until_execute(&mut session, &mut painter);
        let ran = [
            common::sent("m1"),
            common::kernel_stream("m1", "1\n"),
            common::reply("m1", ReplyStatus::Ok),
        ];
        for msg in ran.into_iter().chain(last) {
            let _ = update(&mut session, msg, &mut painter);
        }
        session.settle(&mut painter);
        insta::assert_snapshot!(name, common::session_frame(&session));
    }
}

#[test]
fn a_question_hides_a_notice_and_a_message_hides_both() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 80, 12);
    let message = long_message(80, 12);
    let asked = Screen {
        notice: Some("a notice"),
        question: Some("a question"),
        ..common::screen(&viewer, &notebook)
    };
    let rows = rows_of(&asked);
    assert_eq!(rows[10].trim_end(), "? a question");
    assert!(!rows.iter().any(|row| row.contains("a notice")), "{rows:?}");
    let rows = rows_of(&Screen {
        message: Some(&message),
        ..asked
    });
    assert!(
        !rows.iter().any(|row| row.contains("a question")),
        "{rows:?}"
    );
}

/// Keys do nothing else while a question waits, which has to be seen.
#[test]
fn a_question_takes_the_only_row_of_a_terminal() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 80, 1);
    let message = long_message(80, 1);
    let asked = Screen {
        question: Some("a question"),
        ..common::screen(&viewer, &notebook)
    };
    assert_eq!(rows_of(&asked)[0].trim_end(), "? a question");
    let told = Screen {
        message: Some(&message),
        ..asked
    };
    assert!(rows_of(&told)[0].starts_with("q close"));
}

/// It names the key that leads back, which must not be cut off.
#[test]
fn the_notice_of_quitting_fits_80_columns() {
    let notebook = common::large_notebook(1);
    let (viewer, _) = common::open(&notebook, 80, 12);
    let screen = Screen {
        notice: Some(notice::QUITTING),
        ..common::screen(&viewer, &notebook)
    };
    let shown = format!("! {}", notice::QUITTING);
    assert_eq!(rows_of(&screen)[10].trim_end(), shown);
}
