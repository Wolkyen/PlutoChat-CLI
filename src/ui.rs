use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, ChatItem, Screen};
use crate::markdown;

const ASCII_TITLE: &[&str] = &[
    "██████╗ ██╗     ██╗   ██╗████████╗ ██████╗ ",
    "██╔══██╗██║     ██║   ██║╚══██╔══╝██╔═══██╗",
    "██████╔╝██║     ██║   ██║   ██║   ██║   ██║",
    "██╔═══╝ ██║     ██║   ██║   ██║   ██║   ██║",
    "██║     ███████╗╚██████╔╝   ██║   ╚██████╔╝",
    "╚═╝     ╚══════╝ ╚═════╝    ╚═╝    ╚═════╝ ",
];

const ASCII_TITLE_WIDTH: usize = 43;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width < 12 || area.height < 6 {
        let msg = Paragraph::new("Terminal too small");
        frame.render_widget(msg, area);
        return;
    }

    match app.screen {
        Screen::Onboarding => draw_key_prompt(
            frame,
            app,
            area,
            "Get a Wolkyen API key at https://wolkyen.com/wolkyen-api and paste it below.",
        ),
        Screen::OnboardingFly => draw_key_prompt(
            frame,
            app,
            area,
            "Optional: get a Fly API key at https://wolkyen.com/fly-api for web search, or press Enter to skip.",
        ),
        Screen::FlyKey => draw_key_prompt(
            frame,
            app,
            area,
            "Get a Fly API key at https://wolkyen.com/fly-api and paste it below (Esc to cancel).",
        ),
        Screen::Chat => draw_chat(frame, app, area),
    }
}

fn draw_key_prompt(frame: &mut Frame, app: &App, area: Rect, intro: &str) {
    let no_color = app.no_color;
    let prompt_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD)
    };
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let err_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Red)
    };

    let intro_lines: Vec<Line> = markdown::wrap_plain_text(intro, area.width.max(1) as usize)
        .into_iter()
        .map(Line::from)
        .collect();
    let intro_rows = (intro_lines.len() as u16).max(1);
    let y_intro = area.y;
    let y_input = y_intro + intro_rows + 1;

    if y_input >= area.y + area.height {
        return;
    }

    frame.render_widget(
        Paragraph::new(intro_lines),
        Rect {
            x: area.x,
            y: y_intro,
            width: area.width,
            height: intro_rows,
        },
    );

    let raw = app.key_input.text();
    let display_text: String = if app.show_key {
        raw.to_string()
    } else {
        "•".repeat(raw.chars().count())
    };
    let max_field = area.width.saturating_sub(2).max(1) as usize;
    let cursor_idx = app.key_input.cursor_char_index();
    let scroll_x = if cursor_idx >= max_field {
        cursor_idx + 1 - max_field
    } else {
        0
    };
    let visible: String = display_text
        .chars()
        .skip(scroll_x)
        .take(max_field)
        .collect();

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("> ", prompt_style),
            Span::raw(visible),
        ])),
        Rect {
            x: area.x,
            y: y_input,
            width: area.width,
            height: 1,
        },
    );

    if !app.key_checking {
        let cursor_vis = cursor_idx.saturating_sub(scroll_x);
        let cursor_x = area.x + 2 + (cursor_vis as u16).min(area.width.saturating_sub(3));
        frame.set_cursor_position(Position::new(cursor_x, y_input));
    }

    let status_y = y_input + 2;
    if status_y < area.y + area.height {
        if app.key_checking {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled("checking...", muted_style))),
                Rect {
                    x: area.x,
                    y: status_y,
                    width: area.width,
                    height: 1,
                },
            );
        } else if let Some(err) = &app.key_error {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(err.clone(), err_style))),
                Rect {
                    x: area.x,
                    y: status_y,
                    width: area.width,
                    height: 1,
                },
            );
        }
    }
}

fn draw_chat(frame: &mut Frame, app: &mut App, area: Rect) {
    let no_color = app.no_color;
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(4);
    let inner_x = area.x + pad_x;

    // Determine bottom box height: either bash approval prompt or auto-extending input
    let approval_lines = app.pending_approval.as_ref().map(|pb| {
        let cmd_w = (inner_w as usize).saturating_sub(5).max(1);
        let mut wrapped_cmd = Vec::new();
        for raw in pb.command.split('\n') {
            wrapped_cmd.extend(markdown::wrap_plain_text(raw, cmd_w));
        }
        let cmd_rows = wrapped_cmd.len().max(1).min(4);
        (wrapped_cmd, cmd_rows)
    });

    let input_content_w = (inner_w as usize).saturating_sub(2).max(1);
    let wrapped = app.input.wrap(input_content_w);
    let max_input_lines = ((area.height as usize) * 40 / 100).max(1);
    let visible_input_lines = wrapped.lines.len().min(max_input_lines).max(1);

    let bottom_box_h: u16 = if let Some((_, cmd_rows)) = &approval_lines {
        // top bar + cmd_rows + 1 prompt line + bottom bar
        (*cmd_rows as u16) + 3
    } else {
        (visible_input_lines as u16) + 2
    };
    let footer_h: u16 = 1;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(bottom_box_h),
            Constraint::Length(footer_h),
        ])
        .split(area);

    let chat_area = Rect {
        x: inner_x,
        y: chunks[0].y,
        width: inner_w,
        height: chunks[0].height,
    };
    let input_area = Rect {
        x: inner_x,
        y: chunks[1].y,
        width: inner_w,
        height: chunks[1].height,
    };
    let footer_area = Rect {
        x: inner_x,
        y: chunks[2].y,
        width: inner_w,
        height: chunks[2].height,
    };

    // Build scrollable chat lines (non-sticky ASCII title at the very top)
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::LightBlue)
    };

    lines.push(Line::default());
    if inner_w as usize >= ASCII_TITLE_WIDTH {
        for &row in ASCII_TITLE {
            lines.push(Line::from(Span::styled(row, title_style)));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "PLUTO",
            title_style.add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::default());

    let thinking_style = if no_color {
        Style::default().add_modifier(Modifier::DIM | Modifier::ITALIC)
    } else {
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::ITALIC)
    };
    let marker_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let err_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Red)
    };

    for (idx, item) in app.messages.iter().enumerate() {
        match item {
            ChatItem::User(text) => {
                lines.extend(markdown::render_user_message(
                    text,
                    inner_w as usize,
                    no_color,
                ));
                lines.push(Line::default());
            }
            ChatItem::Assistant(text) => {
                let is_active = app.active_assistant_idx == Some(idx) && app.is_streaming;
                if is_active && app.is_thinking && text.is_empty() {
                    let secs = app.thinking_elapsed_secs();
                    lines.push(Line::from(vec![
                        Span::styled("✦ ", marker_style),
                        Span::styled(format!("thinking... {secs:.1}s"), thinking_style),
                    ]));
                    lines.push(Line::default());
                } else {
                    lines.extend(markdown::render_assistant_message(
                        text,
                        inner_w as usize,
                        no_color,
                    ));
                    lines.push(Line::default());
                }
            }
            ChatItem::ToolNote(note) => {
                lines.push(Line::from(vec![
                    Span::styled("· ", marker_style),
                    Span::styled(note.clone(), marker_style),
                ]));
                lines.push(Line::default());
            }
            ChatItem::Error(err) => {
                lines.push(Line::from(vec![
                    Span::styled("! ", err_style),
                    Span::styled(err.clone(), err_style),
                ]));
                lines.push(Line::default());
            }
        }
    }

    if let Some(status) = &app.tool_status {
        lines.push(Line::from(vec![
            Span::styled("✦ ", marker_style),
            Span::styled(status.clone(), thinking_style),
        ]));
        lines.push(Line::default());
    }

    let total_lines = lines.len();
    let vp_h = chat_area.height as usize;
    app.last_total_lines = total_lines;
    app.last_viewport_height = vp_h;

    let max_scroll = total_lines.saturating_sub(vp_h);
    if app.scroll_from_bottom > max_scroll {
        app.scroll_from_bottom = max_scroll;
    }
    let scroll_top = max_scroll.saturating_sub(app.scroll_from_bottom);

    let chat_paragraph = Paragraph::new(lines).scroll((scroll_top as u16, 0));
    frame.render_widget(chat_paragraph, chat_area);

    // Draw bottom box: either bash approval prompt OR minimalistic auto-extending input
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let rule = "─".repeat(inner_w as usize);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(rule.clone(), bar_style))),
        Rect {
            x: input_area.x,
            y: input_area.y,
            width: inner_w,
            height: 1,
        },
    );

    if let Some((wrapped_cmd, cmd_rows)) = approval_lines {
        let label_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        };
        let allow_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
        };
        let deny_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(Color::Red)
        };

        let cmd_render: Vec<Line> = wrapped_cmd
            .into_iter()
            .take(cmd_rows)
            .enumerate()
            .map(|(i, seg)| {
                let prefix = if i == 0 {
                    Span::styled("run: ", label_style)
                } else {
                    Span::raw("     ")
                };
                Line::from(vec![prefix, Span::raw(seg)])
            })
            .collect();

        frame.render_widget(
            Paragraph::new(cmd_render),
            Rect {
                x: input_area.x,
                y: input_area.y + 1,
                width: inner_w,
                height: cmd_rows as u16,
            },
        );

        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[y] allow", allow_style),
                Span::raw("   "),
                Span::styled("[n] deny", deny_style),
            ])),
            Rect {
                x: input_area.x,
                y: input_area.y + 1 + (cmd_rows as u16),
                width: inner_w,
                height: 1,
            },
        );

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(rule, bar_style))),
            Rect {
                x: input_area.x,
                y: input_area.y + 2 + (cmd_rows as u16),
                width: inner_w,
                height: 1,
            },
        );
    } else {
        let prompt_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD)
        };

        let input_scroll = if wrapped.cursor_row >= visible_input_lines {
            wrapped.cursor_row + 1 - visible_input_lines
        } else {
            0
        };

        let mut input_render_lines: Vec<Line<'static>> = Vec::with_capacity(visible_input_lines);
        for (row_offset, line_text) in wrapped
            .lines
            .iter()
            .skip(input_scroll)
            .take(visible_input_lines)
            .enumerate()
        {
            let abs_row = input_scroll + row_offset;
            let prefix = if abs_row == 0 {
                Span::styled("> ", prompt_style)
            } else {
                Span::raw("  ")
            };
            input_render_lines.push(Line::from(vec![prefix, Span::raw(line_text.clone())]));
        }

        frame.render_widget(
            Paragraph::new(input_render_lines),
            Rect {
                x: input_area.x,
                y: input_area.y + 1,
                width: inner_w,
                height: visible_input_lines as u16,
            },
        );

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(rule, bar_style))),
            Rect {
                x: input_area.x,
                y: input_area.y + 1 + visible_input_lines as u16,
                width: inner_w,
                height: 1,
            },
        );

        let cursor_vis_row = wrapped.cursor_row.saturating_sub(input_scroll);
        let cursor_x = input_area.x + 2 + (wrapped.cursor_col as u16).min(inner_w.saturating_sub(3));
        let cursor_y = input_area.y + 1 + (cursor_vis_row as u16).min(visible_input_lines as u16 - 1);
        frame.set_cursor_position(Position::new(cursor_x, cursor_y));
    }

    // Minimal 1-line footer: live real-time tok/s at the bottom-left
    let tps_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else if app.is_streaming {
        Style::default().fg(Color::Gray)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let tps_text = format!("{:.1} tok/s", app.current_tps);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(tps_text, tps_style))),
        footer_area,
    );
}
