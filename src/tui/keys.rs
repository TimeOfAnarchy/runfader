use super::{App, Overlay, Tab, clean, data, label};
use crate::store::Actor;
use crossterm::event::{KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::Value;
use std::time::Instant;

impl App {
    fn switch(&mut self, tab: Tab) {
        self.tab = tab;
        self.selected = 0;
        self.filter.clear();
        self.rows.clear();
        self.zoom = false;
        self.navigating();
        self.sync();
        if tab == Tab::Tasks {
            self.action(vec!["list-tasks".into()]);
        }
    }

    pub(super) fn review_plan(&mut self, group: &str, plan: &Value) {
        let Some(token) = plan["token"].as_str() else {
            self.message("Invalid shutdown plan");
            return;
        };
        let lines = plan["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|step| {
                let shared = step["shared_with"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                let reason = if !shared.is_empty() {
                    format!(" · shared with {shared}")
                } else {
                    step["blocked"].as_str().unwrap_or_default().to_owned()
                };
                clean(&format!(
                    "{:<11} {}  {}{}{}",
                    step["action"].as_str().unwrap_or("?"),
                    step["name"].as_str().unwrap_or("-"),
                    step["id"].as_str().unwrap_or("-"),
                    if step["pinned"] == true {
                        " · pinned"
                    } else {
                        ""
                    },
                    reason
                ))
            })
            .collect();
        let args = if plan["can_apply"] == true {
            vec!["down".into(), group.into(), "--expect".into(), token.into()]
        } else {
            Vec::new()
        };
        self.overlay = Some(Overlay::Confirm {
            title: format!("Shutdown plan · {}", clean(group)),
            lines,
            args,
            scroll: 0,
        });
    }

    fn control(&mut self, key: char) {
        let Some(run) = self.run() else { return };
        let (verb, title) = match key {
            's' if run.active() || run.status == "lost" => ("stop", "Stop this run?"),
            'f' if run.active() => ("stop", "Force stop the entire process tree?"),
            'r' => ("restart", "Restart this run?"),
            'p' if run.pinned => ("unpin", "Allow agent control again?"),
            'p' => ("pin", "Reserve this run for human control?"),
            'a' if run.actor == Actor::Agent && run.status == "running" => {
                ("adopt", "Take over this agent run and keep it pinned?")
            }
            'h' if run.probe.is_some() && run.status == "running" => {
                self.action(vec!["health".into(), run.id.clone()]);
                return;
            }
            _ => {
                self.message("Action unavailable for this run");
                return;
            }
        };
        let mut args = vec![verb.into(), run.id.clone()];
        if verb == "stop" {
            args.push("--no-wait".into());
        }
        if key == 'f' {
            args.push("--force".into());
        }
        let mut lines = vec![label(run), clean(&format!("{} · {}", run.id, run.status))];
        if run.pinned {
            lines.push("Pinned for human control".into());
        }
        let groups = self
            .snapshot
            .groups
            .iter()
            .filter(|(_, ids)| ids.contains(&run.id))
            .map(|(name, _)| clean(name))
            .collect::<Vec<_>>();
        if !groups.is_empty() {
            lines.push(format!("Groups · {}", groups.join(", ")));
        }
        self.overlay = Some(Overlay::Confirm {
            title: title.into(),
            lines,
            args,
            scroll: 0,
        });
    }
    fn enter(&mut self) {
        let Some(id) = self.current().map(str::to_owned) else {
            return;
        };
        match self.tab {
            Tab::Tasks => {
                if self.pending.iter().any(|args| args[0] == "list-tasks") {
                    self.message("Refreshing tasks · try again when ready");
                    return;
                }
                let Some(row) = self.tasks.iter().find(|r| r["name"] == id) else {
                    return;
                };
                if let Some(reason) = row["unavailable"].as_str() {
                    self.message(format!("Unavailable · {reason}"));
                    return;
                }
                if let Some(form) = super::form::Inputs::from_task(row) {
                    self.overlay = Some(Overlay::Inputs(form));
                    return;
                }
                self.action(vec!["run-task".into(), "--".into(), id]);
            }
            Tab::Groups => self.action(vec!["down".into(), id, "--plan".into()]),
            _ => self.zoom = !self.zoom,
        }
    }

    pub(super) fn paste(&mut self, text: &str) {
        let target = match &mut self.overlay {
            Some(Overlay::Filter) => &mut self.filter,
            Some(Overlay::Command(line)) => line,
            Some(Overlay::Inputs(form)) if !form.is_choice() => &mut form.text,
            _ => return,
        };
        if clean(text) != text || text.chars().count() + target.chars().count() > 2048 {
            self.message("Paste ignored · use one line up to 2048 characters");
            return;
        }
        target.push_str(text);
        if matches!(self.overlay, Some(Overlay::Filter)) {
            self.sync();
        }
    }

    pub(super) fn key(&mut self, event: KeyEvent) -> bool {
        let key = event.code;
        if key == K::Char('c') && event.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        if event.kind == KeyEventKind::Repeat
            && !matches!(
                key,
                K::Up | K::Down | K::PageUp | K::PageDown | K::Backspace
            )
        {
            return false;
        }
        if let Some(overlay) = self.overlay.take() {
            match overlay {
                Overlay::Help => {}
                Overlay::Inputs(mut form) => {
                    match key {
                        K::Esc => return false,
                        K::Up => form.cycle(-1),
                        K::Down => form.cycle(1),
                        K::Enter => {
                            if form.finish_field() {
                                self.submit(
                                    vec![
                                        "run-task".into(),
                                        "--params-stdin".into(),
                                        "--".into(),
                                        form.task,
                                    ],
                                    Some(form.params),
                                );
                                return false;
                            }
                        }
                        _ if !form.is_choice() => edit(key, &mut form.text),
                        _ => {}
                    }
                    self.overlay = Some(Overlay::Inputs(form));
                }
                Overlay::Confirm {
                    title,
                    lines,
                    args,
                    mut scroll,
                } => match key {
                    K::Char('y') if !args.is_empty() => self.action(args),
                    K::Char('n' | 'q') | K::Esc => {}
                    _ => {
                        if key == K::Down {
                            scroll = scroll.saturating_add(1);
                        }
                        if key == K::Up {
                            scroll = scroll.saturating_sub(1);
                        }
                        self.overlay = Some(Overlay::Confirm {
                            title,
                            lines,
                            args,
                            scroll,
                        });
                    }
                },
                Overlay::Filter => {
                    match key {
                        K::Esc => self.filter.clear(),
                        K::Enter => {}
                        other => {
                            edit(other, &mut self.filter);
                            self.overlay = Some(Overlay::Filter);
                        }
                    }
                    self.sync();
                }
                Overlay::Command(mut line) => match key {
                    K::Esc => {}
                    K::Enter if !line.trim().is_empty() => {
                        self.overlay = Some(Overlay::Confirm {
                            title: "Run a shell command in this project?".into(),
                            lines: vec![line.clone()],
                            args: data::shell(line),
                            scroll: 0,
                        });
                    }
                    other => {
                        edit(other, &mut line);
                        self.overlay = Some(Overlay::Command(line));
                    }
                },
            }
            return false;
        }
        let max = self.rows.len().saturating_sub(1);
        if matches!(
            key,
            K::Char(':' | '/' | '?' | 'j' | 'k') | K::Up | K::Down | K::Enter | K::F(1)
        ) {
            self.navigating();
        }
        match key {
            K::Char('q') => return true,
            K::Char('?') | K::F(1) => self.overlay = Some(Overlay::Help),
            K::Char('1') => self.switch(Tab::Runs),
            K::Char('2' | 't') => self.switch(Tab::Tasks),
            K::Char('3' | 'g') => self.switch(Tab::Groups),
            K::Char('4') => self.switch(Tab::History),
            K::Tab => self.switch(match self.tab {
                Tab::Runs => Tab::Tasks,
                Tab::Tasks => Tab::Groups,
                Tab::Groups => Tab::History,
                Tab::History => Tab::Runs,
            }),
            K::Char(':') if self.demo => self.message("Exit the demo to run your own commands"),
            K::Char(':') => self.overlay = Some(Overlay::Command(String::new())),
            K::Char('/') => self.overlay = Some(Overlay::Filter),
            K::Esc if self.zoom => self.zoom = false,
            K::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.sync();
            }
            K::Esc => self.switch(Tab::Runs),
            K::Up | K::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                self.select_log();
            }
            K::Down | K::Char('j') => {
                self.selected = (self.selected + 1).min(max);
                self.select_log();
            }
            K::PageUp if self.log_rows > 0 => {
                self.scroll = (self.scroll + 6).min(self.log_rows - 1)
            }
            K::PageDown => {
                self.scroll = self.scroll.saturating_sub(6);
                self.next_log = Instant::now();
            }
            K::End => {
                self.scroll = 0;
                self.next_log = Instant::now();
            }
            K::Enter => self.enter(),
            K::Char(c @ ('s' | 'f' | 'r' | 'p' | 'a' | 'h')) => self.control(c),
            K::F(5) => {
                self.force_refresh = true;
                self.log_cursor = None;
                self.next_log = Instant::now();
                self.next = Instant::now();
                if self.tab == Tab::Tasks {
                    self.action(vec!["list-tasks".into()]);
                }
            }
            _ => {}
        }
        false
    }
}
fn edit(key: K, line: &mut String) {
    match key {
        K::Backspace => {
            line.pop();
        }
        K::Char(c) if !c.is_control() && line.chars().count() < 2048 => line.push(c),
        _ => {}
    }
}
