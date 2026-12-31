mod common;

use std::num::{NonZeroU16, NonZeroUsize};

use europa_core::Style;
use europa_render::{render_markdown, render_outputs};

fn show(markdown: &str) -> (europa_core::RenderedCell, Vec<String>) {
    let data = serde_json::to_string(&serde_json::json!({
        "text/markdown": markdown,
        "text/plain": "<IPython.core.display.Markdown object>"
    }))
    .expect("data");
    render(&data)
}

fn render(data: &str) -> (europa_core::RenderedCell, Vec<String>) {
    let cell = render_outputs(&[common::display(data)], &common::opts(80));
    let texts = common::texts(&cell);
    common::assert_lines_are_well_formed(&cell);
    (cell, texts)
}

fn show_with(
    markdown: &str,
    options: &europa_core::RenderOptions,
) -> (europa_core::RenderedCell, Vec<String>) {
    let data = serde_json::to_string(&serde_json::json!({
        "text/markdown": markdown,
        "text/plain": "<IPython.core.display.Markdown object>"
    }))
    .expect("data");
    let cell = render_outputs(&[common::display(&data)], options);
    let texts = common::texts(&cell);
    common::assert_lines_are_well_formed(&cell);
    (cell, texts)
}

fn style_at(cell: &europa_core::RenderedCell, line: usize, col: usize) -> Style {
    let mut seen = 0;
    for span in &cell.lines[line].spans {
        let len = span.text.chars().count();
        if col < seen + len {
            return span.style;
        }
        seen += len;
    }
    panic!("column {col} out of line {line}");
}

#[test]
fn headings_and_emphasis_have_styles() {
    let (cell, texts) = show("# Title\n\nSome **bold** and *italic* text.");
    assert_eq!(texts, ["Title", "", "Some bold and italic text."]);
    let title = style_at(&cell, 0, 0);
    assert!(title.bold && title.underline, "{title:?}");
    let body: String = cell.lines[2]
        .spans
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    let bold_col = body.find("bold").expect("bold");
    assert!(style_at(&cell, 2, bold_col).bold);
    let italic_col = body.find("italic").expect("italic");
    assert!(style_at(&cell, 2, italic_col).italic);
    let (cell, _) = show("## A");
    assert!(style_at(&cell, 0, 0).bold);
    for level in ["### A", "#### A", "##### A", "###### A"] {
        let (cell, _) = show(level);
        let style = style_at(&cell, 0, 0);
        assert!(style.bold && style.dim, "{level} -> {style:?}");
    }
    let (cell, texts) = show("~~x~~");
    assert_eq!(texts, ["x"]);
    assert!(style_at(&cell, 0, 0).strikethrough);
}

#[test]
fn soft_breaks_join_and_hard_breaks_split() {
    let (_, texts) = show("one\ntwo\n\nthree  \nfour\n\nfive\\\nsix");
    assert_eq!(texts, ["one two", "", "three", "four", "", "five", "six"]);
}

#[test]
fn math_footnote_and_task_marks_stay_as_written() {
    let (_, texts) = show("$x^2$ and $$y$$");
    assert_eq!(texts, ["$x^2$ and $$y$$"]);
    let (_, texts) = show("[^1] stays");
    assert_eq!(texts, ["[^1] stays"]);
    let (_, texts) = show("- [ ] a");
    assert!(texts.concat().contains("[ ]"), "{texts:?}");
}

#[test]
fn empty_markdown_shows_nothing() {
    for markdown in ["", "   ", "\n\n"] {
        let (_, texts) = show(markdown);
        assert!(texts.is_empty(), "{markdown:?}: {texts:?}");
    }
}

#[test]
fn escape_sequences_vanish_without_styling() {
    let (cell, texts) = show("a\u{1b}[31mb\u{7}c");
    assert_eq!(texts, ["abc"]);
    assert_eq!(style_at(&cell, 0, 0), Style::default());
}

#[test]
fn a_string_sequence_without_an_end_stops_at_the_line() {
    let (_, texts) = show("```\na\u{1b}]0;title\nb\n```");
    assert_eq!(texts, ["a", "b"]);
}

#[test]
fn escape_sequences_vanish_from_table_cells() {
    let (_, texts) = show("| h |\n|---|\n| a\u{1b}[31mb `c\u{1b}[1md` |");
    assert_eq!(texts[2], "ab cd");
    assert!(!texts.concat().contains('\u{1b}'), "{texts:?}");
}

#[test]
fn carriage_returns_become_soft_breaks() {
    let (_, texts) = show("a\rb");
    assert_eq!(texts, ["a b"]);
}

#[test]
fn inline_code_has_background_only_on_code() {
    let (cell, texts) = show("a `x = 1` b");
    assert_eq!(texts, ["a x = 1 b"]);
    assert_eq!(
        common::code_bg(&cell.lines[0]),
        vec![
            ("a ".to_owned(), None),
            ("x = 1".to_owned(), Some(europa_core::Color::Indexed(236))),
            (" b".to_owned(), None),
        ]
    );
    for span in &cell.lines[0].spans {
        assert_eq!(span.style.fg, None, "{span:?}");
    }
}

#[test]
fn fenced_code_keeps_breaks_and_fill() {
    let (cell, texts) = show("```py\nif x:\n    y\n\nz\n```");
    assert_eq!(texts, ["if x:", "    y", "", "z"]);
    assert!(!texts.concat().contains("py"), "{texts:?}");
    for line in &cell.lines {
        assert_eq!(
            line.fill,
            Some(europa_core::Color::Indexed(236)),
            "{line:?}"
        );
    }
    let (light, _) = show_with("```py\nif x:\n    y\n\nz\n```", &common::light(80));
    for line in &light.lines {
        assert_eq!(
            line.fill,
            Some(europa_core::Color::Indexed(254)),
            "{line:?}"
        );
    }
    assert_eq!(light.lines.len(), cell.lines.len());
}

#[test]
fn long_code_lines_wrap_with_fill() {
    let (cell, texts) = show_with("```\n012345678901\n```", &common::opts(10));
    assert!(texts.len() > 1, "{texts:?}");
    for line in &cell.lines {
        assert_eq!(line.fill, Some(europa_core::Color::Indexed(236)));
    }
}

#[test]
fn code_in_lists_is_filled_with_indent() {
    let (cell, texts) = show("- a\n\n  ```\n  c\n  ```\n");
    assert!(texts.iter().any(|line| line.contains('c')), "{texts:?}");
    let line = cell
        .lines
        .iter()
        .find(|line| line.spans.iter().any(|span| span.text.contains('c')))
        .expect("code line");
    assert_eq!(line.fill, Some(europa_core::Color::Indexed(236)));
    assert!(line.spans[0].text.starts_with(' '));
}

#[test]
fn bullets_and_numbers_render_one_line_each() {
    let (_, texts) = show("- a\n- b\n- c");
    assert_eq!(texts, ["\u{2023} a", "\u{2023} b", "\u{2023} c"]);
    let (_, texts) = show("3. a\n4. b");
    assert_eq!(texts, ["3. a", "4. b"]);
    let (_, texts) = show("- a\n\n- b");
    assert_eq!(texts, ["\u{2023} a", "", "\u{2023} b"]);
}

#[test]
fn nested_items_indent_with_depth_marks() {
    let (_, texts) = show("- a\n  - b\n    - c\n      - d");
    assert_eq!(
        texts,
        [
            "\u{2023} a",
            "  \u{25aa} b",
            "    \u{25b8} c",
            "      \u{25b8} d",
        ]
    );
    let (_, texts) = show("- a\n  - b");
    assert_eq!(texts, ["\u{2023} a", "  \u{25aa} b"]);
}

#[test]
fn long_items_wrap_with_indent() {
    let (cell, texts) = show_with(&format!("- {}", "x".repeat(30)), &common::opts(20));
    assert!(texts.len() > 1, "{texts:?}");
    for line in texts.iter().skip(1) {
        assert!(line.starts_with("  "), "{line:?}");
    }
    let _ = cell;
}

#[test]
fn quotes_keep_marks_on_every_line() {
    let (cell, texts) = show("> q");
    assert_eq!(texts, ["\u{254f} q"]);
    assert!(style_at(&cell, 0, 0).dim);
    let (_, texts) = show_with("> a\n>\n> b", &common::opts(80));
    assert_eq!(texts, ["\u{254f} a", "\u{254f}", "\u{254f} b"]);
    let long = format!("> {}", "y".repeat(30));
    let (_, texts) = show_with(&long, &common::opts(10));
    assert!(texts.len() > 1);
    for line in &texts {
        assert!(line.starts_with("\u{254f} "), "{line:?}");
    }
}

#[test]
fn links_show_targets_after_words() {
    let (cell, texts) = show("[docs](https://example.com)");
    assert_eq!(texts, ["docs (https://example.com)"]);
    let spans = common::styled(&cell.lines[0]);
    assert_eq!(spans.len(), 3);
    assert!(spans[0].1.underline);
    assert!(!spans[0].1.dim);
    assert_eq!(spans[1], (" ".to_owned(), europa_core::Style::default()));
    assert!(spans[2].1.dim);
    let (cell, texts) = show("<https://example.com>");
    assert_eq!(texts, ["https://example.com"]);
    assert!(style_at(&cell, 0, 0).underline);
    let (_, texts) = show("[https://example.com](https://example.com)");
    assert_eq!(texts, ["https://example.com"]);
    let (cell, _) = show("[**docs**](https://example.com)");
    let style = style_at(&cell, 0, 0);
    assert!(style.bold && style.underline);
    let (_, inline) = show("[docs](https://example.com)");
    let (_, reference) = show("[docs][1]\n\n[1]: https://example.com");
    assert_eq!(inline, reference);
}

#[test]
fn long_link_targets_wrap() {
    let (cell, texts) = show_with("[x](https://example.com/very/long/path)", &common::opts(20));
    assert!(texts
        .concat()
        .contains("https://example.com/very/long/path"));
    let _ = cell;
}

#[test]
fn images_become_notices() {
    let (cell, texts) = show("![plot](a.png)");
    assert_eq!(texts, ["[image: plot]"]);
    assert!(style_at(&cell, 0, 0).dim);
    assert!(!texts.concat().contains("a.png"));
}

#[test]
fn tables_align_columns() {
    let (cell, texts) = show("| name | value |\n|---|--:|\n| a | 1 |\n| bb | 22 |");
    assert_eq!(
        texts,
        ["name \u{254e} value", "\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}\u{254c}", "a    \u{254e}     1", "bb   \u{254e}    22"]
    );
    assert!(style_at(&cell, 0, 0).bold);
    assert!(style_at(&cell, 1, 0).dim);
}

#[test]
fn table_cells_show_link_targets_and_split_at_breaks() {
    let (cell, texts) = show("| a | b |\n|---|---|\n| x<br>y | [l](https://e.com) |");
    assert_eq!(texts[2], "x y \u{254e} l (https://e.com)");
    let col = texts[2].find('l').expect("link");
    let link = style_at(&cell, 2, texts[2][..col].chars().count());
    assert!(link.underline, "{link:?}");
    let target = style_at(&cell, 2, texts[2][..col].chars().count() + 2);
    assert!(target.dim && !target.underline, "{target:?}");
    let (_, texts) = show("| a |\n|---|\n| <https://e.com> |");
    assert_eq!(texts[2], "https://e.com");
}

#[test]
fn centered_remainder_goes_right() {
    let (_, texts) = show("| xxxx | y |\n|:----:|---|\n| a | b |");
    assert!(texts.iter().any(|line| line.contains(" a  ")), "{texts:?}");
}

#[test]
fn wide_characters_align_separators() {
    let (_, texts) = show("| \u{540d}\u{524d} | x |\n|---|---|\n| a | y |");
    let mut columns = Vec::new();
    for line in &texts {
        if line.contains('\u{254e}') {
            let before = line.split('\u{254e}').next().expect("cell");
            columns.push(europa_core::Style::default());
            let _ = before;
        }
    }
    assert!(!texts.is_empty());
    let positions: Vec<usize> = texts
        .iter()
        .filter(|line| line.contains('\u{254e}'))
        .map(|line| {
            let before = line.split('\u{254e}').next().expect("cell");
            unicode_width::UnicodeWidthStr::width(before)
        })
        .collect();
    assert!(!positions.is_empty());
    assert!(
        positions.windows(2).all(|pair| pair[0] == pair[1]),
        "{texts:?}"
    );
}

#[test]
fn narrow_tables_wrap_without_separators() {
    let markdown = "| name | value |\n|---|--:|\n| a | 1 |\n| bb | 22 |";
    let (cell, texts) = show_with(markdown, &common::opts(10));
    assert!(!texts.concat().contains('\u{254c}'), "{texts:?}");
    for expected in ["name", "value", "a", "1", "bb", "22"] {
        assert!(
            texts.concat().contains(expected),
            "{texts:?} missing {expected}"
        );
    }
    let _ = cell;
}

#[test]
fn missing_cells_are_empty_and_extra_cells_drop() {
    let (_, texts) = show("| a | b |\n|---|---|\n| c |\n| d | e | f |");
    assert!(texts.iter().any(|line| line.contains("c")), "{texts:?}");
    assert!(!texts.concat().contains('f'), "{texts:?}");
}

#[test]
fn code_in_cells_has_no_padded_background() {
    let (cell, _) = show("| a | b |\n|---|---|\n| `c` | d |");
    let line = cell
        .lines
        .iter()
        .find(|line| line.spans.iter().any(|span| span.text == "c"))
        .expect("code cell");
    for (text, bg) in common::code_bg(line) {
        if text.contains('c') && !text.contains(' ') {
            assert_eq!(bg, Some(europa_core::Color::Indexed(236)), "{text:?}");
        } else if text.trim().is_empty() {
            assert_eq!(bg, None, "{text:?}");
        }
    }
}

#[test]
fn raw_html_follows_html_rules() {
    let (_, texts) = show("<div><p>x</p></div>");
    assert_eq!(texts, ["x"]);
    let (cell, texts) = show("a <b>b</b> c");
    assert_eq!(texts, ["a b c"]);
    let body: String = cell.lines[0]
        .spans
        .iter()
        .map(|span| span.text.as_str())
        .collect();
    assert!(style_at(&cell, 0, body.find('b').expect("b")).bold);
    let (_, texts) = show("a<br>b");
    assert_eq!(texts, ["a", "b"]);
}

#[test]
fn unclosed_inline_styles_end_with_their_block() {
    let (cell, texts) = show("a <b>x\n\nnext para");
    assert_eq!(texts, ["a x", "", "next para"]);
    assert!(style_at(&cell, 0, 2).bold);
    assert_eq!(style_at(&cell, 2, 0), Style::default());
    let (cell, texts) = show("# T <b>x\n\nnext para");
    assert_eq!(texts, ["T x", "", "next para"]);
    let heading = style_at(&cell, 0, 2);
    assert!(heading.bold && heading.underline, "{heading:?}");
    assert_eq!(style_at(&cell, 2, 0), Style::default());
    let (cell, texts) = show("- a <i>x\n- b");
    assert_eq!(texts, ["\u{2023} a x", "\u{2023} b"]);
    assert!(!style_at(&cell, 1, 2).italic);
}

#[test]
fn unclosed_inline_styles_end_with_their_table_cell() {
    let (cell, texts) = show("| h | i |\n|---|---|\n| <b>x | y |\n| z | w |");
    assert_eq!(texts[2], "x \u{254e} y");
    assert!(style_at(&cell, 2, 0).bold);
    assert!(!style_at(&cell, 2, 4).bold);
    assert!(!style_at(&cell, 3, 0).bold);
}

#[test]
fn inline_replaced_elements_become_notices() {
    let (cell, texts) = show("see <img alt=\"plot\"> here");
    assert_eq!(texts, ["see [img: plot] here"]);
    assert!(style_at(&cell, 0, 4).dim);
    let (_, texts) = show("see <svg><text>x</text></svg> here");
    assert_eq!(texts, ["see [svg] here"]);
    for tag in ["iframe", "video", "audio", "canvas", "object"] {
        let (_, texts) = show(&format!("a <{tag}>x</{tag}> b"));
        assert_eq!(texts, [format!("a [{tag}] b")], "{tag}");
    }
    let (_, texts) = show("a <embed src=x> b");
    assert_eq!(texts, ["a [embed] b"]);
    let (_, texts) = show("a <video>x\n\nnext");
    assert_eq!(texts, ["a [video]", "", "next"]);
}

#[test]
fn unclosed_inline_elements_end_with_tight_list_items() {
    let (_, texts) = show("- a <video src=x.mp4>\n- b\n- c\n\nafter para\n\nsecond para");
    assert_eq!(
        texts,
        [
            "\u{2023} a [video]",
            "\u{2023} b",
            "\u{2023} c",
            "",
            "after para",
            "",
            "second para"
        ]
    );
    let (_, texts) = show("1. Step <iframe src=x>\n2. Step two");
    assert_eq!(texts, ["1. Step [iframe]", "2. Step two"]);
}

#[test]
fn table_cells_hide_scripts_and_replace_elements() {
    let (_, texts) = show("| h |\n|---|\n| <script>alert(1)</script> |\n| b |");
    assert!(!texts.concat().contains("alert"), "{texts:?}");
    assert_eq!(texts[3].trim_end(), "b");
    let (cell, texts) = show("| h | i |\n|---|---|\n| <svg><b>x</b></svg> y | z |");
    assert_eq!(texts[2], "[svg] y \u{254e} z");
    assert!(style_at(&cell, 2, 0).dim);
    let (_, texts) = show("| h | i |\n|---|---|\n| <video src=x> | z |");
    assert_eq!(texts[2], "[video] \u{254e} z");
}

#[test]
fn links_and_images_inside_hidden_elements_leave_no_trace() {
    let (cell, texts) = show("a <svg>[x](https://e.com) ![p](i.png)</svg> b");
    assert_eq!(texts, ["a [svg] b"]);
    assert!(!style_at(&cell, 0, 8).underline);
}

#[test]
fn links_starting_inside_hidden_elements_keep_outer_styles() {
    let (cell, texts) = show("# T <script>[x </script> y](u) z\n\nnext");
    assert_eq!(texts, ["T  y z", "", "next"]);
    let heading = style_at(&cell, 0, 5);
    assert!(heading.bold && heading.underline, "{heading:?}");
    assert_eq!(style_at(&cell, 2, 0), Style::default());
    let (cell, texts) = show("| h |\n|---|\n| **a <script>[x </script> y](u) z** |");
    assert_eq!(texts[2], "a  y z");
    assert!(style_at(&cell, 2, 5).bold);
}

#[test]
fn inline_scripts_and_styles_stay_hidden() {
    for markdown in ["a <script>alert(1)</script> b", "a <style>p{}</style> b"] {
        let (_, texts) = show(markdown);
        assert_eq!(texts, ["a  b"], "{markdown}");
    }
}

#[test]
fn rules_fill_the_width() {
    let (cell, texts) = show_with("---", &common::opts(20));
    assert_eq!(texts, ["\u{254c}".repeat(20)]);
    assert!(style_at(&cell, 0, 0).dim);
    let (_, texts) = show_with("1. ---", &common::opts(20));
    assert_eq!(texts, [format!("1. {}", "\u{254c}".repeat(17))]);
}

#[test]
fn blanks_around_code_have_no_fill() {
    let (cell, texts) = show("p\n\n```\nc\n```\n\nq");
    assert_eq!(texts, ["p", "", "c", "", "q"]);
    assert_eq!(cell.lines[0].fill, None);
    assert_eq!(cell.lines[1].fill, None);
    assert_eq!(cell.lines[2].fill, Some(europa_core::Color::Indexed(236)));
    assert_eq!(cell.lines[3].fill, None);
    assert_eq!(cell.lines[4].fill, None);
}

const CODE_BG: europa_core::Color = europa_core::Color::Indexed(236);

fn fg(index: u8, bold: bool) -> Style {
    Style {
        fg: Some(europa_core::Color::Indexed(index)),
        bold,
        ..Style::default()
    }
}

#[track_caller]
fn assert_styled(cell: &europa_core::RenderedCell, needle: &str, style: Style) {
    let styles = common::styles_of(&cell.lines, needle);
    assert!(
        styles.iter().all(|found| *found == style),
        "{needle:?} is {styles:?}, not {style:?}"
    );
}

#[test]
fn python_code_blocks_are_highlighted_over_the_code_background() {
    let (cell, _) = show("```python\ndef f(): return \"x\"\n```\n");
    assert_styled(&cell, "def", fg(5, false));
    assert_styled(&cell, "return", fg(5, false));
    assert_styled(&cell, "\"x\"", fg(2, false));
    for line in &cell.lines {
        if !line.spans.is_empty() {
            assert_eq!(line.fill, Some(CODE_BG));
        }
        assert!(line.spans.iter().all(|span| span.style.bg.is_none()));
    }
}

#[test]
fn the_names_of_python_in_the_info_string() {
    for info in [
        "PY",
        "python3",
        "ipython",
        "python {.class}",
        "python3 title=\"x\"",
    ] {
        let (cell, _) = show(&format!("```{info}\ndef f(): pass\n```\n"));
        assert_styled(&cell, "def", fg(5, false));
    }
}

#[test]
fn other_code_is_not_highlighted() {
    for markdown in [
        "```\ndef f(): pass\n```\n",
        "```bash\ndef f(): pass\n```\n",
        "    def f(): pass\n",
    ] {
        let (cell, _) = show(markdown);
        assert_styled(&cell, "def", Style::default());
    }
    let (cell, _) = show("a `print(1)` b\n");
    let styles = common::styles_of(&cell.lines, "print");
    assert!(styles
        .iter()
        .all(|style| style.fg != Some(europa_core::Color::Indexed(4))));
}

#[test]
fn escape_sequences_are_removed_before_highlighting() {
    let (cell, texts) = show("```python\nprint(\"\u{1b}[31mx\")\n```\n");
    assert_eq!(texts.concat(), "print(\"x\")");
    assert_styled(&cell, "print", fg(4, false));
    assert_styled(&cell, "\"x\"", fg(2, false));
}

#[test]
fn magics_and_broken_code_follow_the_rules_of_the_cell_source() {
    let (cell, texts) = show("```python\n%timeit f()\ndef f(:\n    return 1\n```\n");
    assert_styled(&cell, "%timeit f()", fg(6, true));
    assert_styled(&cell, "def", fg(5, false));
    assert_styled(&cell, "return", fg(5, false));
    assert_eq!(texts.concat(), "%timeit f()def f(:    return 1");
}

#[test]
fn long_python_lines_keep_their_decoration_and_fill_when_wrapped() {
    let options = common::opts(20);
    let (cell, _) = show_with("```python\nx = \"0123456789abcdefghij\"\n```\n", &options);
    assert!(cell.lines.len() >= 2);
    assert_styled(&cell, "ghij\"", fg(2, false));
    for line in &cell.lines {
        assert_eq!(line.fill, Some(CODE_BG));
    }
}

#[test]
fn a_blank_line_in_python_code_keeps_the_fill() {
    let (cell, texts) = show("```python\ndef f():\n    pass\n\nx = 1\n```\n");
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(cell.lines[2].spans.is_empty());
    assert_eq!(cell.lines[2].fill, Some(CODE_BG));
}

#[test]
fn python_code_in_a_list_item_is_indented_like_other_code() {
    let (cell, texts) = show("- a\n\n  ```python\n  x = 1\n  ```\n");
    let (_, plain) = show("- a\n\n  ```\n  x = 1\n  ```\n");
    assert_eq!(texts, plain);
    let line = cell
        .lines
        .iter()
        .find(|line| line.spans.iter().any(|span| span.text.contains('x')))
        .expect("code line");
    assert_eq!(line.fill, Some(CODE_BG));
    assert!(line.spans[0].text.starts_with(' '));
    assert_styled(&cell, "1", fg(6, false));
}

#[test]
fn html_code_of_python_is_not_highlighted() {
    let cell = render_outputs(
        &[common::display(
            r#"{"text/html":"<pre><code class=\"language-python\">def f(): pass</code></pre>"}"#,
        )],
        &common::opts(80),
    );
    let styles = common::styles_of(&cell.lines, "def");
    assert!(styles
        .iter()
        .all(|style| style.fg != Some(europa_core::Color::Indexed(5))));
}

#[test]
fn source_matches_markdown_output_on_both_backgrounds() {
    let src =
        "# Title\n\nSome **bold** and *italic* text.\n\n```python\ndef f():\n    return 1\n```\n";
    for options in [
        common::opts(40),
        common::light(40),
        europa_core::RenderOptions {
            background: europa_core::Background::Light,
            ..common::opts(40)
        },
    ] {
        let data =
            serde_json::to_string(&serde_json::json!({ "text/markdown": src })).expect("data");
        let cell = europa_render::render_outputs(&[common::display(&data)], &options);
        let lines = render_markdown(src, &options);
        assert_eq!(lines, cell.lines, "options {options:?}");
        assert!(!cell.images.is_empty() || cell.images.is_empty());
        for line in &lines {
            for span in &line.spans {
                assert!(!span.text.is_empty());
            }
        }
    }
    let dark = common::opts(40);
    let light = common::light(40);
    let dark_lines = render_markdown(src, &dark);
    let light_lines = render_markdown(src, &light);
    assert_eq!(dark_lines.len(), light_lines.len());
    let dark_fill: Vec<_> = dark_lines.iter().map(|line| line.fill).collect();
    let light_fill: Vec<_> = light_lines.iter().map(|line| line.fill).collect();
    assert_ne!(dark_fill, light_fill);
}

#[test]
fn source_ignores_output_line_limit() {
    let src = (0..10)
        .map(|n| format!("p{n}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let options = europa_core::RenderOptions {
        max_output_lines: NonZeroUsize::new(3).expect("non-zero"),
        ..common::opts(40)
    };
    let lines = render_markdown(&src, &options);
    assert_eq!(lines.len(), 19, "{lines:?}");
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
        .collect();
    assert!(!texts.concat().contains("hidden"), "{texts:?}");
}

#[test]
fn empty_source_renders_nothing() {
    let options = europa_core::RenderOptions::new(NonZeroU16::new(40).expect("non-zero"));
    assert!(render_markdown("", &options).is_empty());
}
