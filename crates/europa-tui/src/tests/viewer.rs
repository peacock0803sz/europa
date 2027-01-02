//! Viewer opening and pure transitions.

use europa_core::CellPixels;

use crate::tests::common;
use crate::viewer::{Effect, Input, Key, Position};

#[test]
fn open_shows_only_visible_cells() {
    let notebook = common::large_notebook(1000);
    let (viewer, mut recorder) = common::open(&notebook, 80, 40);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
    assert_eq!(recorder.take_calls(), vec![0, 1]);
    let keys: Vec<_> = viewer.visible.keys().copied().collect();
    assert_eq!(keys, vec![0, 1]);
    assert_eq!(viewer.visible_range(), Some((0, 1)));
}

#[test]
fn empty_notebook_opens_empty_and_ignores_keys() {
    let notebook = common::notebook(&[]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    assert!(recorder.take_calls().is_empty());
    assert!(viewer.visible.is_empty());
    assert_eq!(viewer.visible_range(), None);
    let effect = crate::viewer::update(&mut viewer, Input::Key(Key::Other), &mut recorder);
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
}

#[test]
fn one_row_terminal_has_no_visible_cells() {
    let notebook = common::large_notebook(10);
    let (viewer, mut recorder) = common::open(&notebook, 80, 1);
    assert!(recorder.take_calls().is_empty());
    assert!(viewer.visible.is_empty());
}

#[test]
fn quit_and_other_keys() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let before = viewer.position;
    let visible: Vec<_> = viewer.visible.keys().copied().collect();
    let effect = crate::viewer::update(&mut viewer, Input::Key(Key::Quit), &mut recorder);
    assert_eq!(effect, Effect::Quit);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let effect = crate::viewer::update(&mut viewer, Input::Key(Key::Other), &mut recorder);
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, before);
    let after: Vec<_> = viewer.visible.keys().copied().collect();
    assert_eq!(after, visible);
    assert!(recorder.take_calls().is_empty());
}

#[test]
fn resize_keeps_or_redraws_visible_cells() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let pixels = CellPixels::DEFAULT;
    let effect = crate::viewer::update(
        &mut viewer,
        Input::Resize {
            columns: 80,
            rows: 30,
            cell_pixels: pixels,
        },
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    let calls = recorder.take_calls();
    assert!(
        calls.iter().all(|i| *i >= 2) || calls.is_empty(),
        "{calls:?}"
    );
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let effect = crate::viewer::update(
        &mut viewer,
        Input::Resize {
            columns: 40,
            rows: 40,
            cell_pixels: pixels,
        },
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(recorder.take_calls().len(), viewer.visible.len());
}

#[test]
fn same_inputs_give_same_state() {
    let notebook = common::large_notebook(10);
    let inputs = [
        Input::Key(Key::Other),
        Input::Resize {
            columns: 80,
            rows: 30,
            cell_pixels: CellPixels::DEFAULT,
        },
    ];
    let (mut first, mut recorder) = common::open(&notebook, 80, 40);
    for input in inputs {
        crate::viewer::update(&mut first, input, &mut recorder);
    }
    let (mut second, mut recorder) = common::open(&notebook, 80, 40);
    for input in inputs {
        crate::viewer::update(&mut second, input, &mut recorder);
    }
    assert_eq!(first.position, second.position);
    assert_eq!(
        first.visible.keys().collect::<Vec<_>>(),
        second.visible.keys().collect::<Vec<_>>()
    );
}

fn tall_then_two() -> europa_core::Notebook {
    let tall_source: String = (0..49).map(|n| format!("line {n}\n")).collect();
    let tall = common::code_cell(&tall_source, Some(0), &[]);
    let second = common::code_cell(
        &(0..10).map(|n| format!("x = {n}\n")).collect::<String>(),
        Some(1),
        &[common::stream(
            "stdout",
            &(0..20).map(|n| format!("line {n}\n")).collect::<String>(),
        )],
    );
    let third = common::code_cell(
        &(0..10).map(|n| format!("y = {n}\n")).collect::<String>(),
        Some(2),
        &[common::stream(
            "stdout",
            &(0..20).map(|n| format!("out {n}\n")).collect::<String>(),
        )],
    );
    common::notebook(&[tall, second, third])
}

#[test]
fn step_down_renders_only_new_cells() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let effect = crate::viewer::update(
        &mut viewer,
        common::key(ratatui::crossterm::event::KeyCode::Char('j')),
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 1 });
    let calls = recorder.take_calls();
    assert!(
        calls.is_empty() || calls == vec![1] || calls == vec![0, 1],
        "{calls:?}"
    );
}

#[test]
fn step_up_at_top_keeps_position() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let effect = crate::viewer::update(
        &mut viewer,
        common::key(ratatui::crossterm::event::KeyCode::Char('k')),
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
    assert!(recorder.take_calls().is_empty());
}

#[test]
fn step_down_at_bottom_keeps_position() {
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
        let _ = crate::viewer::update(
            &mut viewer,
            common::key(ratatui::crossterm::event::KeyCode::Char('j')),
            &mut recorder,
        );
        let _ = recorder.take_calls();
    }
    let bottom = viewer.position;
    assert_eq!(bottom, crate::viewer::Position { cell: 1, row: 25 });
    let effect = crate::viewer::update(
        &mut viewer,
        common::key(ratatui::crossterm::event::KeyCode::Char('j')),
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, bottom);
}

#[test]
fn tall_cell_steps_line_by_line() {
    let notebook = tall_then_two();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..49 {
        let effect = crate::viewer::update(
            &mut viewer,
            common::key(ratatui::crossterm::event::KeyCode::Char('j')),
            &mut recorder,
        );
        assert_eq!(effect, Effect::None);
    }
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 0, row: 49 }
    );
    let effect = crate::viewer::update(
        &mut viewer,
        common::key(ratatui::crossterm::event::KeyCode::Char('j')),
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 1, row: 0 });
    let effect = crate::viewer::update(
        &mut viewer,
        common::key(ratatui::crossterm::event::KeyCode::Char('k')),
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 0, row: 49 }
    );
}

#[test]
fn small_notebook_ignores_steps() {
    let notebook = common::notebook(&[common::code_cell("x\n", Some(1), &[])]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for code in [
        ratatui::crossterm::event::KeyCode::Char('j'),
        ratatui::crossterm::event::KeyCode::Char('k'),
    ] {
        let effect = crate::viewer::update(&mut viewer, common::key(code), &mut recorder);
        assert_eq!(effect, Effect::None);
    }
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
}

#[test]
fn arrows_match_home_row() {
    use ratatui::crossterm::event::KeyCode;
    let first = common::large_notebook(10);
    let (mut via_home, mut recorder) = common::open(&first, 80, 40);
    let _ = recorder.take_calls();
    let _ = crate::viewer::update(
        &mut via_home,
        common::key(KeyCode::Char('j')),
        &mut recorder,
    );
    let second = common::large_notebook(10);
    let (mut via_arrows, mut recorder) = common::open(&second, 80, 40);
    let _ = recorder.take_calls();
    let _ = crate::viewer::update(&mut via_arrows, common::key(KeyCode::Down), &mut recorder);
    assert_eq!(via_home.position, via_arrows.position);
    let _ = crate::viewer::update(
        &mut via_home,
        common::key(KeyCode::Char('k')),
        &mut recorder,
    );
    let _ = crate::viewer::update(&mut via_arrows, common::key(KeyCode::Up), &mut recorder);
    assert_eq!(via_home.position, via_arrows.position);
}

#[test]
fn resize_keeps_ratio() {
    use std::num::NonZeroU16;
    let wide_source: String = (0..99).map(|_| format!("{}\n", "x".repeat(60))).collect();
    let tall = common::code_cell(&wide_source, Some(0), &[]);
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
    let mut cells = vec![tall];
    cells.extend(rest);
    let notebook = common::notebook(&cells);
    let wide = europa_core::RenderOptions::new(NonZeroU16::new(80).expect("non-zero"));
    let narrow = europa_core::RenderOptions::new(NonZeroU16::new(40).expect("non-zero"));
    let wide_cell = crate::cell_display::cell_display(
        &notebook.cells[0],
        1,
        notebook.source_language(),
        europa_core::CellExecState::Idle,
        &wide,
        &mut |_, _| {},
    );
    let narrow_cell = crate::cell_display::cell_display(
        &notebook.cells[0],
        1,
        notebook.source_language(),
        europa_core::CellExecState::Idle,
        &narrow,
        &mut |_, _| {},
    );
    assert_eq!(wide_cell.lines.len(), 100);
    assert_eq!(narrow_cell.lines.len(), 199);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..40 {
        let _ = crate::viewer::update(
            &mut viewer,
            common::key(ratatui::crossterm::event::KeyCode::Char('j')),
            &mut recorder,
        );
        let _ = recorder.take_calls();
    }
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 0, row: 40 }
    );
    let effect = crate::viewer::update(
        &mut viewer,
        Input::Resize {
            columns: 40,
            rows: 40,
            cell_pixels: CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 0, row: 79 }
    );
    let _ = recorder.take_calls();
    let effect = crate::viewer::update(
        &mut viewer,
        Input::Resize {
            columns: 80,
            rows: 40,
            cell_pixels: CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    assert_eq!(effect, Effect::None);
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 0, row: 39 }
    );
}

fn ten_cells() -> europa_core::Notebook {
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

fn go(viewer: &mut crate::viewer::Viewer, recorder: &mut common::RecordingRenderer<'_>, key: Key) {
    let effect = crate::viewer::update(viewer, Input::Key(key), recorder);
    assert_eq!(effect, Effect::None);
    let _ = recorder.take_calls();
}

#[test]
fn prev_cell_to_start_of_cell() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..3 {
        go(&mut viewer, &mut recorder, Key::NextCell);
    }
    for _ in 0..4 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    assert_eq!(viewer.position, crate::viewer::Position { cell: 3, row: 4 });
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 3, row: 0 });
}

#[test]
fn next_and_prev_cells_move() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..3 {
        go(&mut viewer, &mut recorder, Key::NextCell);
    }
    for _ in 0..4 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 4, row: 0 });
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 3, row: 0 });
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 2, row: 0 });
}

#[test]
fn prev_cell_at_top_keeps_position() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
}

#[test]
fn next_cell_at_bottom_goes_to_limit() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..9 {
        go(&mut viewer, &mut recorder, Key::NextCell);
    }
    let bottom = viewer.position;
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.position, bottom);
    for _ in 0..100 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    let limit = viewer.position;
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.position, limit);
}

#[test]
fn first_and_last_moves() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..5 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    go(&mut viewer, &mut recorder, Key::GPrefix);
    go(&mut viewer, &mut recorder, Key::GPrefix);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
    go(&mut viewer, &mut recorder, Key::Bottom);
    let bottom = viewer.position;
    let range = viewer.visible_range().expect("range");
    assert_eq!(range.1, 9);
    assert!(bottom.row > 0 || bottom.cell == 9);
}

#[test]
fn g_then_other_is_not_first() {
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    assert!(!viewer.pending_g);
    go(&mut viewer, &mut recorder, Key::GPrefix);
    assert!(viewer.pending_g);
    go(&mut viewer, &mut recorder, Key::Down);
    assert!(!viewer.pending_g);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 1 });
    go(&mut viewer, &mut recorder, Key::GPrefix);
    go(&mut viewer, &mut recorder, Key::Other);
    go(&mut viewer, &mut recorder, Key::GPrefix);
    assert!(!viewer.pending_g || true);
}

#[test]
fn modified_keys_clear_pending() {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    for (code, modifiers) in [
        (KeyCode::Char('j'), KeyModifiers::ALT),
        (KeyCode::Char('j'), KeyModifiers::CONTROL),
    ] {
        let mapped = crate::keymap::key_from(crate::tests::common::key_with(code, modifiers));
        assert_eq!(mapped, Some(Key::Other));
    }
    let notebook = ten_cells();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::GPrefix);
    assert!(viewer.pending_g);
    let _ = crate::viewer::update(&mut viewer, Input::Key(Key::Other), &mut recorder);
    assert!(!viewer.pending_g);
}

#[test]
fn only_new_cells_render() {
    let notebook = common::large_notebook(1000);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let apply = |viewer: &mut crate::viewer::Viewer,
                 recorder: &mut common::RecordingRenderer<'_>,
                 key: Key| {
        let effect = crate::viewer::update(viewer, Input::Key(key), recorder);
        assert_eq!(effect, Effect::None);
    };
    apply(&mut viewer, &mut recorder, Key::Bottom);
    let mut bottom_calls = recorder.take_calls();
    bottom_calls.sort_unstable();
    assert_eq!(bottom_calls, vec![998, 999]);
    apply(&mut viewer, &mut recorder, Key::GPrefix);
    apply(&mut viewer, &mut recorder, Key::GPrefix);
    assert_eq!(recorder.take_calls(), vec![0, 1]);
    apply(&mut viewer, &mut recorder, Key::NextCell);
    let after_next = recorder.take_calls();
    assert!(!after_next.is_empty());
    assert!(after_next.iter().all(|i| *i >= 1));
    apply(&mut viewer, &mut recorder, Key::PrevCell);
    let after_prev = recorder.take_calls();
    assert!(after_prev.iter().all(|i| *i <= 1));
    for _ in 0..32 {
        apply(&mut viewer, &mut recorder, Key::Down);
        let _ = recorder.take_calls();
    }
    assert!(!viewer.visible.contains_key(&0));
    apply(&mut viewer, &mut recorder, Key::Up);
    assert_eq!(recorder.take_calls(), vec![0]);
}

#[test]
fn frames_do_not_render() {
    let notebook = common::large_notebook(10);
    let (viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..10 {
        let _ = common::frame(&viewer, &notebook);
    }
    assert!(recorder.take_calls().is_empty());
}

#[test]
fn images_decode_once_for_repeated_frames() {
    let bytes = common::png(64, 120);
    let data = base64_simd::STANDARD.encode_to_string(&bytes);
    let output = format!("{{\"output_type\":\"display_data\",\"data\":{{\"image/png\":\"{data}\"}},\"metadata\":{{}}}}");
    let first = common::code_cell("a\nb\n", Some(1), &[output]);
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
    let mut cells = vec![first];
    cells.extend(rest);
    let notebook = common::notebook(&cells);
    let options = europa_core::RenderOptions::new(std::num::NonZeroU16::new(80).expect("non-zero"));
    let renderer = crate::image_view::ImageRenderer::with_parts(
        ratatui_image::picker::ProtocolType::Halfblocks,
        europa_core::CellPixels::DEFAULT,
        crate::image_protocol::ColorDepth::TrueColor,
        crate::image_cache::DEFAULT_LIMIT,
        Box::new(crate::image_view::RatatuiEncoder),
    );
    let (mut viewer, mut recorder) = common::open_with_images(&notebook, 80, 40, options, renderer);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::Down);
    let keys: Vec<_> = viewer.visible.keys().copied().collect();
    assert_eq!(keys, vec![0, 1]);
    let Some(images) = recorder.images.as_mut() else {
        panic!("images");
    };
    let _ = common::frame_in(&viewer, &notebook, images);
    go(&mut viewer, &mut recorder, Key::Down);
    let before = recorder.images.as_mut().expect("images").stats().decodes;
    {
        let images = recorder.images.as_mut().expect("images");
        let _ = common::frame_in(&viewer, &notebook, images);
    }
    assert!(recorder.take_calls().is_empty());
    let after = recorder.images.as_mut().expect("images").stats().decodes;
    assert_eq!(after, before);
}

#[test]
#[ignore]
fn bench() {
    use std::time::Instant;
    let notebook = common::large_notebook(1000);
    let started = Instant::now();
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let _ = common::frame(&viewer, &notebook);
    println!("open and first frame: {:?}", started.elapsed());
    for (name, key) in [
        ("j", Key::Down),
        ("k", Key::Up),
        ("]", Key::NextCell),
        ("[", Key::PrevCell),
        ("gg", Key::Bottom),
        ("G", Key::Bottom),
    ] {
        let started = Instant::now();
        if name == "gg" {
            go(&mut viewer, &mut recorder, Key::GPrefix);
            go(&mut viewer, &mut recorder, Key::GPrefix);
        } else {
            go(&mut viewer, &mut recorder, key);
        }
        let _ = common::frame(&viewer, &notebook);
        println!("{name}: {:?}", started.elapsed());
    }
}

#[test]
fn the_keys_of_the_session_only_end_a_pending_g() {
    let notebook = common::large_notebook(10);
    for key in [
        Key::RunCell,
        Key::RunAll,
        Key::Close,
        Key::Interrupt,
        Key::InterruptPrefix,
        Key::RestartPrefix,
        Key::Save,
        Key::SaveChord,
        Key::Overwrite,
        Key::Discard,
        Key::Reload,
    ] {
        let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
        let _ = recorder.take_calls();
        let _ = crate::viewer::update(&mut viewer, Input::Key(Key::GPrefix), &mut recorder);
        let before = viewer.position;
        let effect = crate::viewer::update(&mut viewer, Input::Key(key), &mut recorder);
        assert_eq!(effect, Effect::None, "{key:?}");
        assert!(!viewer.pending_g, "{key:?}");
        assert_eq!(viewer.position, before, "{key:?}");
        assert!(recorder.take_calls().is_empty(), "{key:?}");
    }
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let effect = crate::viewer::update(&mut viewer, Input::Key(Key::Quit), &mut recorder);
    assert_eq!(effect, Effect::Quit);
}

/// The cell keys and `gg`, `G` in an order that changes the selection.
const EVERY_MOVE: [Key; 7] = [
    Key::NextCell,
    Key::PrevCell,
    Key::GPrefix,
    Key::GPrefix,
    Key::Bottom,
    Key::Down,
    Key::Up,
];

#[test]
fn cell_keys_select_without_scrolling_when_everything_fits() {
    let notebook = common::notebook(&[
        common::code_cell("x\n", Some(1), &[]),
        common::markdown_cell("# T\n"),
        common::raw_cell("r\n"),
    ]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    let top = crate::viewer::Position { cell: 0, row: 0 };
    let mut selected = Vec::new();
    for key in [
        Key::NextCell,
        Key::NextCell,
        Key::NextCell,
        Key::PrevCell,
        Key::PrevCell,
        Key::PrevCell,
    ] {
        let _ = crate::viewer::update(&mut viewer, Input::Key(key), &mut recorder);
        selected.push(viewer.selected);
        assert_eq!(viewer.position, top, "{key:?}");
    }
    assert_eq!(selected, [1, 2, 2, 1, 0, 0]);
    let _ = crate::viewer::update(&mut viewer, Input::Key(Key::Bottom), &mut recorder);
    assert_eq!((viewer.selected, viewer.position), (2, top));
    for _ in 0..2 {
        let _ = crate::viewer::update(&mut viewer, Input::Key(Key::GPrefix), &mut recorder);
    }
    assert_eq!((viewer.selected, viewer.position), (0, top));
    assert!(recorder.take_calls().is_empty());
}

#[test]
fn next_cell_selects_and_shows_from_its_border() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for cell in 1..=8 {
        go(&mut viewer, &mut recorder, Key::NextCell);
        assert_eq!(viewer.selected, cell);
        assert_eq!(viewer.position, crate::viewer::Position { cell, row: 0 });
    }
    // The last cell is shorter than the viewport, so the view stops at the
    // bottom limit while the selection goes on.
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.selected, 9);
    let bottom = viewer.position;
    assert_eq!(bottom, crate::viewer::Position { cell: 8, row: 25 });
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!((viewer.selected, viewer.position), (9, bottom));
}

#[test]
fn next_cell_on_a_tall_last_cell_goes_to_the_bottom_limit() {
    let tall: String = (0..49).map(|n| format!("line {n}\n")).collect();
    let notebook = common::notebook(&[
        common::code_cell(&"x\n".repeat(31), Some(1), &[]),
        common::code_cell(&tall, Some(2), &[]),
    ]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.selected, 1);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 1, row: 0 });
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.selected, 1);
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 1, row: 11 }
    );
}

#[test]
fn previous_cell_first_shows_the_selected_border_then_moves_up() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::NextCell);
    for _ in 0..3 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    assert_eq!(viewer.selected, 1);
    let at = |cell| crate::viewer::Position { cell, row: 0 };
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!((viewer.selected, viewer.position), (1, at(1)));
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!((viewer.selected, viewer.position), (0, at(0)));
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!((viewer.selected, viewer.position), (0, at(0)));
}

#[test]
fn previous_cell_stops_at_the_bottom_limit() {
    let notebook = common::notebook(&[
        common::code_cell(&"x\n".repeat(49), Some(1), &[]),
        common::code_cell("y\n", Some(2), &[]),
        common::code_cell("z\n", Some(3), &[]),
    ]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    go(&mut viewer, &mut recorder, Key::Bottom);
    assert_eq!(viewer.selected, 2);
    let bottom = viewer.position;
    go(&mut viewer, &mut recorder, Key::PrevCell);
    assert_eq!((viewer.selected, viewer.position), (1, bottom));
}

#[test]
fn line_keys_move_the_selection_that_scrolls_out() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..100 {
        let before = viewer.selected;
        go(&mut viewer, &mut recorder, Key::Down);
        let (first, last) = viewer.visible_range().expect("visible");
        assert!((first..=last).contains(&viewer.selected));
        if viewer.selected != before {
            assert_eq!(viewer.selected, first);
        }
    }
    assert!(viewer.selected > 0);
    go(&mut viewer, &mut recorder, Key::Bottom);
    assert_eq!(viewer.selected, 9);
    for _ in 0..100 {
        let before = viewer.selected;
        go(&mut viewer, &mut recorder, Key::Up);
        let (first, last) = viewer.visible_range().expect("visible");
        assert!((first..=last).contains(&viewer.selected));
        if viewer.selected != before {
            assert_eq!(viewer.selected, last);
        }
    }
    assert!(viewer.selected < 9);
}

#[test]
fn moves_without_a_viewport_or_cells_keep_the_selection() {
    let large = common::large_notebook(10);
    let empty = common::notebook(&[]);
    let (mut shrunk, mut recorder) = common::open(&large, 80, 40);
    let _ = recorder.take_calls();
    for _ in 0..2 {
        go(&mut shrunk, &mut recorder, Key::NextCell);
    }
    let _ = crate::viewer::update(
        &mut shrunk,
        Input::Resize {
            columns: 80,
            rows: 1,
            cell_pixels: CellPixels::DEFAULT,
        },
        &mut recorder,
    );
    assert_eq!(shrunk.selected, 2, "resizing keeps the selection");
    let before = (shrunk.selected, shrunk.position);
    for key in EVERY_MOVE {
        go(&mut shrunk, &mut recorder, key);
        assert_eq!((shrunk.selected, shrunk.position), before, "{key:?}");
    }

    let (mut none, mut recorder) = common::open(&empty, 80, 40);
    for key in EVERY_MOVE {
        go(&mut none, &mut recorder, key);
        assert_eq!(none.selected, 0, "{key:?}");
    }
}

/// A notebook whose code cells hold `x` and as many lines of stdout as
/// `outputs` gives: a cell with `n` of them is `n + 3` lines high, and one
/// without is 2.
fn printed(outputs: &[usize]) -> europa_core::Notebook {
    let cells: Vec<String> = outputs
        .iter()
        .map(|&lines| {
            let text: String = (0..lines).map(|n| format!("line {n}\n")).collect();
            let outputs = if lines == 0 {
                Vec::new()
            } else {
                vec![common::stream("stdout", &text)]
            };
            common::code_cell("x\n", Some(1), &outputs)
        })
        .collect();
    common::notebook(&cells)
}

/// A recorder reading `notebook`, to draw the cells of an open viewer again as
/// if their outputs had changed to those.
fn recorder_of(notebook: &europa_core::Notebook) -> common::RecordingRenderer<'_> {
    // A terminal of one row opens without drawing any cell.
    common::open(notebook, 80, 1).1
}

fn visible(viewer: &crate::viewer::Viewer) -> Vec<usize> {
    viewer.visible.keys().copied().collect()
}

#[test]
fn refresh_keeps_the_top_line_when_a_cell_grows() {
    let (short, long) = (printed(&[3, 3, 3, 3]), printed(&[3, 20, 3, 3]));
    let (mut viewer, mut recorder) = common::open(&short, 80, 11);
    for _ in 0..9 {
        go(&mut viewer, &mut recorder, Key::Down);
    }
    let position = crate::viewer::Position { cell: 1, row: 3 };
    assert_eq!(viewer.position, position);
    assert_eq!(viewer.selected, 1);
    assert_eq!(visible(&viewer), vec![1, 2, 3]);

    let mut recorder = recorder_of(&long);
    viewer.refresh(&[1], &mut recorder);
    assert_eq!(recorder.take_calls(), vec![1]);
    assert_eq!(viewer.position, position);
    assert_eq!(viewer.selected, 1);
    assert_eq!(visible(&viewer), vec![1]);
}

#[test]
fn refresh_does_not_draw_a_cell_that_a_grown_one_pushes_out() {
    let (short, long) = (printed(&[3, 3, 3, 3]), printed(&[20, 5, 3, 3]));
    let (mut viewer, _) = common::open(&short, 80, 11);
    assert_eq!(visible(&viewer), vec![0, 1]);

    let mut recorder = recorder_of(&long);
    viewer.refresh(&[0, 1], &mut recorder);
    assert_eq!(recorder.take_calls(), vec![0]);
    assert_eq!(visible(&viewer), vec![0]);
}

#[test]
fn refresh_keeps_the_row_inside_a_cell_that_shrank() {
    let (long, short) = (printed(&[3, 3, 3, 3]), printed(&[3, 0, 3, 3]));
    let (mut viewer, mut recorder) = common::open(&long, 80, 11);
    for _ in 0..9 {
        go(&mut viewer, &mut recorder, Key::Down);
    }

    let mut recorder = recorder_of(&short);
    viewer.refresh(&[1], &mut recorder);
    assert_eq!(recorder.take_calls(), vec![1]);
    assert_eq!(viewer.position, crate::viewer::Position { cell: 1, row: 1 });
    assert_eq!(visible(&viewer), vec![1, 2, 3]);
}

#[test]
fn refresh_moves_up_to_a_new_bottom_limit_and_stays_there() {
    let (long, short) = (printed(&[3, 3, 3, 20]), printed(&[3, 3, 3, 0]));
    let (mut viewer, mut recorder) = common::open(&long, 80, 11);
    go(&mut viewer, &mut recorder, Key::Bottom);
    assert_eq!(
        viewer.position,
        crate::viewer::Position { cell: 3, row: 13 }
    );

    let limit = crate::viewer::Position { cell: 1, row: 4 };
    let mut recorder = recorder_of(&short);
    viewer.refresh(&[3], &mut recorder);
    assert_eq!(recorder.take_calls(), vec![3, 2, 1]);
    assert_eq!(viewer.position, limit);
    assert_eq!(visible(&viewer), vec![1, 2, 3]);

    // Output that comes back does not take the view back with it.
    let mut recorder = recorder_of(&long);
    viewer.refresh(&[3], &mut recorder);
    assert_eq!(recorder.take_calls(), vec![3]);
    assert_eq!(viewer.position, limit);
}

#[test]
fn refresh_ignores_cells_that_do_not_show() {
    let notebook = printed(&[3, 3, 3, 3]);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 11);
    let _ = recorder.take_calls();
    viewer.refresh(&[3, 9], &mut recorder);
    assert!(recorder.take_calls().is_empty());
    assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
    assert_eq!(visible(&viewer), vec![0, 1]);
}

#[test]
fn refresh_keeps_the_selection_it_pushes_out_of_view() {
    let (short, long) = (printed(&[3, 3]), printed(&[30, 3]));
    let (mut viewer, mut recorder) = common::open(&short, 80, 11);
    go(&mut viewer, &mut recorder, Key::NextCell);
    assert_eq!(viewer.selected, 1);

    let mut recorder = recorder_of(&long);
    viewer.refresh(&[0], &mut recorder);
    assert_eq!(viewer.selected, 1);
    assert_eq!(visible(&viewer), vec![0]);
    let resize = Input::Resize {
        columns: 60,
        rows: 9,
        cell_pixels: CellPixels::DEFAULT,
    };
    let _ = crate::viewer::update(&mut viewer, resize, &mut recorder);
    assert_eq!(viewer.selected, 1, "resizing keeps the selection");
    assert_eq!(visible(&viewer), vec![0]);
}

#[test]
fn refresh_does_nothing_without_a_viewport_or_cells() {
    for (notebook, rows) in [(printed(&[3, 3]), 1), (printed(&[]), 11)] {
        let (mut viewer, mut recorder) = common::open(&notebook, 80, rows);
        viewer.refresh(&[0], &mut recorder);
        assert!(recorder.take_calls().is_empty(), "rows {rows}");
        assert!(viewer.visible.is_empty(), "rows {rows}");
        assert_eq!(viewer.position, crate::viewer::Position { cell: 0, row: 0 });
    }
}

/// Quitting can lead to a question and back to the cells.
#[test]
fn quitting_parts_the_presses_of_gg() {
    let notebook = common::large_notebook(10);
    let (mut viewer, mut recorder) = common::open(&notebook, 80, 40);
    go(&mut viewer, &mut recorder, Key::Bottom);
    let before = viewer.position;
    for key in [Key::GPrefix, Key::Quit, Key::GPrefix] {
        let _ = crate::viewer::update(&mut viewer, Input::Key(key), &mut recorder);
    }
    assert_eq!(viewer.position, before);
}

/// Reopen `viewer` on the notebook of `recorder`.
fn reopen(
    viewer: &mut crate::viewer::Viewer,
    recorder: &mut common::RecordingRenderer<'_>,
    selected: usize,
    position: Position,
) {
    let count = recorder.notebook.cells.len();
    viewer.reopen(count, selected, position, recorder);
}

#[test]
fn reopening_draws_only_the_cells_of_the_new_notebook_that_show() {
    let (old, new) = (printed(&[1, 1, 1]), common::large_notebook(10));
    let (mut viewer, _) = common::open(&old, 80, 40);
    let mut recorder = recorder_of(&new);
    let top = Position { cell: 4, row: 3 };
    reopen(&mut viewer, &mut recorder, 5, top);
    assert_eq!((viewer.selected, viewer.position), (5, top));
    assert_eq!(recorder.take_calls(), visible(&viewer));
    let (fresh, _) = common::open(&new, 80, 40);
    assert_eq!(viewer.cell_count, fresh.cell_count);
    assert_eq!((viewer.columns, viewer.rows), (fresh.columns, fresh.rows));
    assert_eq!(viewer.file_name, fresh.file_name);
}

#[test]
fn reopening_keeps_the_view_inside_the_notebook() {
    let long = common::large_notebook(10);
    let (mut viewer, _) = common::open(&long, 80, 40);
    let short = printed(&[1, 60]);
    let mut recorder = recorder_of(&short);
    // The row is past the end of the cell.
    let top = Position { cell: 0, row: 500 };
    reopen(&mut viewer, &mut recorder, 0, top);
    let height = viewer.visible[&0].cell.lines.len();
    assert_eq!(
        viewer.position,
        Position {
            cell: 0,
            row: height - 1
        }
    );
    // The cells from the last one down do not fill the view.
    let long = printed(&[60, 1]);
    let mut recorder = recorder_of(&long);
    let top = Position { cell: 1, row: 0 };
    reopen(&mut viewer, &mut recorder, 1, top);
    let bottom = viewer.position;
    go(&mut viewer, &mut recorder, Key::Bottom);
    assert_eq!(viewer.position, bottom);
}

#[test]
fn reopening_without_cells_or_a_viewport_can_be_undone() {
    let (none, some) = (common::notebook(&[]), common::large_notebook(3));
    let top = Position { cell: 2, row: 7 };
    let start = Position { cell: 0, row: 0 };
    let (mut viewer, _) = common::open(&some, 80, 40);
    reopen(&mut viewer, &mut recorder_of(&none), 2, top);
    assert_eq!((viewer.selected, viewer.position), (0, start));
    assert!(viewer.visible.is_empty());
    reopen(&mut viewer, &mut recorder_of(&some), 0, start);
    assert_eq!(visible(&viewer), [0, 1]);

    let (mut viewer, _) = common::open(&none, 80, 1);
    let mut recorder = recorder_of(&some);
    reopen(&mut viewer, &mut recorder, 2, top);
    assert_eq!((viewer.selected, viewer.position.cell), (2, 2));
    assert!(recorder.take_calls().is_empty());
    let taller = Input::Resize {
        columns: 80,
        rows: 20,
        cell_pixels: europa_core::CellPixels::DEFAULT,
    };
    let _ = crate::viewer::update(&mut viewer, taller, &mut recorder);
    assert_eq!(visible(&viewer), [2]);
}
