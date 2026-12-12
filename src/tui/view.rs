use super::{App, Overlay, Tab, clean, label};
use crate::store::{Actor, Run};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MINT: Color = Color::Indexed(79);
const BLUE: Color = Color::Indexed(111);
const DIM: Color = Color::Indexed(245);
const MAUVE: Color = Color::Indexed(183);
const RED: Color = Color::Indexed(210);
const GOLD: Color = Color::Indexed(222);
const BORDER: Color = Color::Indexed(240);
const SELECT: Color = Color::Indexed(24);

fn fg(color: Color) -> Style {
    Style::default().fg(color)
}
fn bold(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}
fn row(area: Rect, n: u16) -> Rect {
    Rect::new(area.x, area.y + n, area.width, 1)
}
fn status(s: &str) -> Color {
    match s {
        "running" => MINT,
        "stopping" | "starting" => GOLD,
        "failed" | "lost" => RED,
        "exited" => BLUE,
        _ => DIM,
    }
}
fn fit(text: &str, width: usize) -> String {
    let size = text.width();
    if size <= width {
        return format!("{text}{}", " ".repeat(width - size));
    }
    if width == 0 {
        return String::new();
    }
    let mut left = width - 1;
    let mut field = String::new();
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if w > left {
            break;
        }
        field.push(c);
        left -= w;
    }
    format!("{field}…{}", " ".repeat(left))
}
fn panel(frame: &mut Frame, area: Rect, title: &str, color: Color) -> Rect {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(fg(BORDER))
        .title(Span::styled(format!(" {title} "), bold(color)));
    let inside = block.inner(area);
    frame.render_widget(block, area);
    inside
}

pub(super) fn fits(area: Rect) -> bool {
    area.width >= 46 && area.height >= 14
}

pub(super) fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if !fits(area) {
        frame.render_widget(
            Paragraph::new("Runfader · resize to 46×14 or larger · q quit")
                .style(fg(GOLD))
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let project = clean(
        &app.project
            .root
            .file_name()
            .unwrap_or(app.project.root.as_os_str())
            .to_string_lossy(),
    );
    let live = app.snapshot.runs.iter().filter(|r| r.active()).count();
    let agents = app
        .snapshot
        .runs
        .iter()
        .filter(|r| r.active() && r.actor == Actor::Agent)
        .count();
    let pinned = app
        .snapshot
        .runs
        .iter()
        .filter(|r| r.active() && r.pinned)
        .count();
    let totals = if area.width >= 70 {
        format!(
            "● {live} active   {agents} agent {}   {pinned} pinned ",
            if agents == 1 { "run" } else { "runs" }
        )
    } else {
        format!("● {live} active ")
    };
    let name_width = usize::from(area.width).saturating_sub(totals.width() + 14);
    frame.render_widget(
        Line::from(vec![
            Span::styled(" RUNFADER ", bold(Color::Black).bg(MINT)),
            Span::styled("  / ", fg(DIM)),
            Span::styled(fit(&project, name_width), bold(Color::Reset)),
            Span::styled(totals, fg(MINT)),
        ]),
        row(area, 0),
    );
    let mut tabs = Vec::new();
    for (tab, name) in [
        (Tab::Runs, "1 Runs"),
        (Tab::Tasks, "2 Tasks"),
        (Tab::Groups, "3 Groups"),
        (Tab::History, "4 History"),
    ] {
        let style = if tab == app.tab {
            bold(Color::White).bg(SELECT)
        } else {
            fg(DIM)
        };
        tabs.push(Span::styled(
            format!("{} {name} ", if app.tab == tab { "▸" } else { " " }),
            style,
        ));
        tabs.push(Span::raw(" "));
    }
    if !app.filter.is_empty() {
        tabs.push(Span::styled(format!("/ {}", app.filter), fg(GOLD)));
    }
    frame.render_widget(Line::from(tabs), row(area, 2));
    let body = Rect::new(area.x, area.y + 3, area.width, area.height - 5);
    app.log_rows = if app.zoom {
        detail(frame, body, app)
    } else {
        let (left, right) = if area.width >= 108 {
            let w = ((u32::from(area.width) * 53 / 100) as u16).min(88);
            (
                Rect::new(body.x, body.y, w, body.height),
                Rect::new(body.x + w, body.y, body.width - w, body.height),
            )
        } else {
            let h = ((u32::from(body.height) * 2 / 5) as u16).max(4);
            (
                Rect::new(body.x, body.y, body.width, h),
                Rect::new(body.x, body.y + h, body.width, body.height - h),
            )
        };
        list(frame, left, app);
        detail(frame, right, app)
    };
    app.scroll = app.scroll.min(app.log_rows.saturating_sub(1));
    let (msg, color) = if matches!(app.overlay, Some(Overlay::Confirm { .. })) {
        ("Review the action before confirming".into(), GOLD)
    } else if let Some((msg, _)) = &app.notice {
        (msg.clone(), GOLD)
    } else if let Some(msg) = &app.snapshot.warning {
        (clean(msg), RED)
    } else if !app.pending.is_empty() {
        ("Working…  Controls stay available".into(), GOLD)
    } else if app.zoom {
        ("PgUp/PgDn scroll   End follow   Esc back".into(), BLUE)
    } else {
        match app.tab {
            Tab::Tasks => ("Enter run task   / filter   F5 reload".into(), BLUE),
            Tab::Groups => ("Enter review shutdown   / filter".into(), BLUE),
            Tab::Runs if app.rows.is_empty() && app.demo => {
                ("t restart demo tasks   q clean up".into(), BLUE)
            }
            Tab::Runs if app.rows.is_empty() => {
                ("t browse project tasks   : start a command".into(), BLUE)
            }
            Tab::History => ("Enter logs   r restart   / filter".into(), BLUE),
            _ => (
                "Enter logs   s stop   r restart   p pin   a take over   h health".into(),
                BLUE,
            ),
        }
    };
    frame.render_widget(
        Line::styled(format!(" {msg}"), fg(color)),
        row(area, area.height - 2),
    );
    let help = if app.demo && area.width >= 78 {
        if app.snapshot.groups.contains_key("dev") {
            " DEMO    3 Groups → Enter on dev to keep the shared preview    q clean up"
        } else if app.snapshot.groups.contains_key("review") {
            " DEMO    1 Runs → h on preview to check HTTP health    q clean up"
        } else {
            " DEMO    t browse demo tasks    q clean up"
        }
    } else if app.demo {
        " DEMO    3 Groups    ? help    q clean up"
    } else if area.width >= 78 {
        " ↑↓ select   Tab switch   t tasks   : command   / filter   ? help   q detach"
    } else {
        " ↑↓ move   t tasks   : run   ? help   q quit"
    };
    frame.render_widget(Line::styled(help, fg(DIM)), row(area, area.height - 1));
    if let Some(overlay) = &app.overlay {
        popup(frame, area, app, overlay);
    }
}

fn list(frame: &mut Frame, area: Rect, app: &App) {
    let title = match app.tab {
        Tab::Runs => "Live processes",
        Tab::History => "Run history",
        Tab::Tasks => "Launch",
        Tab::Groups => "Group claims",
    };
    let count = app.rows.len();
    let position = if count == 0 { 0 } else { app.selected + 1 };
    let inner = panel(frame, area, &format!("{title}  {position}/{count}"), MINT);
    if count == 0 {
        let hint = if !app.loaded && app.tab != Tab::Tasks {
            "Reading project…"
        } else if !app.filter.is_empty() {
            "No matches · Esc clears the filter"
        } else {
            match app.tab {
                Tab::Runs => "No active runs. Start a task with t.",
                Tab::History => "Completed runs will appear here.",
                Tab::Tasks if !app.pending.is_empty() => "Reading project tasks…",
                Tab::Tasks => "No tasks found. Try : to run a shell command.",
                Tab::Groups => "Launch a configured service or group from Tasks first.",
            }
        };
        frame.render_widget(
            Paragraph::new(hint)
                .wrap(Wrap { trim: true })
                .style(fg(DIM)),
            inner,
        );
        if app.loaded && app.tab == Tab::Runs && app.filter.is_empty() {
            recent(frame, inner, app, 3);
        }
        return;
    }
    let space = usize::from(inner.height.saturating_sub(1));
    let start = app
        .selected
        .saturating_sub(space / 2)
        .min(count.saturating_sub(space));
    let width = usize::from(inner.width).saturating_sub(3);
    let list_view = matches!(app.tab, Tab::Tasks | Tab::Groups);
    let pid = width >= 54 && app.tab == Tab::Runs;
    let name_width = width.saturating_sub(match app.tab {
        Tab::Runs => {
            if pid {
                37
            } else {
                28
            }
        }
        Tab::History => 28,
        _ => 20,
    });
    let headings = if list_view {
        format!(
            "{}{}",
            fit("NAME", name_width),
            if app.tab == Tab::Groups {
                "MEMBERS"
            } else {
                "SOURCE"
            }
        )
    } else if app.tab == Tab::History {
        format!("{}STATE     EXIT        AGE", fit("NAME", name_width))
    } else {
        format!(
            "{}STATE      {}    CPU      RAM",
            fit("NAME", name_width),
            if pid { "    PID  " } else { "" }
        )
    };
    frame.render_widget(
        Line::styled(format!("   {headings}"), fg(DIM)),
        row(inner, 0),
    );
    for (n, key) in app.rows.iter().enumerate().skip(start).take(space) {
        let selected = app.selected == n;
        let name = if selected {
            bold(Color::White)
        } else {
            fg(Color::Reset)
        };
        let mut spans = vec![Span::styled(
            if selected { " ▸ " } else { "   " },
            bold(MINT),
        )];
        match app.tab {
            Tab::Tasks | Tab::Groups => {
                spans.push(Span::styled(fit(&clean(key), name_width - 1), name));
                let source = if app.tab == Tab::Groups {
                    let count = app.snapshot.groups[key].len();
                    format!("{count} {}", if count == 1 { "run" } else { "runs" })
                } else {
                    app.tasks
                        .iter()
                        .find(|t| t["name"] == *key)
                        .and_then(|t| t["source"].as_str())
                        .map(clean)
                        .unwrap_or_default()
                };
                spans.push(Span::styled(
                    format!(" {source}"),
                    fg(if selected { Color::White } else { MAUVE }),
                ));
            }
            _ => {
                let Some(run) = app.snapshot.get(key) else {
                    continue;
                };
                let title = format!("{}{}", if run.pinned { "◆ " } else { "" }, label(run));
                spans.push(Span::styled(fit(&title, name_width - 1), name));
                spans.push(Span::styled(
                    format!(" {:<10}", clean(&run.status)),
                    fg(status(&run.status)),
                ));
                if app.tab == Tab::History {
                    let code = run.exit_code.map_or("-".into(), |c| c.to_string());
                    let age = crate::store::now()
                        .saturating_sub(run.ended_ms.unwrap_or(run.created_ms))
                        / 1000;
                    let age = if age >= 86400 {
                        format!("{}d", age / 86400)
                    } else if age >= 3600 {
                        format!("{}h", age / 3600)
                    } else if age >= 60 {
                        format!("{}m", age / 60)
                    } else {
                        format!("{age}s")
                    };
                    spans.push(Span::raw(format!("{code:<12}{age}")));
                } else {
                    if pid {
                        spans.push(Span::raw(format!(
                            "{:>7}  ",
                            run.pid.map_or("-".into(), |v| v.to_string())
                        )));
                    }
                    let (cpu, mem) = usage(app, run);
                    spans.push(Span::styled(
                        format!("{cpu:>7} {mem:>8}"),
                        fg(if selected { Color::White } else { BLUE }),
                    ));
                }
            }
        }
        let mut line = Line::from(spans);
        if selected {
            line = line.style(Style::default().bg(SELECT));
        }
        frame.render_widget(line, row(inner, (n - start + 1) as u16));
    }
    if app.tab == Tab::Runs && app.filter.is_empty() && count + 5 < space {
        recent(frame, inner, app, count as u16 + 3);
    }
}

fn recent(frame: &mut Frame, area: Rect, app: &App, top: u16) {
    if area.height < top + 2 {
        return;
    }
    let runs = app
        .snapshot
        .runs
        .iter()
        .filter(|r| !r.active() && r.status != "lost")
        .take(usize::from(area.height - top - 1).min(5));
    for (i, run) in runs.enumerate() {
        if i == 0 {
            frame.render_widget(
                Line::styled("   RECENT    ·    4 History", fg(DIM)),
                row(area, top),
            );
        }
        let name = fit(&label(run), usize::from(area.width.saturating_sub(31)));
        let code = if run.status == "stopped" {
            run.stop_method.clone().unwrap_or_default()
        } else {
            run.exit_code.map_or(String::new(), |n| format!("exit {n}"))
        };
        frame.render_widget(
            Line::from(vec![
                Span::styled(format!("   {name} "), fg(DIM)),
                Span::styled(
                    format!("{:<10}{code}", clean(&run.status)),
                    fg(status(&run.status)),
                ),
            ]),
            row(area, top + i as u16 + 1),
        );
    }
}

fn usage(app: &App, run: &Run) -> (String, String) {
    let Some(row) = app
        .snapshot
        .metrics
        .get(&run.id)
        .filter(|m| m["pid"].as_u64() == run.pid.map(u64::from))
    else {
        return ("—".into(), "—".into());
    };
    let cpu = row["cpu_percent"]
        .as_f64()
        .map_or("—".into(), |v| format!("{v:.1}%"));
    let ram = row["rss_bytes"].as_f64().map_or("—".into(), |v| {
        if v >= 1073741824. {
            format!("{:.1} GiB", v / 1073741824.)
        } else {
            format!("{:.0} MiB", v / 1048576.)
        }
    });
    (cpu, ram)
}

fn spark(values: &std::collections::VecDeque<f64>, min: f64) -> String {
    let top = values.iter().copied().fold(min, f64::max);
    let symbols = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let bars: String = values
        .iter()
        .skip(values.len().saturating_sub(14))
        .map(|&n| symbols[((n / top) * 7.).round().clamp(0., 7.) as usize])
        .collect();
    format!("{bars:>14}")
}

fn detail(frame: &mut Frame, area: Rect, app: &App) -> usize {
    if let Some(run) = app.run() {
        return run_panel(frame, area, app, run);
    }
    let current = app.current().unwrap_or_default();
    let mut lines = Vec::new();
    if let Some(task) = app
        .tasks
        .iter()
        .find(|t| t["name"] == current && app.tab == Tab::Tasks)
    {
        let inner = panel(frame, area, "Task details", MAUVE);
        lines.push(Line::styled(clean(current), bold(MINT)));
        for (key, title) in [
            ("source", "Source"),
            ("service", "Service"),
            ("unavailable", "Unavailable"),
        ] {
            if let Some(text) = task[key].as_str() {
                lines.push(Line::raw(format!("{title} · {}", clean(text))));
            }
        }
        if let Some(argv) = task["argv"].as_array() {
            lines.push(Line::raw(clean(
                &argv
                    .iter()
                    .filter_map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            )));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            if task.get("inputs").is_some() || task["needs_file"] == true {
                "Enter to provide the required inputs."
            } else {
                "Runs in the current project. Use trusted tasks only."
            },
            fg(DIM),
        ));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    } else if app.tab == Tab::Groups
        && let Some(ids) = app.snapshot.groups.get(current)
    {
        let inner = panel(frame, area, "Recorded members", MAUVE);
        for id in ids {
            if let Some(r) = app.snapshot.get(id) {
                lines.push(Line::from(vec![
                    Span::styled(format!("{:<11}", clean(&r.status)), fg(status(&r.status))),
                    Span::raw(label(r)),
                ]));
            } else {
                lines.push(Line::styled(format!("Missing · {}", clean(id)), fg(RED)));
            }
        }
        frame.render_widget(Paragraph::new(lines), inner);
    } else if app.demo {
        let inner = panel(frame, area, "Shared preview", BLUE);
        frame.render_widget(Paragraph::new("In Groups, select dev and review the plan. The preview stays up for review. Press q to end the demo.").wrap(Wrap{trim:true}),inner);
    } else {
        let inner = panel(frame, area, "Quick start", BLUE);
        let lines = vec![
            Line::styled("Run a task from this terminal", bold(MINT)),
            Line::raw(""),
            Line::raw("t   Browse scripts, services and groups"),
            Line::raw(":   Enter a shell command"),
            Line::raw("4   Inspect past runs and logs"),
            Line::raw("?   Show all shortcuts"),
            Line::raw(""),
            Line::styled("Closing the dashboard leaves services running.", fg(DIM)),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
    0
}

fn run_panel(frame: &mut Frame, area: Rect, app: &App, run: &Run) -> usize {
    let title = fit(&label(run), (area.width as usize).saturating_sub(9));
    let state = if app.scroll > 0 {
        "PAUSED"
    } else if run.active() {
        "LIVE"
    } else {
        "LOG"
    };
    let inner = panel(
        frame,
        area,
        &format!("{} · {}", state, title.trim_end()),
        if app.scroll > 0 { GOLD } else { MINT },
    );
    let width = inner.width as usize;
    let mut facts = Vec::new();
    if !app.zoom {
        let source = if let Some(client) = &run.client {
            clean(client)
        } else if run.actor == Actor::Agent {
            "Agent".into()
        } else {
            "Developer".into()
        };
        let pid = run
            .pid
            .filter(|_| run.active())
            .map_or(String::new(), |p| format!("PID {p} · "));
        facts.push(Line::from(vec![
            Span::styled(
                format!("{}  ", clean(&run.status)),
                bold(status(&run.status)),
            ),
            Span::raw(format!("{pid}{source}")),
            Span::styled(if run.pinned { "  ◆ PINNED" } else { "" }, fg(GOLD)),
        ]));
        if inner.height >= 8 {
            facts.push(Line::styled(clean(&run.id), fg(DIM)));
            if let Some(owner) = &run.owner {
                facts.push(Line::styled(
                    format!("Session · {}", clean(owner)),
                    fg(MAUVE),
                ));
            }
            if let Some(code) = run.exit_code {
                facts.push(Line::styled(
                    format!("Exit code · {code}"),
                    fg(status(&run.status)),
                ));
            }
            if let Some(ports) = app.snapshot.ports.get(&run.id) {
                facts.push(Line::styled(format!("TCP · {ports}"), fg(BLUE)));
            }
            let groups = app
                .snapshot
                .groups
                .iter()
                .filter(|(_, ids)| ids.contains(&run.id))
                .map(|(name, _)| clean(name))
                .collect::<Vec<_>>();
            if !groups.is_empty() {
                facts.push(Line::styled(
                    format!("Groups · {}", groups.join(", ")),
                    fg(BLUE),
                ));
            }
            if let Some(reason) = &run.reason {
                facts.push(Line::raw(clean(reason)));
            }
            if let Some(err) = &run.error {
                facts.push(Line::styled(clean(err), fg(RED)));
            }
            if let Some(s) = app.samples.get(&run.id) {
                let (cpu, mem) = usage(app, run);
                let partial = app.snapshot.metrics[&run.id]["partial"] == true;
                let marker = if partial { "≈" } else { " " };
                facts.push(Line::from(vec![Span::styled(
                    format!("CPU{marker}{cpu:>7}  {}", spark(&s.cpu, 100.)),
                    fg(MINT),
                )]));
                facts.push(Line::styled(
                    format!("RAM{marker}{mem:>7}  {}", spark(&s.memory, 1.)),
                    fg(MAUVE),
                ));
            }
        }
        facts.truncate(inner.height.saturating_sub(3) as usize);
        facts.push(Line::styled("─".repeat(width), fg(BORDER)));
    }
    let room = (inner.height as usize).saturating_sub(facts.len());
    frame.render_widget(Paragraph::new(facts), inner);
    let mut wrapped = Vec::new();
    for line in &app.logs {
        let color = if ["ERROR", "error:", "FATAL", "panic", "Traceback", "failed"]
            .iter()
            .any(|key| line.contains(key))
        {
            RED
        } else if line.contains("WARN") {
            GOLD
        } else {
            Color::Reset
        };
        wrap(line, width, |s| wrapped.push(Line::styled(s, fg(color))));
    }
    // Scroll rendered rows so even a single very long line is navigable.
    let max_scroll = wrapped.len().saturating_sub(room).max(1);
    let end = wrapped
        .len()
        .saturating_sub(app.scroll.min(wrapped.len().saturating_sub(room)));
    let mut visible = wrapped
        .drain(end.saturating_sub(room)..end)
        .collect::<Vec<_>>();
    if visible.is_empty() {
        visible.push(Line::styled(
            if run.active() {
                "Waiting for output…"
            } else {
                "No retained output."
            },
            fg(DIM),
        ));
    }
    frame.render_widget(
        Paragraph::new(visible),
        Rect::new(
            inner.x,
            inner.bottom() - room as u16,
            inner.width,
            room as u16,
        ),
    );
    if app.logs.is_empty() {
        0
    } else {
        max_scroll + 1
    }
}

fn wrap<'a>(line: &'a str, width: usize, mut push: impl FnMut(&'a str)) {
    let (mut start, mut used) = (0, 0);
    for (i, c) in line.char_indices() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            push(&line[start..i]);
            start = i;
            used = 0;
        }
        used += w;
    }
    push(&line[start..]);
}

fn popup(frame: &mut Frame, area: Rect, app: &App, overlay: &Overlay) {
    let (title, body, hint, scroll) = match overlay {
        Overlay::Help => (
            "Keyboard shortcuts",
            vec![
                "1 Runs   2 Tasks   3 Groups   4 History".into(),
                "↑ ↓ / j k   Select      / Filter      F5 Refresh".into(),
                "Enter       Expand log, launch task or review group".into(),
                "PgUp/PgDn   Pause and scroll    End  Follow".into(),
                "s Stop      f Force stop        r Restart".into(),
                "p Pin       a Take over         h Check health".into(),
                if app.demo {
                    "t Task picker     g Groups".into()
                } else {
                    ": Command   t Task picker       g Groups".into()
                },
                if app.demo {
                    "q / Ctrl+C  Close and clean up this demo".into()
                } else {
                    "q / Ctrl+C  Detach and leave services running".into()
                },
            ],
            "Any key to close",
            0,
        ),
        Overlay::Filter => (
            "Filter",
            vec![format!("/ {}▏", app.filter)],
            "Enter keep · Esc clear",
            0,
        ),
        Overlay::Inputs(form) => ("Task input", form.lines(), "Enter continue · Esc cancel", 0),
        Overlay::Command(line) => (
            "New shell command",
            vec![format!("› {line}▏")],
            "Enter review · Esc cancel",
            0,
        ),
        Overlay::Confirm {
            title,
            lines,
            args,
            scroll,
        } => (
            title.as_str(),
            lines.clone(),
            if args.is_empty() {
                "Blocked · Esc close"
            } else {
                "y confirm · n cancel · ↑↓ scroll"
            },
            *scroll,
        ),
    };
    let width = area.width.saturating_sub(4).min(88);
    let inner_width = width.saturating_sub(2) as usize;
    let mut text = Vec::new();
    for line in &body {
        wrap(line, inner_width, |s| text.push(Line::raw(s)));
    }
    let rows = text.len();
    let height = (rows + 4).min(area.height.saturating_sub(2) as usize) as u16;
    let outer = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, outer);
    let inner = panel(frame, outer, title, GOLD);
    let style = fg(Color::Reset);
    let max_scroll = rows.saturating_sub(inner.height.saturating_sub(1) as usize);
    let offset = if matches!(
        overlay,
        Overlay::Filter | Overlay::Command(_) | Overlay::Inputs(_)
    ) {
        max_scroll
    } else {
        scroll.min(max_scroll)
    };
    frame.render_widget(
        Paragraph::new(text)
            .style(style)
            .scroll((offset.min(u16::MAX as usize) as u16, 0)),
        Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
    );
    frame.render_widget(Line::styled(hint, bold(MINT)), row(inner, inner.height - 1));
}
