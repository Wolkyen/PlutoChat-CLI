use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::api::{self, MODELS, SpeedMode};
use crate::app::{
    App, ChatItem, LocalSetupMode, LocalSetupStep, PendingConfirm, Screen,
};
use crate::config::SpeedStatsMode;
use crate::local::{self, LOCAL_MODELS, LocalEffortSupport};
use crate::markdown;
use crate::sessions;
use crate::tools;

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
            "Get a Wolkyen API key at https://wolkyen.com/wolkyen-api (highly recommended) and paste it below, or press Enter to skip.",
        ),
        Screen::OnboardingWolkyenWarn => draw_wolkyen_skip_warning(frame, app, area),
        Screen::OnboardingFly => draw_key_prompt(
            frame,
            app,
            area,
            "Optional: get a Fly API key at https://wolkyen.com/fly-api for web search, or press Enter to skip.",
        ),
        Screen::LocalSetup => draw_local_setup(frame, app, area),
        Screen::PlutoKey => draw_key_prompt(
            frame,
            app,
            area,
            "Enter a Wolkyen API key from https://wolkyen.com/wolkyen-api (Esc to cancel).",
        ),
        Screen::FlyKey => draw_key_prompt(
            frame,
            app,
            area,
            "Get a Fly API key at https://wolkyen.com/fly-api and paste it below (Esc to cancel).",
        ),
        Screen::Settings => draw_settings(frame, app, area),
        Screen::OneshotSettings => draw_oneshot_settings(frame, app, area),
        Screen::Models => draw_models(frame, app, area),
        Screen::Sessions => draw_sessions(frame, app, area),
        Screen::Chat => draw_chat(frame, app, area),
    }
}

fn draw_wolkyen_skip_warning(frame: &mut Frame, app: &App, area: Rect) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let warn_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let ok_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok).add_modifier(Modifier::BOLD)
    };
    let no_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };

    let rule = "─".repeat(inner_w as usize);
    let mut lines: Vec<Line<'static>> = vec![
        Line::default(),
        Line::from(Span::styled("Continue without Wolkyen API key?", warn_style)),
        Line::from(Span::styled(rule.clone(), bar_style)),
        Line::default(),
    ];

    for para in [
        "A Wolkyen API key is HIGHLY recommended for PlutoChat CLI.",
        "Without it, cloud models (Pluto 1.8, Pluto 1.8 Lite, M2) will not be available — you will only be able to run Local Mode models on your own hardware.",
        "You can always add a key later with /key or /settings.",
    ] {
        for seg in markdown::wrap_plain_text(para, inner_w as usize) {
            lines.push(Line::from(seg));
        }
        lines.push(Line::default());
    }

    lines.push(Line::from(Span::styled(rule, bar_style)));
    lines.push(Line::from(vec![
        Span::styled("[y] continue without key", ok_style),
        Span::raw("   "),
        Span::styled("[n] go back and enter key", no_style),
    ]));

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );
}

fn draw_local_setup(frame: &mut Frame, app: &App, area: Rect) {
    let Some(st) = &app.local_setup else {
        return;
    };

    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let muted_style = bar_style;
    let ok_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok).add_modifier(Modifier::BOLD)
    };
    let warn_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
    };
    let err_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.danger).add_modifier(Modifier::BOLD)
    };
    let primary_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let val_style = if no_color {
        Style::default()
    } else {
        Style::default().fg(p.secondary)
    };

    let title = match st.mode {
        LocalSetupMode::Onboarding => "Local Mode Setup",
        LocalSetupMode::ResetModel => "Local Model Reset",
        LocalSetupMode::InstallCpuForToggle => {
            if st.step == LocalSetupStep::CpuRamWarning {
                "CPU RAM Check"
            } else {
                "Install CPU llama.cpp"
            }
        }
        LocalSetupMode::CpuRamFallbackPick => "Pick Model for CPU/RAM",
    };

    let rule = "─".repeat(inner_w as usize);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(title, title_style)));
    lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
    lines.push(Line::default());

    for seg in markdown::wrap_plain_text(&st.hardware.summary_line(), inner_w as usize) {
        lines.push(Line::from(Span::styled(seg, val_style)));
    }
    lines.push(Line::default());

    if let Some(notice) = &st.notice {
        for seg in markdown::wrap_plain_text(notice, inner_w as usize) {
            lines.push(Line::from(Span::styled(seg, warn_style)));
        }
        lines.push(Line::default());
    }

    let mut input_row_y: Option<u16> = None;

    match st.step {
        LocalSetupStep::Intro => {
            let msg = format!(
                "Local Mode runs open GGUF models privately via {} llama.cpp (64k Q8 KV cache, 16k output limit, auto-unloads after 60s idle).",
                st.target_backend.display()
            );
            for seg in markdown::wrap_plain_text(&msg, inner_w as usize) {
                lines.push(Line::from(seg));
            }
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(vec![
                Span::styled(
                    format!("[y] set up {} Local Mode", st.target_backend.display()),
                    ok_style,
                ),
                Span::raw("   "),
                Span::styled("[n] skip for now", muted_style),
            ]));
        }
        LocalSetupStep::LlamaDir => {
            let prompt = format!(
                "Where should {} llama.cpp be installed? (Press Enter for default, or edit path)",
                st.target_backend.display()
            );
            for seg in markdown::wrap_plain_text(&prompt, inner_w as usize) {
                lines.push(Line::from(seg));
            }
            lines.push(Line::default());
            input_row_y = Some(area.y + lines.len() as u16);
            lines.push(render_single_line_input(&st.dir_input, inner_w, primary_style));
            lines.push(Line::default());
            if let Some(err) = &st.error {
                for seg in markdown::wrap_plain_text(err, inner_w as usize) {
                    lines.push(Line::from(Span::styled(seg, err_style)));
                }
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(Span::styled(
                "Enter continue · Ctrl+U clear · Esc cancel",
                muted_style,
            )));
        }
        LocalSetupStep::LlamaConfirm => {
            let msg = format!(
                "Download and install {} llama.cpp into:",
                st.target_backend.display()
            );
            lines.push(Line::from(msg));
            lines.push(Line::from(Span::styled(
                format!("  {}", st.chosen_llama_dir.display()),
                val_style,
            )));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(vec![
                Span::styled("[y] install now", ok_style),
                Span::raw("   "),
                Span::styled("[n] change directory", warn_style),
            ]));
        }
        LocalSetupStep::InstallingLlama | LocalSetupStep::DownloadingModel => {
            if let Some(prog) = &st.progress {
                for seg in markdown::wrap_plain_text(&prog.phase, inner_w as usize) {
                    lines.push(Line::from(seg));
                }
                lines.push(Line::default());

                let bar_w = (inner_w as usize).saturating_sub(10).clamp(12, 48);
                let (pct_str, filled) = match prog.total {
                    Some(t) if t > 0 => {
                        let frac = (prog.downloaded as f64 / t as f64).clamp(0.0, 1.0);
                        (
                            format!("{:>3}%", (frac * 100.0).round() as u32),
                            (frac * bar_w as f64).round() as usize,
                        )
                    }
                    _ => ("...".to_string(), 0),
                };
                let bar = format!(
                    "{}{}",
                    "█".repeat(filled.min(bar_w)),
                    "░".repeat(bar_w.saturating_sub(filled))
                );
                lines.push(Line::from(vec![
                    Span::styled(bar, primary_style),
                    Span::raw("  "),
                    Span::styled(pct_str, val_style),
                ]));

                let detail = match prog.total {
                    Some(t) if t > 0 => {
                        let speed = if prog.speed_bps > 1.0 {
                            format!(" · {}/s", local::format_bytes(prog.speed_bps as u64))
                        } else {
                            String::new()
                        };
                        format!(
                            "{} / {}{}",
                            local::format_bytes(prog.downloaded),
                            local::format_bytes(t),
                            speed
                        )
                    }
                    _ => local::format_bytes(prog.downloaded),
                };
                lines.push(Line::from(Span::styled(detail, muted_style)));
            } else {
                lines.push(Line::from(Span::styled("working...", muted_style)));
            }
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(Span::styled("Esc cancel download", muted_style)));
        }
        LocalSetupStep::ModelsDir => {
            for seg in markdown::wrap_plain_text(
                "Where should local GGUF models be stored? (Press Enter for default, or edit path)",
                inner_w as usize,
            ) {
                lines.push(Line::from(seg));
            }
            lines.push(Line::default());
            input_row_y = Some(area.y + lines.len() as u16);
            lines.push(render_single_line_input(&st.dir_input, inner_w, primary_style));
            lines.push(Line::default());
            if let Some(err) = &st.error {
                for seg in markdown::wrap_plain_text(err, inner_w as usize) {
                    lines.push(Line::from(Span::styled(seg, err_style)));
                }
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(Span::styled(
                "Enter continue · Ctrl+U clear · Esc cancel",
                muted_style,
            )));
        }
        LocalSetupStep::ModelRecommend => {
            let mem_kind = if st.target_backend.is_gpu() {
                "VRAM"
            } else {
                "RAM"
            };
            let avail_gib = st.hardware.memory_for_backend_mib(st.target_backend) as f64 / 1024.0;
            lines.push(Line::from(format!(
                "Available {mem_kind}: {avail_gib:.1} GiB (reserving >= 1.0 GiB headroom)"
            )));
            lines.push(Line::default());

            if let Some(spec) = st.recommended_model {
                lines.push(Line::from(vec![
                    Span::raw("Recommended model: "),
                    Span::styled(format!("{} (Q4_K_M)", spec.display), title_style),
                ]));
                lines.push(Line::from(Span::styled(
                    format!(
                        "  Download: {} · Weights: {:.2} GiB · 64k Q8 KV: {:.2} GiB · Total: ~{:.1} GiB (min {:.1} GiB)",
                        local::format_bytes(spec.size_bytes),
                        spec.weights_gib,
                        spec.kv_cache_64k_q8_gib,
                        spec.total_runtime_gib(),
                        spec.min_avail_gib()
                    ),
                    muted_style,
                )));
                let effort_desc = match spec.effort {
                    LocalEffortSupport::NativeEffort => "Reasoning effort: supported (/effort low | high)",
                    LocalEffortSupport::EnableThinking => "Reasoning effort: supported (/effort low | high)",
                    LocalEffortSupport::None => "Reasoning effort: not used (direct responses)",
                };
                lines.push(Line::from(Span::styled(
                    format!("  {effort_desc} · 16k output limit · temp 0.3"),
                    muted_style,
                )));
                lines.push(Line::default());
                lines.push(Line::from(Span::styled(rule, bar_style)));
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("[y] download {}", spec.display),
                        ok_style,
                    ),
                    Span::raw("   "),
                    Span::styled("[n] choose manually", warn_style),
                ]));
            }
        }
        LocalSetupStep::ModelManual => {
            let avail_mib = st.hardware.memory_for_backend_mib(st.target_backend);
            let mem_kind = if st.target_backend.is_gpu() {
                "VRAM"
            } else {
                "RAM"
            };
            let mem_label = if avail_mib == 0 && st.target_backend.is_gpu() {
                "VRAM unknown".to_string()
            } else {
                format!("available {mem_kind}: {:.1} GiB", avail_mib as f64 / 1024.0)
            };
            lines.push(Line::from(format!(
                "Select a Q4_K_M model ({mem_label} · all include 64k Q8 KV + 16k max output):"
            )));
            lines.push(Line::default());

            for (idx, spec) in LOCAL_MODELS.iter().enumerate() {
                let selected = idx == st.manual_index;
                let fits = avail_mib > 0 && local::model_fits_memory(spec, avail_mib);
                let prefix = if selected {
                    Span::styled("> ", primary_style)
                } else {
                    Span::raw("  ")
                };
                let name_style = if selected {
                    title_style
                } else {
                    Style::default()
                };
                let fit_span = if avail_mib == 0 && st.target_backend.is_gpu() {
                    Span::styled(
                        format!("min {:.1} GiB", spec.min_avail_gib()),
                        muted_style,
                    )
                } else if fits {
                    Span::styled("fits", ok_style)
                } else {
                    Span::styled(
                        format!("needs {:.1} GiB", spec.min_avail_gib()),
                        warn_style,
                    )
                };
                lines.push(Line::from(vec![
                    prefix,
                    Span::styled(format!("{:<18}", spec.display), name_style),
                    Span::styled(
                        format!(
                            "dl {:<9} · 64k KV {:.2}G · ",
                            local::format_bytes(spec.size_bytes),
                            spec.kv_cache_64k_q8_gib
                        ),
                        muted_style,
                    ),
                    fit_span,
                ]));
                lines.push(Line::from(Span::styled(
                    format!("    {}", spec.notes),
                    muted_style,
                )));
            }

            if let Some(err) = &st.error {
                lines.push(Line::default());
                for seg in markdown::wrap_plain_text(err, inner_w as usize) {
                    lines.push(Line::from(Span::styled(seg, err_style)));
                }
            }

            lines.push(Line::default());
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(Span::styled(
                "↑/↓ select · Enter download · Esc cancel",
                muted_style,
            )));
        }
        LocalSetupStep::CpuRamWarning => {
            lines.push(Line::from(Span::styled(
                "Running this model in CPU/RAM may cause heavy swapping or OOM.",
                warn_style,
            )));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(rule, bar_style)));
            lines.push(Line::from(vec![
                Span::styled("[y] continue anyway on CPU", warn_style),
                Span::raw("   "),
                Span::styled("[n] pick another model", ok_style),
            ]));
        }
    }

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );

    if let Some(y_in) = input_row_y {
        if y_in < area.y + area.height {
            let max_field = inner_w.saturating_sub(2).max(1) as usize;
            let cursor_idx = st.dir_input.cursor_char_index();
            let scroll_x = if cursor_idx >= max_field {
                cursor_idx + 1 - max_field
            } else {
                0
            };
            let cursor_vis = cursor_idx.saturating_sub(scroll_x);
            let cursor_x = inner_x + 2 + (cursor_vis as u16).min(inner_w.saturating_sub(3));
            frame.set_cursor_position(Position::new(cursor_x, y_in));
        }
    }
}

fn render_single_line_input(
    input: &crate::input::TextInput,
    width: u16,
    prompt_style: Style,
) -> Line<'static> {
    let raw = input.text();
    let max_field = width.saturating_sub(2).max(1) as usize;
    let cursor_idx = input.cursor_char_index();
    let scroll_x = if cursor_idx >= max_field {
        cursor_idx + 1 - max_field
    } else {
        0
    };
    let visible: String = raw.chars().skip(scroll_x).take(max_field).collect();
    Line::from(vec![Span::styled("> ", prompt_style), Span::raw(visible)])
}

fn draw_key_prompt(frame: &mut Frame, app: &App, area: Rect, intro: &str) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let prompt_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let err_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.danger)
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

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 4 {
        "••••".to_string()
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("••••{tail}")
    }
}

fn draw_settings(frame: &mut Frame, app: &App, area: Rect) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let active_prefix_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let active_label_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let label_style = Style::default();
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let on_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok)
    };
    let off_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let val_style = if no_color {
        Style::default()
    } else {
        Style::default().fg(p.secondary)
    };
    let theme_val_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let notice_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn)
    };

    let rule = "─".repeat(inner_w as usize);

    let pluto_val = if app.api_key.is_empty() {
        ("not set".to_string(), off_style)
    } else {
        (format!("set ({})", mask_key(&app.api_key)), val_style)
    };

    let fly_val = match &app.fly_api_key {
        Some(k) => (format!("set ({})", mask_key(k)), val_style),
        None => ("not set".to_string(), off_style),
    };

    let model_opt_row = if api::supports_speed_mode(&app.model) {
        let style = if no_color {
            Style::default()
        } else {
            match app.lite_speed_mode {
                SpeedMode::Fast => Style::default().fg(p.warn),
                SpeedMode::Ultrafast => Style::default().fg(p.ultrafast),
            }
        };
        (
            "1.8 Lite speed",
            (format!("< {} >", app.lite_speed_mode.display()), style),
        )
    } else {
        (
            "Reasoning effort",
            (format!("< {} >", app.reasoning_effort.display()), val_style),
        )
    };

    let search_val = if app.fly_api_key.is_none() {
        ("off (needs Fly key)".to_string(), off_style)
    } else if app.web_search_enabled {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let search_limit_val = (
        format!("< {} / turn >", app.web_search_max_per_turn),
        val_style,
    );

    let fetch_val = if app.web_fetch_enabled {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let bash_val = if app.bash_enabled {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let timeout_str = match app.bash_timeout_secs {
        None => "infinite".to_string(),
        Some(s) => tools::format_duration(s),
    };
    let bash_timeout_val = (format!("< {timeout_str} >"), val_style);

    let undo_snap_val = if app.undo_snapshots_enabled {
        ("on (disk, 128 MiB cap)".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let theme_val = (format!("< {} >", app.theme.display()), theme_val_style);
    let speed_stats_val = (
        format!("< {} >", app.speed_stats_mode.display()),
        val_style,
    );
    let cost_calc_val = if app.cost_calculator_enabled {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let session_save_val = if app.session_persistence_enabled {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let session_resume_val = if !app.session_persistence_enabled {
        ("off (needs auto-save)".to_string(), off_style)
    } else if app.session_resume_on_launch {
        ("on".to_string(), on_style)
    } else {
        ("off".to_string(), off_style)
    };

    let oneshot_mode = if api::supports_speed_mode(&app.oneshot_model) {
        app.oneshot_speed_mode.display()
    } else {
        app.oneshot_reasoning_effort.display()
    };
    let oneshot_bash = match app.oneshot_max_bash_rounds {
        None => "∞".to_string(),
        Some(n) => format!("{n}"),
    };
    let oneshot_summary = (
        format!(
            "{} · {} · bash {}  ›",
            api::model_display_name(&app.oneshot_model),
            oneshot_mode,
            oneshot_bash
        ),
        val_style,
    );

    let rows: [(&str, (String, Style)); 15] = [
        ("Wolkyen API key", pluto_val),
        ("Fly API key", fly_val),
        model_opt_row,
        ("Web search", search_val),
        ("Web search limit", search_limit_val),
        ("Web fetch tool", fetch_val),
        ("Bash tool", bash_val),
        ("Bash timeout", bash_timeout_val),
        ("Undo snapshots", undo_snap_val),
        ("Theme", theme_val),
        ("Speed stats", speed_stats_val),
        ("API cost calculator", cost_calc_val),
        ("Session auto-save", session_save_val),
        ("Resume last session", session_resume_val),
        ("Oneshot settings", oneshot_summary),
    ];

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled("Settings", title_style)));
    lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
    lines.push(Line::default());

    for (idx, (label, (val, vstyle))) in rows.into_iter().enumerate() {
        if idx == 2 || idx == 3 || idx == 6 || idx == 9 || idx == 12 {
            lines.push(Line::default());
        }
        let selected = idx == app.settings_index;
        let prefix = if selected {
            Span::styled("> ", active_prefix_style)
        } else {
            Span::raw("  ")
        };
        let lstyle = if selected {
            active_label_style
        } else {
            label_style
        };
        let padded_label = format!("{label:<22}");
        lines.push(Line::from(vec![
            prefix,
            Span::styled(padded_label, lstyle),
            Span::styled(val, vstyle),
        ]));
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(rule, bar_style)));

    if let Some(notice) = &app.settings_notice {
        lines.push(Line::from(Span::styled(notice.clone(), notice_style)));
    } else {
        lines.push(Line::from(Span::styled(
            "↑/↓ select · ←/→ or Enter change · Backspace clear · Esc save & close",
            muted_style,
        )));
    }

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );
}

fn draw_oneshot_settings(frame: &mut Frame, app: &App, area: Rect) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(p.accent)
            .add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let active_prefix_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let active_label_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(p.accent)
            .add_modifier(Modifier::BOLD)
    };
    let label_style = Style::default();
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let off_style = muted_style;
    let val_style = if no_color {
        Style::default()
    } else {
        Style::default().fg(p.secondary)
    };

    let rule = "─".repeat(inner_w as usize);

    let model_val = (
        format!("< {} >", api::model_display_name(&app.oneshot_model)),
        val_style,
    );

    let second_row = if api::supports_speed_mode(&app.oneshot_model) {
        let style = if no_color {
            Style::default()
        } else {
            match app.oneshot_speed_mode {
                SpeedMode::Fast => Style::default().fg(p.warn),
                SpeedMode::Ultrafast => Style::default().fg(p.ultrafast),
            }
        };
        (
            "Speed mode",
            (format!("< {} >", app.oneshot_speed_mode.display()), style),
        )
    } else {
        (
            "Reasoning effort",
            (
                format!("< {} >", app.oneshot_reasoning_effort.display()),
                val_style,
            ),
        )
    };

    let bash_rounds_str = match app.oneshot_max_bash_rounds {
        None => "unlimited".to_string(),
        Some(n) => format!("{n}"),
    };
    let bash_rounds_val = (format!("< {bash_rounds_str} >"), val_style);

    let web_mode_val = if !app.oneshot_web_mode.is_enabled() {
        ("< off >".to_string(), off_style)
    } else if app.oneshot_web_mode.uses_fly() && app.fly_api_key.is_none() {
        (
            format!("< {} (needs Fly key) >", app.oneshot_web_mode.display()),
            val_style,
        )
    } else {
        (format!("< {} >", app.oneshot_web_mode.display()), val_style)
    };

    let mut rows: Vec<(&str, (String, Style))> = vec![
        ("Model", model_val),
        second_row,
        ("Max bash rounds", bash_rounds_val),
        ("Web search", web_mode_val),
    ];

    if app.oneshot_web_mode.is_enabled() {
        rows.push((
            "Web rounds",
            (format!("< {} >", app.oneshot_web_max_rounds), val_style),
        ));
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled("Oneshot Settings", title_style)));
    lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
    lines.push(Line::default());

    for (idx, (label, (val, vstyle))) in rows.into_iter().enumerate() {
        if idx == 2 || idx == 3 {
            lines.push(Line::default());
        }
        let selected = idx == app.oneshot_settings_index;
        let prefix = if selected {
            Span::styled("> ", active_prefix_style)
        } else {
            Span::raw("  ")
        };
        let lstyle = if selected {
            active_label_style
        } else {
            label_style
        };
        let padded_label = format!("{label:<22}");
        lines.push(Line::from(vec![
            prefix,
            Span::styled(padded_label, lstyle),
            Span::styled(val, vstyle),
        ]));
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(rule, bar_style)));
    lines.push(Line::from(Span::styled(
        "↑/↓ select · ←/→ or Enter change · Backspace reset · Esc back & save",
        muted_style,
    )));

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );
}

fn draw_models(frame: &mut Frame, app: &App, area: Rect) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let active_prefix_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let active_label_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let current_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok)
    };

    let rule = "─".repeat(inner_w as usize);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled("Models", title_style)));
    lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
    lines.push(Line::default());

    for (idx, spec) in MODELS.iter().enumerate() {
        let selected = idx == app.models_index;
        let is_current = app.model == spec.id;
        let prefix = if selected {
            Span::styled("> ", active_prefix_style)
        } else {
            Span::raw("  ")
        };
        let label = format!("{:<20}", spec.display);
        let id_col = format!("{:<18}", spec.id);
        let mut spans = vec![
            prefix,
            Span::styled(
                label,
                if selected {
                    active_label_style
                } else {
                    Style::default()
                },
            ),
            Span::styled(id_col, muted_style),
        ];
        if is_current {
            spans.push(Span::styled("active", current_style));
        }
        lines.push(Line::from(spans));
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(rule, bar_style)));
    lines.push(Line::from(Span::styled(
        "↑/↓ select · Enter use model · Esc cancel (or run /local for local mode)",
        muted_style,
    )));

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    let single = s.replace(['\r', '\n'], " ");
    let mut out = String::new();
    for (i, ch) in single.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn line_plain_text(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// Rebuild a line with case-insensitive (ASCII) query matches highlighted.
/// `current` selects the strong style for the active match. Matching is done
/// in char space so span styles are preserved outside the matched ranges.
fn highlight_line(
    line: &Line<'static>,
    query_lower: &str,
    current: bool,
    no_color: bool,
    p: &crate::theme::ThemePalette,
) -> Line<'static> {
    let match_style = if current {
        if no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
                .fg(p.accent)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    } else if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
    };

    // Plain text + per-span char ranges.
    let mut plain: Vec<char> = Vec::new();
    let mut span_ranges: Vec<(usize, usize)> = Vec::with_capacity(line.spans.len());
    for span in &line.spans {
        let start = plain.len();
        plain.extend(span.content.chars());
        span_ranges.push((start, plain.len()));
    }
    let query_chars: Vec<char> = query_lower.chars().collect();
    if query_chars.is_empty() || query_chars.len() > plain.len() {
        return line.clone();
    }
    let plain_lower: Vec<char> = plain.iter().map(|c| c.to_ascii_lowercase()).collect();

    // All match ranges (char indices, end-exclusive).
    let qlen = query_chars.len();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i + qlen <= plain_lower.len() {
        if plain_lower[i..i + qlen] == query_chars[..] {
            ranges.push((i, i + qlen));
            i += qlen;
        } else {
            i += 1;
        }
    }
    if ranges.is_empty() {
        return line.clone();
    }

    // Rebuild spans, splitting at match boundaries.
    let mut out_spans: Vec<Span<'static>> = Vec::new();
    for (span, &(start, end)) in line.spans.iter().zip(span_ranges.iter()) {
        let content_chars: Vec<char> = span.content.chars().collect();
        let mut local: Vec<(usize, usize)> = ranges
            .iter()
            .filter_map(|&(gs, ge)| {
                let s = gs.max(start);
                let e = ge.min(end);
                (s < e).then_some((s - start, e - start))
            })
            .collect();
        local.sort_unstable();
        let mut seg_start = 0usize;
        for (ls, le) in local {
            if ls > seg_start {
                out_spans.push(Span::styled(
                    content_chars[seg_start..ls].iter().collect::<String>(),
                    span.style,
                ));
            }
            out_spans.push(Span::styled(
                content_chars[ls..le].iter().collect::<String>(),
                span.style.patch(match_style),
            ));
            seg_start = le;
        }
        if seg_start < content_chars.len() {
            out_spans.push(Span::styled(
                content_chars[seg_start..].iter().collect::<String>(),
                span.style,
            ));
        }
    }
    Line::from(out_spans)
}

fn format_relative_time(unix: u64) -> String {
    let diff = sessions::now_unix().saturating_sub(unix);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 7 * 86400 {
        format!("{}d ago", diff / 86400)
    } else {
        format!("{}w ago", diff / (7 * 86400))
    }
}

fn draw_sessions(frame: &mut Frame, app: &App, area: Rect) {
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let active_prefix_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
    };
    let active_label_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    };
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let current_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok)
    };
    let warn_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
    };

    let rule = "─".repeat(inner_w as usize);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled("Sessions", title_style)));
    lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
    lines.push(Line::default());

    if app.sessions_list.is_empty() {
        lines.push(Line::from(Span::styled(
            "no saved sessions yet — conversations are auto-saved as you chat",
            muted_style,
        )));
    } else {
        for (idx, meta) in app.sessions_list.iter().enumerate() {
            let selected = idx == app.sessions_index;
            let is_current = app.session_id.as_deref() == Some(meta.id.as_str());
            let prefix = if selected {
                Span::styled("> ", active_prefix_style)
            } else {
                Span::raw("  ")
            };
            let name = meta.display_name();
            let name_col = format!("{:<32}", truncate_inline(name, 32));
            let when = format_relative_time(meta.updated_unix);
            let info = format!("{:<10} {:>4} msgs", when, meta.message_count);
            let mut spans = vec![
                prefix,
                Span::styled(
                    name_col,
                    if selected {
                        active_label_style
                    } else {
                        Style::default()
                    },
                ),
                Span::styled(info, muted_style),
            ];
            if is_current {
                spans.push(Span::styled(" active", current_style));
            }
            lines.push(Line::from(spans));
        }
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(rule, bar_style)));
    if app.sessions_pending_delete {
        let name = app
            .sessions_list
            .get(app.sessions_index)
            .map(|m| m.display_name().to_string())
            .unwrap_or_default();
        lines.push(Line::from(Span::styled(
            format!("delete '{name}'? [y/n]"),
            warn_style,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "↑/↓ select · Enter resume · b branch · d delete · n new · Esc back",
            muted_style,
        )));
    }

    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner_x,
            y: area.y,
            width: inner_w,
            height: area.height,
        },
    );
}

fn draw_chat(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.approval_view_full && app.pending_approval.is_some() {
        draw_full_command_viewer(frame, app, area);
        return;
    }

    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(4);
    let inner_x = area.x + pad_x;

    let slash_matches = app.filtered_slash_commands();
    let slash_h: u16 = if slash_matches.is_empty() {
        0
    } else {
        let max_rows = (area.height as usize).saturating_sub(8).min(slash_matches.len());
        if max_rows > 0 {
            (max_rows as u16) + 1
        } else {
            0
        }
    };

    // Determine bottom box height: bash approval, retry/undo y/n confirm, or auto-extending input
    let approval_lines = app.pending_approval.as_ref().map(|pb| {
        let cmd_w = (inner_w as usize).saturating_sub(5).max(1);
        let mut wrapped_cmd = Vec::new();
        for raw in pb.command.split('\n') {
            wrapped_cmd.extend(markdown::wrap_plain_text(raw, cmd_w));
        }
        let is_truncated = wrapped_cmd.len() > 4;
        let cmd_rows = wrapped_cmd.len().max(1).min(4);
        (wrapped_cmd, cmd_rows, is_truncated)
    });

    let confirm_lines = if approval_lines.is_none() {
        app.pending_confirm.as_ref().map(|pc| {
            let (tag, text) = match pc {
                PendingConfirm::Retry { summary } => ("retry: ", summary.as_str()),
                PendingConfirm::Undo { summary } => ("undo:  ", summary.as_str()),
            };
            let w = (inner_w as usize).saturating_sub(tag.len()).max(1);
            let wrapped = markdown::wrap_plain_text(text, w);
            let rows = wrapped.len().max(1).min(3);
            (tag, wrapped, rows)
        })
    } else {
        None
    };

    let input_content_w = (inner_w as usize).saturating_sub(2).max(1);
    let wrapped = app.input.wrap(input_content_w);
    let max_input_lines = ((area.height as usize) * 40 / 100).max(1);
    let visible_input_lines = wrapped.lines.len().min(max_input_lines).max(1);

    let bottom_box_h: u16 = if let Some((_, cmd_rows, _)) = &approval_lines {
        (*cmd_rows as u16) + 3
    } else if let Some((_, _, rows)) = &confirm_lines {
        (*rows as u16) + 3
    } else {
        (visible_input_lines as u16) + 2
    };
    let footer_h: u16 = 1;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(slash_h),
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
    let slash_area = Rect {
        x: inner_x,
        y: chunks[1].y,
        width: inner_w,
        height: chunks[1].height,
    };
    let input_area = Rect {
        x: inner_x,
        y: chunks[2].y,
        width: inner_w,
        height: chunks[2].height,
    };
    let footer_area = Rect {
        x: inner_x,
        y: chunks[3].y,
        width: inner_w,
        height: chunks[3].height,
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent)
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
            .fg(p.muted)
            .add_modifier(Modifier::ITALIC)
    };
    let marker_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let err_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.danger)
    };

    for (idx, item) in app.messages.iter().enumerate() {
        match item {
            ChatItem::User(text) => {
                lines.extend(markdown::render_user_message(
                    text,
                    inner_w as usize,
                    no_color,
                    &p,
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
                        &p,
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

    // ── Conversation search (Ctrl+F): locate matches in the rendered lines ──
    let search_query = if app.search_active {
        app.search_input.text().trim().to_ascii_lowercase()
    } else {
        String::new()
    };
    if !search_query.is_empty() {
        app.search_matches = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| line_plain_text(l).to_ascii_lowercase().contains(&search_query))
            .map(|(i, _)| i)
            .collect();
        if app.search_current >= app.search_matches.len() {
            app.search_current = 0;
        }
        let current_line = app.search_matches.get(app.search_current).copied();
        let mut highlighted: Vec<Line<'static>> = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            if app.search_matches.contains(&i) {
                highlighted.push(highlight_line(
                    line,
                    &search_query,
                    Some(i) == current_line,
                    no_color,
                    &p,
                ));
            } else {
                highlighted.push(line.clone());
            }
        }
        lines = highlighted;
    } else if app.search_active {
        app.search_matches.clear();
        app.search_current = 0;
    }

    let total_lines = lines.len();
    let vp_h = chat_area.height as usize;
    let prev_total = app.last_total_lines;
    if app.scroll_from_bottom > 0 && app.is_streaming && total_lines > prev_total {
        app.scroll_from_bottom += total_lines - prev_total;
    }
    app.last_total_lines = total_lines;
    app.last_viewport_height = vp_h;

    let max_scroll = total_lines.saturating_sub(vp_h);
    if app.scroll_from_bottom > max_scroll {
        app.scroll_from_bottom = max_scroll;
    }
    if app.search_scroll_request {
        app.search_scroll_request = false;
        if !app.search_matches.is_empty() {
            let idx = app.search_current.min(app.search_matches.len() - 1);
            let match_line = app.search_matches[idx];
            // Center the match in the viewport when possible.
            let target_top = match_line.saturating_sub(vp_h / 2);
            app.scroll_from_bottom = max_scroll.saturating_sub(target_top);
        }
    }
    let scroll_top = max_scroll.saturating_sub(app.scroll_from_bottom);

    let show_scrollbar = max_scroll > 0 && chat_area.width >= 16 && vp_h >= 2;
    let text_area = if show_scrollbar {
        Rect {
            x: chat_area.x,
            y: chat_area.y,
            width: chat_area.width.saturating_sub(2),
            height: chat_area.height,
        }
    } else {
        chat_area
    };

    let chat_paragraph = Paragraph::new(lines).scroll((scroll_top as u16, 0));
    frame.render_widget(chat_paragraph, text_area);

    if show_scrollbar {
        let sb_x = chat_area.x + chat_area.width - 1;
        app.last_scrollbar_rect = Some((sb_x, chat_area.y, chat_area.height));
        let track_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.muted)
        };
        let thumb_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.accent)
        };
        let thumb_h = ((vp_h * vp_h) / total_lines.max(1)).clamp(1, vp_h);
        let thumb_top = if max_scroll > 0 {
            ((vp_h - thumb_h) * scroll_top) / max_scroll
        } else {
            0
        };
        for row in 0..vp_h {
            let is_thumb = row >= thumb_top && row < thumb_top + thumb_h;
            let (ch, st) = if is_thumb {
                ("┃", thumb_style)
            } else {
                ("│", track_style)
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(ch, st))),
                Rect {
                    x: sb_x,
                    y: chat_area.y + row as u16,
                    width: 1,
                    height: 1,
                },
            );
        }
    } else {
        app.last_scrollbar_rect = None;
    }

    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let rule = "─".repeat(inner_w as usize);

    // Draw `/` command palette cleanly above the input box when active
    if slash_h > 0 {
        let sel_prefix = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
        };
        let sel_cmd = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        };
        let cmd_style = Style::default();
        let desc_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.muted)
        };

        let visible_rows = (slash_h as usize).saturating_sub(1);
        let sel = app.slash_selected.min(slash_matches.len().saturating_sub(1));
        let start = if sel >= visible_rows {
            sel + 1 - visible_rows
        } else {
            0
        };

        let mut slash_lines: Vec<Line<'static>> = Vec::with_capacity(slash_h as usize);
        slash_lines.push(Line::from(Span::styled(rule.clone(), bar_style)));
        for (offset, item) in slash_matches
            .iter()
            .skip(start)
            .take(visible_rows)
            .enumerate()
        {
            let is_sel = start + offset == sel;
            let prefix = if is_sel {
                Span::styled("> ", sel_prefix)
            } else {
                Span::raw("  ")
            };
            let cname = format!("{:<26}", item.cmd);
            slash_lines.push(Line::from(vec![
                prefix,
                Span::styled(cname, if is_sel { sel_cmd } else { cmd_style }),
                Span::styled(item.desc.clone(), desc_style),
            ]));
        }
        frame.render_widget(Paragraph::new(slash_lines), slash_area);
    }

    // Draw bottom box: bash approval OR retry/undo y/n confirmation OR normal input
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(rule.clone(), bar_style))),
        Rect {
            x: input_area.x,
            y: input_area.y,
            width: inner_w,
            height: 1,
        },
    );

    if let Some((wrapped_cmd, cmd_rows, is_truncated)) = approval_lines {
        let label_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
        };
        let allow_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.ok).add_modifier(Modifier::BOLD)
        };
        let deny_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.danger)
        };
        let hint_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.muted)
        };

        let mut cmd_render: Vec<Line> = wrapped_cmd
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

        if is_truncated {
            if let Some(last) = cmd_render.last_mut() {
                last.spans.push(Span::styled(" …", hint_style));
            }
        }

        frame.render_widget(
            Paragraph::new(cmd_render),
            Rect {
                x: input_area.x,
                y: input_area.y + 1,
                width: inner_w,
                height: cmd_rows as u16,
            },
        );

        let mut actions = vec![
            Span::styled("[y] allow", allow_style),
            Span::raw("   "),
            Span::styled("[n] deny", deny_style),
        ];
        if is_truncated {
            actions.push(Span::raw("   "));
            actions.push(Span::styled("press v to view full command", hint_style));
        }

        frame.render_widget(
            Paragraph::new(Line::from(actions)),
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
    } else if let Some((tag, wrapped_msg, msg_rows)) = confirm_lines {
        let label_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
        };
        let yes_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.ok).add_modifier(Modifier::BOLD)
        };
        let no_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.danger)
        };

        let pad = " ".repeat(tag.len());
        let confirm_render: Vec<Line> = wrapped_msg
            .into_iter()
            .take(msg_rows)
            .enumerate()
            .map(|(i, seg)| {
                let prefix = if i == 0 {
                    Span::styled(tag, label_style)
                } else {
                    Span::raw(pad.clone())
                };
                Line::from(vec![prefix, Span::raw(seg)])
            })
            .collect();

        frame.render_widget(
            Paragraph::new(confirm_render),
            Rect {
                x: input_area.x,
                y: input_area.y + 1,
                width: inner_w,
                height: msg_rows as u16,
            },
        );

        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[y] confirm", yes_style),
                Span::raw("   "),
                Span::styled("[n] cancel", no_style),
            ])),
            Rect {
                x: input_area.x,
                y: input_area.y + 1 + (msg_rows as u16),
                width: inner_w,
                height: 1,
            },
        );

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(rule, bar_style))),
            Rect {
                x: input_area.x,
                y: input_area.y + 2 + (msg_rows as u16),
                width: inner_w,
                height: 1,
            },
        );
    } else {
        let prompt_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.primary).add_modifier(Modifier::BOLD)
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

    // Minimal 1-line footer
    if app.search_active {
        let query = app.search_input.text().to_string();
        let find_label_style = if no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        };
        let count_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else if query.trim().is_empty() || app.search_matches.is_empty() {
            Style::default().fg(p.warn)
        } else {
            Style::default().fg(p.ok)
        };
        let count_text = if query.trim().is_empty() {
            "type to search".to_string()
        } else if app.search_matches.is_empty() {
            "no matches".to_string()
        } else {
            format!("{}/{}", app.search_current + 1, app.search_matches.len())
        };
        let hint = " · Enter/↓ next · Shift+Enter/↑ prev · Esc close";
        let hint_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.muted)
        };
        let mut spans = vec![
            Span::styled(" find: ", find_label_style),
            Span::raw(query),
            Span::styled(format!("  [{count_text}]"), count_style),
        ];
        if spans.iter().map(|s| s.content.chars().count()).sum::<usize>() + hint.len()
            <= footer_area.width as usize
        {
            spans.push(Span::styled(hint, hint_style));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), footer_area);
        return;
    }

    let model_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.accent)
    };
    let (mode_label, mode_style) = if api::supports_speed_mode(&app.model) {
        let style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            match app.lite_speed_mode {
                SpeedMode::Fast => Style::default().fg(p.warn),
                SpeedMode::Ultrafast => Style::default().fg(p.ultrafast),
            }
        };
        (Some(app.lite_speed_mode.display()), style)
    } else if app.active_model_supports_effort() {
        let style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.secondary)
        };
        (Some(app.reasoning_effort.display()), style)
    } else {
        let style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.muted)
        };
        (None, style)
    };
    let sep_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let tps_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else if app.is_streaming {
        Style::default().fg(p.subtle)
    } else {
        Style::default().fg(p.muted)
    };
    let model_label = app.model_display();
    let tps_text = format!("{:.1} tok/s", app.current_tps);
    let mut left_spans = vec![Span::styled(model_label.clone(), model_style)];
    let mut left_len = model_label.chars().count();
    if let Some(ml) = mode_label {
        left_spans.push(Span::styled(" · ", sep_style));
        left_spans.push(Span::styled(ml, mode_style));
        left_len += 3 + ml.chars().count();
    }
    left_spans.push(Span::raw("   "));
    left_spans.push(Span::styled(tps_text.clone(), tps_style));
    left_len += 3 + tps_text.chars().count();

    let show_cost = app.cost_calculator_enabled;
    let total_cost = app.total_cost_usd();
    let cost_text = format_cost_usd(total_cost);
    let cost_len = if show_cost {
        cost_text.chars().count()
    } else {
        0
    };
    let cost_reserve = if show_cost { 2 + cost_len } else { 0 };
    let cost_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else if total_cost > 0.0 {
        Style::default().fg(p.subtle)
    } else {
        Style::default().fg(p.muted)
    };

    if app.speed_stats_mode == SpeedStatsMode::Advanced {
        let top_str = app
            .last_top_tps
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "--".to_string());
        let low_str = app
            .last_low_tps
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "--".to_string());
        let adv_len = 3 + 4 + top_str.chars().count() + 3 + 4 + low_str.chars().count();
        if left_len + adv_len + cost_reserve <= footer_area.width as usize {
            let stat_num_style = if no_color {
                Style::default().add_modifier(Modifier::DIM)
            } else {
                Style::default().fg(p.subtle)
            };
            left_spans.extend([
                Span::styled(" · ", sep_style),
                Span::styled("top ", sep_style),
                Span::styled(top_str, stat_num_style),
                Span::styled(" · ", sep_style),
                Span::styled("low ", sep_style),
                Span::styled(low_str, stat_num_style),
            ]);
            left_len += adv_len;
        }
    }

    let mut right_notice: Option<(String, Style)> = None;
    if app.scroll_from_bottom > 0 {
        let sc_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.warn)
        };
        right_notice = Some((format!("↓ {} below", app.scroll_from_bottom), sc_style));
    } else if let Some(tag) = &app.update_available {
        let up_style = if no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(p.ok)
        };
        right_notice = Some((format!("{tag} available — run pluto update"), up_style));
    }

    let fw = footer_area.width as usize;
    let notice_text = match (&right_notice, show_cost) {
        (Some((nt, ns)), true) if fw >= left_len + 3 + nt.chars().count() + 3 + cost_len => {
            Some((nt.clone(), *ns, true))
        }
        (Some((nt, ns)), false) if fw >= left_len + 3 + nt.chars().count() => {
            Some((nt.clone(), *ns, false))
        }
        _ => None,
    };

    if let Some((nt, ns, with_cost)) = notice_text {
        let extra = if with_cost { 3 + cost_len } else { 0 };
        let used = left_len + nt.chars().count() + extra;
        if fw >= used {
            let gap = fw - used;
            left_spans.push(Span::raw(" ".repeat(gap)));
            left_spans.push(Span::styled(nt, ns));
            if with_cost {
                left_spans.push(Span::styled(" · ", sep_style));
                left_spans.push(Span::styled(cost_text, cost_style));
            }
        }
    } else if show_cost && fw >= left_len + 2 + cost_len {
        let gap = fw - left_len - cost_len;
        left_spans.push(Span::raw(" ".repeat(gap)));
        left_spans.push(Span::styled(cost_text, cost_style));
    }

    frame.render_widget(Paragraph::new(Line::from(left_spans)), footer_area);
}

fn format_cost_usd(cost: f64) -> String {
    if cost <= 0.0 {
        "0.00$".to_string()
    } else if cost < 0.01 {
        format!("{cost:.4}$")
    } else {
        format!("{cost:.2}$")
    }
}

fn draw_full_command_viewer(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(pb) = &app.pending_approval else {
        return;
    };
    let no_color = app.no_color;
    let p = app.theme.palette();
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let inner_w = area.width.saturating_sub(pad_x * 2).max(10);
    let inner_x = area.x + pad_x;

    let title_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.warn).add_modifier(Modifier::BOLD)
    };
    let bar_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };
    let allow_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.ok).add_modifier(Modifier::BOLD)
    };
    let deny_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.danger)
    };
    let muted_style = if no_color {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(p.muted)
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(3),
        ])
        .split(area);

    let rule = "─".repeat(inner_w as usize);

    frame.render_widget(
        Paragraph::new(vec![
            Line::default(),
            Line::from(Span::styled("Full Command", title_style)),
            Line::from(Span::styled(rule.clone(), bar_style)),
        ]),
        Rect {
            x: inner_x,
            y: chunks[0].y,
            width: inner_w,
            height: chunks[0].height,
        },
    );

    let mut cmd_lines: Vec<Line<'static>> = Vec::new();
    for raw in pb.command.split('\n') {
        for seg in markdown::wrap_plain_text(raw, inner_w as usize) {
            cmd_lines.push(Line::from(seg));
        }
    }

    let vp_h = chunks[1].height as usize;
    let max_scroll = cmd_lines.len().saturating_sub(vp_h);
    app.approval_max_scroll = max_scroll;
    if app.approval_scroll > max_scroll {
        app.approval_scroll = max_scroll;
    }

    frame.render_widget(
        Paragraph::new(cmd_lines).scroll((app.approval_scroll as u16, 0)),
        Rect {
            x: inner_x,
            y: chunks[1].y,
            width: inner_w,
            height: chunks[1].height,
        },
    );

    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(rule, bar_style)),
            Line::from(vec![
                Span::styled("[y] allow", allow_style),
                Span::raw("   "),
                Span::styled("[n] deny", deny_style),
                Span::raw("   "),
                Span::styled("↑/↓ scroll · v/Esc back", muted_style),
            ]),
        ]),
        Rect {
            x: inner_x,
            y: chunks[2].y,
            width: inner_w,
            height: chunks[2].height,
        },
    );
}
