//! Wrapping and scrolling of a message.

use crate::message::Message;

fn texts(message: &Message) -> Vec<String> {
    message
        .lines
        .iter()
        .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
        .collect()
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

#[test]
fn wraps_to_the_width_and_keeps_blank_lines() {
    let message = Message::new("alpha beta gamma\n\nend".to_owned(), 10, 24);
    assert_eq!(texts(&message), ["alpha beta", " gamma", "", "end"]);
    assert_eq!(message.top, 0);
}

#[test]
fn scrolls_a_line_at_a_time_down_to_the_last_screen() {
    let mut message = Message::new(numbered(31), 80, 24);
    assert_eq!(message.lines.len(), 31);
    message.scroll(false, 24);
    assert_eq!(message.top, 0);
    for expected in 1..=8 {
        message.scroll(true, 24);
        assert_eq!(message.top, expected);
    }
    message.scroll(true, 24);
    assert_eq!(message.top, 8, "the last line stays at the bottom");
    message.scroll(false, 24);
    assert_eq!(message.top, 7);
}

#[test]
fn a_short_message_or_a_screen_without_room_does_not_scroll() {
    for (count, rows) in [(2, 24), (5, 1), (0, 24)] {
        let mut message = Message::new(numbered(count), 80, rows);
        message.scroll(true, rows);
        message.scroll(false, rows);
        assert_eq!(message.top, 0, "{count} lines, {rows} rows");
    }
}

#[test]
fn resizing_wraps_again_and_keeps_the_top_in_range() {
    let text: String = (10..41).map(|n| format!("line number {n}\n")).collect();
    let mut message = Message::new(text, 80, 24);
    for _ in 0..8 {
        message.scroll(true, 24);
    }
    message.resize(8, 24);
    assert_eq!(message.lines.len(), 62);
    assert_eq!(message.top, 8);
    message.resize(80, 80);
    assert_eq!(message.lines.len(), 31);
    assert_eq!(message.top, 0);
}

#[test]
fn control_characters_become_pictures() {
    let message = Message::new("a\u{1b}[31mb\u{7}".to_owned(), 80, 24);
    let shown = texts(&message).concat();
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    assert!(shown.contains('\u{241b}'), "{shown:?}");
}
