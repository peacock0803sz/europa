//! Key mapping for the first screen.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::keymap::key_from;
use crate::viewer::Key;

fn press(code: KeyCode) -> Option<Key> {
    key_from(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn quit_keys_end_the_viewer() {
    assert_eq!(press(KeyCode::Char('q')), Some(Key::Quit));
    assert_eq!(press(KeyCode::Char('Q')), Some(Key::Quit));
}

#[test]
fn ctrl_c_and_i_are_the_keys_that_interrupt() {
    for modifiers in [
        KeyModifiers::CONTROL,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ] {
        for c in ['c', 'C'] {
            let event = crate::tests::common::key_with(KeyCode::Char(c), modifiers);
            assert_eq!(key_from(event), Some(Key::Interrupt), "{c} {modifiers:?}");
        }
    }
    assert_eq!(press(KeyCode::Char('i')), Some(Key::InterruptPrefix));
    for (code, modifiers) in [
        (KeyCode::Char('i'), KeyModifiers::ALT),
        (KeyCode::Char('i'), KeyModifiers::CONTROL),
        (KeyCode::Char('I'), KeyModifiers::SHIFT),
    ] {
        let event = crate::tests::common::key_with(code, modifiers);
        assert_eq!(key_from(event), Some(Key::Other), "{code:?} {modifiers:?}");
    }
}

#[test]
fn zero_is_the_key_that_restarts() {
    assert_eq!(press(KeyCode::Char('0')), Some(Key::RestartPrefix));
    for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
        let event = crate::tests::common::key_with(KeyCode::Char('0'), modifiers);
        assert_eq!(key_from(event), Some(Key::Other), "{modifiers:?}");
    }
}

#[test]
fn run_and_close_keys_have_their_own_meaning() {
    assert_eq!(press(KeyCode::Char('r')), Some(Key::RunCell));
    assert_eq!(press(KeyCode::Char('R')), Some(Key::RunAll));
    assert_eq!(
        key_from(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT)),
        Some(Key::RunAll)
    );
    assert_eq!(press(KeyCode::Esc), Some(Key::Close));
    for (code, modifiers) in [
        (KeyCode::Char('r'), KeyModifiers::ALT),
        (KeyCode::Char('r'), KeyModifiers::CONTROL),
        (KeyCode::Char('R'), KeyModifiers::ALT),
        (KeyCode::Esc, KeyModifiers::ALT),
    ] {
        let event = crate::tests::common::key_with(code, modifiers);
        assert_eq!(key_from(event), Some(Key::Other), "{code:?} {modifiers:?}");
    }
    let release = KeyEvent::new_with_kind(
        KeyCode::Char('r'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert_eq!(key_from(release), None);
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('r'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert_eq!(key_from(repeat), Some(Key::RunCell));
}

#[test]
fn other_keys_do_nothing() {
    for code in [KeyCode::Char('x'), KeyCode::Enter] {
        assert_eq!(press(code), Some(Key::Other), "{code:?}");
    }
}

#[test]
fn release_is_ignored_but_repeat_is_read() {
    let release = KeyEvent::new_with_kind(
        KeyCode::Char('q'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert_eq!(key_from(release), None);
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('q'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert_eq!(key_from(repeat), Some(Key::Quit));
}

#[test]
fn alt_quit_is_not_quit() {
    assert_eq!(
        key_from(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT)),
        Some(Key::Other)
    );
}

#[test]
fn movement_keys_map_to_moves() {
    assert_eq!(press(KeyCode::Char('j')), Some(Key::Down));
    assert_eq!(press(KeyCode::Down), Some(Key::Down));
    assert_eq!(press(KeyCode::Char('k')), Some(Key::Up));
    assert_eq!(press(KeyCode::Up), Some(Key::Up));
    assert_eq!(press(KeyCode::Char(']')), Some(Key::NextCell));
    assert_eq!(press(KeyCode::Char('[')), Some(Key::PrevCell));
    assert_eq!(press(KeyCode::Char('g')), Some(Key::GPrefix));
    assert_eq!(press(KeyCode::Char('G')), Some(Key::Bottom));
    assert_eq!(
        key_from(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT)),
        Some(Key::Bottom)
    );
}

#[test]
fn modified_movement_keys_do_nothing() {
    for (code, modifiers) in [
        (KeyCode::Char('j'), KeyModifiers::ALT),
        (KeyCode::Char('j'), KeyModifiers::CONTROL),
        (KeyCode::Char('g'), KeyModifiers::ALT),
    ] {
        let event = crate::tests::common::key_with(code, modifiers);
        assert_eq!(key_from(event), Some(Key::Other), "{code:?} {modifiers:?}");
    }
}

#[test]
fn repeat_moves_but_release_does_not() {
    let repeat =
        KeyEvent::new_with_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert_eq!(key_from(repeat), Some(Key::Down));
    let release = KeyEvent::new_with_kind(
        KeyCode::Char('j'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert_eq!(key_from(release), None);
}

#[test]
fn s_and_ctrl_s_are_the_keys_that_save() {
    assert_eq!(press(KeyCode::Char('s')), Some(Key::Save));
    for modifiers in [
        KeyModifiers::CONTROL,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ] {
        for c in ['s', 'S'] {
            let event = crate::tests::common::key_with(KeyCode::Char(c), modifiers);
            assert_eq!(key_from(event), Some(Key::SaveChord), "{c} {modifiers:?}");
        }
    }
    for (code, modifiers) in [
        (KeyCode::Char('S'), KeyModifiers::SHIFT),
        (KeyCode::Char('s'), KeyModifiers::ALT),
        (
            KeyCode::Char('s'),
            KeyModifiers::ALT | KeyModifiers::CONTROL,
        ),
    ] {
        let event = crate::tests::common::key_with(code, modifiers);
        assert_eq!(key_from(event), Some(Key::Other), "{code:?} {modifiers:?}");
    }
}

#[test]
fn the_keys_that_answer_a_question_are_lowercase_and_plain() {
    for (c, key) in [
        ('o', Key::Overwrite),
        ('d', Key::Discard),
        ('l', Key::Reload),
    ] {
        assert_eq!(press(KeyCode::Char(c)), Some(key));
        for (code, modifiers) in [
            (KeyCode::Char(c.to_ascii_uppercase()), KeyModifiers::SHIFT),
            (KeyCode::Char(c), KeyModifiers::ALT),
            (KeyCode::Char(c), KeyModifiers::CONTROL),
        ] {
            let event = crate::tests::common::key_with(code, modifiers);
            assert_eq!(key_from(event), Some(Key::Other), "{code:?} {modifiers:?}");
        }
    }
}
