//! From terminal key events to viewer keys.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::viewer::Key;

/// Turn a key event into a viewer key.
pub(crate) fn key_from(event: KeyEvent) -> Option<Key> {
    if event.kind == KeyEventKind::Release {
        return None;
    }
    if matches!(event.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && event.modifiers.contains(KeyModifiers::CONTROL)
    {
        return Some(Key::Interrupt);
    }
    if matches!(event.code, KeyCode::Char('s') | KeyCode::Char('S'))
        && event.modifiers.contains(KeyModifiers::CONTROL)
        && !event.modifiers.contains(KeyModifiers::ALT)
    {
        return Some(Key::SaveChord);
    }
    if event.modifiers.contains(KeyModifiers::CONTROL)
        || event.modifiers.contains(KeyModifiers::ALT)
    {
        return Some(Key::Other);
    }
    match event.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => Some(Key::Quit),
        KeyCode::Char('r') => Some(Key::RunCell),
        KeyCode::Char('R') => Some(Key::RunAll),
        KeyCode::Char('s') => Some(Key::Save),
        KeyCode::Char('o') => Some(Key::Overwrite),
        KeyCode::Char('d') => Some(Key::Discard),
        KeyCode::Char('l') => Some(Key::Reload),
        KeyCode::Esc => Some(Key::Close),
        KeyCode::Char('j') | KeyCode::Char('J') | KeyCode::Down => Some(Key::Down),
        KeyCode::Char('k') | KeyCode::Char('K') | KeyCode::Up => Some(Key::Up),
        KeyCode::Char(']') => Some(Key::NextCell),
        KeyCode::Char('[') => Some(Key::PrevCell),
        KeyCode::Char('g') => Some(Key::GPrefix),
        KeyCode::Char('G') => Some(Key::Bottom),
        KeyCode::Char('i') => Some(Key::InterruptPrefix),
        KeyCode::Char('0') => Some(Key::RestartPrefix),
        _ => Some(Key::Other),
    }
}
