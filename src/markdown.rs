use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::theme::ThemePalette;

/// Render a user message in the theme accent color with `> ` prefix and 2-space hanging indent.
pub fn render_user_message(
    text: &str,
    width: usize,
    no_color: bool,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.accent)
    };
    let prefix_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.primary).add_modifier(Modifier::BOLD)
    };

    let content_w = width.saturating_sub(2).max(1);
    let mut out = Vec::new();
    let mut first = true;

    for raw_line in text.split('\n') {
        let wrapped = wrap_plain_text(raw_line, content_w);
        for seg in wrapped {
            let prefix = if first {
                first = false;
                Span::styled("> ", prefix_style)
            } else {
                Span::raw("  ")
            };
            out.push(Line::from(vec![prefix, Span::styled(seg, style)]));
        }
    }

    if out.is_empty() {
        out.push(Line::from(vec![Span::styled("> ", prefix_style)]));
    }

    out
}

/// Render an assistant message in default terminal text color with subtle
/// inline markdown (bold, italic, inline code, headings, fenced code blocks)
/// and a clean `✦ ` marker on the first line.
pub fn render_assistant_message(
    text: &str,
    width: usize,
    no_color: bool,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let content_w = width.saturating_sub(2).max(1);
    let marker_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(palette.muted)
    };
    let code_style = if no_color {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default().fg(palette.subtle).add_modifier(Modifier::DIM)
    };
    let fence_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(palette.muted)
    };

    let mut out: Vec<Line<'static>> = Vec::new();
    let mut first_line = true;
    let mut in_code_block = false;

    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            in_code_block = !in_code_block;
            let lang = rest.trim();
            let prefix = take_prefix(&mut first_line, marker_style);
            if in_code_block {
                let label = if lang.is_empty() {
                    "───".to_string()
                } else {
                    format!("─── {lang}")
                };
                out.push(Line::from(vec![prefix, Span::styled(label, fence_style)]));
            } else {
                out.push(Line::from(vec![prefix, Span::styled("───", fence_style)]));
            }
            continue;
        }

        if in_code_block {
            let code_w = content_w.saturating_sub(2).max(1);
            for seg in wrap_plain_text(raw_line, code_w) {
                let prefix = take_prefix(&mut first_line, marker_style);
                out.push(Line::from(vec![
                    prefix,
                    Span::styled("│ ", fence_style),
                    Span::styled(seg, code_style),
                ]));
            }
            continue;
        }

        // Heading detection (#, ##, ###)
        let (line_text, base_style) = if let Some(h) = strip_heading(trimmed) {
            (h, Style::default().add_modifier(Modifier::BOLD))
        } else {
            (raw_line, Style::default())
        };

        let spans = parse_inline_markdown(line_text, base_style, no_color, palette);
        let wrapped = wrap_styled_spans(spans, content_w);

        for line_spans in wrapped {
            let prefix = take_prefix(&mut first_line, marker_style);
            let mut full = Vec::with_capacity(line_spans.len() + 1);
            full.push(prefix);
            full.extend(line_spans);
            out.push(Line::from(full));
        }
    }

    if out.is_empty() {
        out.push(Line::from(vec![Span::styled("✦ ", marker_style)]));
    }

    out
}

fn take_prefix(first: &mut bool, style: Style) -> Span<'static> {
    if *first {
        *first = false;
        Span::styled("✦ ", style)
    } else {
        Span::raw("  ")
    }
}

fn strip_heading(s: &str) -> Option<&str> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if hashes >= 1 && hashes <= 6 {
        let rest = &s[hashes..];
        if let Some(after_space) = rest.strip_prefix(' ') {
            return Some(after_space);
        }
    }
    None
}

fn parse_inline_markdown(
    text: &str,
    base: Style,
    no_color: bool,
    palette: &ThemePalette,
) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut spans = Vec::new();
    let mut buf = String::new();

    let code_style = if no_color {
        base.add_modifier(Modifier::UNDERLINED)
    } else {
        base.fg(palette.secondary)
    };

    while i < len {
        // Inline code: `...`
        if chars[i] == '`' {
            if let Some(end) = (i + 1..len).find(|&j| chars[j] == '`') {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), base));
                }
                let code: String = chars[i + 1..end].iter().collect();
                spans.push(Span::styled(code, code_style));
                i = end + 1;
                continue;
            }
        }

        // Bold: **...**
        if i + 1 < len && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(end) = (i + 2..len.saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*')
            {
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), base));
                }
                let bold: String = chars[i + 2..end].iter().collect();
                spans.push(Span::styled(bold, base.add_modifier(Modifier::BOLD)));
                i = end + 2;
                continue;
            }
        }

        // Italic: *...*
        if chars[i] == '*' && (i + 1 < len && chars[i + 1] != ' ' && chars[i + 1] != '*') {
            if let Some(end) = (i + 1..len).find(|&j| chars[j] == '*') {
                if end > i + 1 && chars[end - 1] != ' ' {
                    if !buf.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut buf), base));
                    }
                    let italic: String = chars[i + 1..end].iter().collect();
                    spans.push(Span::styled(italic, base.add_modifier(Modifier::ITALIC)));
                    i = end + 1;
                    continue;
                }
            }
        }

        buf.push(chars[i]);
        i += 1;
    }

    if !buf.is_empty() {
        spans.push(Span::styled(buf, base));
    }

    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }

    spans
}

pub fn wrap_plain_text(text: &str, max_width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let width = max_width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;

    for word in split_keeping_spaces(text) {
        let word_w: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
        if cur_w + word_w <= width {
            cur.push_str(word);
            cur_w += word_w;
        } else if word_w <= width {
            if !cur.is_empty() {
                lines.push(cur.trim_end().to_string());
                cur.clear();
            }
            let trimmed = word.trim_start();
            cur.push_str(trimmed);
            cur_w = trimmed.chars().map(|c| c.width().unwrap_or(0)).sum();
        } else {
            // Hard wrap long word
            for ch in word.chars() {
                let cw = ch.width().unwrap_or(0);
                if cur_w + cw > width && cur_w > 0 {
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                cur.push(ch);
                cur_w += cw;
            }
        }
    }

    lines.push(cur);
    lines
}

fn wrap_styled_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Vec<Span<'static>>> {
    let width = max_width.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;

    for span in spans {
        let style = span.style;
        let text = span.content.into_owned();
        if text.is_empty() {
            continue;
        }

        for token in split_keeping_spaces(&text) {
            let tok_w: usize = token.chars().map(|c| c.width().unwrap_or(0)).sum();
            if cur_w + tok_w <= width {
                push_styled(&mut cur_line, token, style);
                cur_w += tok_w;
            } else if tok_w <= width {
                if !cur_line.is_empty() {
                    lines.push(std::mem::take(&mut cur_line));
                    cur_w = 0;
                }
                let trimmed = token.trim_start();
                if !trimmed.is_empty() {
                    push_styled(&mut cur_line, trimmed, style);
                    cur_w = trimmed.chars().map(|c| c.width().unwrap_or(0)).sum();
                }
            } else {
                // Break long token across lines
                let mut chunk = String::new();
                for ch in token.chars() {
                    let cw = ch.width().unwrap_or(0);
                    if cur_w + cw > width && cur_w > 0 {
                        if !chunk.is_empty() {
                            push_styled(&mut cur_line, &chunk, style);
                            chunk.clear();
                        }
                        lines.push(std::mem::take(&mut cur_line));
                        cur_w = 0;
                    }
                    chunk.push(ch);
                    cur_w += cw;
                }
                if !chunk.is_empty() {
                    push_styled(&mut cur_line, &chunk, style);
                }
            }
        }
    }

    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }

    lines
}

fn push_styled(line: &mut Vec<Span<'static>>, s: &str, style: Style) {
    if let Some(last) = line.last_mut() {
        if last.style == style {
            last.content.to_mut().push_str(s);
            return;
        }
    }
    line.push(Span::styled(s.to_string(), style));
}

fn split_keeping_spaces(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_space = false;

    for (idx, ch) in s.char_indices() {
        let is_sp = ch == ' ';
        if idx > start && is_sp != in_space {
            parts.push(&s[start..idx]);
            start = idx;
        }
        in_space = is_sp;
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}
