//! Interactive client of the same local supervisors used by CLI and MCP.
mod data;
mod form;
mod keys;
mod view;

use crate::{
    logstore,
    store::{LogPage, Project, Run},
};
use anyhow::{Result, ensure};
use crossterm::{
    cursor::Show,
    event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind},
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use data::{Samples, Snapshot, clean, label};
use ratatui::{
    Terminal,
    backend::{CrosstermBackend, TestBackend},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{self, IsTerminal},
    sync::{
        Arc,
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Runs,
    Tasks,
    Groups,
    History,
}

enum Overlay {
    Help,
    Filter,
    Command(String),
    Inputs(form::Inputs),
    Confirm {
        title: String,
        lines: Vec<String>,
        args: Vec<String>,
        scroll: usize,
    },
}

enum Update {
    Snapshot(Result<Snapshot>),
    Log(String, Result<Option<LogPage>>),
    Action(Vec<String>, u64, Result<Value>),
}

struct App {
    project: Project,
    demo: bool,
    snapshot: Arc<Snapshot>,
    force_refresh: bool,
    tasks: Vec<Value>,
    tab: Tab,
    filter: String,
    overlay: Option<Overlay>,
    rows: Vec<String>,
    selected: usize,
    logs: Vec<String>,
    log_id: String,
    log_cursor: Option<u64>,
    reading: bool,
    next_log: Instant,
    scroll: usize,
    log_rows: usize,
    navigation: u64,
    loaded: bool,
    zoom: bool,
    pending: HashSet<Vec<String>>,
    focus: Option<String>,
    follow: Option<String>,
    samples: HashMap<String, Samples>,
    notice: Option<(String, Instant)>,
    tx: Sender<Update>,
    next: Instant,
    refreshing: bool,
}

impl App {
    fn new(project: Project, tx: Sender<Update>) -> Self {
        Self {
            demo: std::env::var_os("RUNFADER_TUI_EXAMPLE").is_some(),
            project,
            tx,
            tab: Tab::Runs,
            snapshot: Arc::default(),
            force_refresh: false,
            tasks: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            filter: String::new(),
            overlay: None,
            logs: Vec::new(),
            log_id: String::new(),
            log_cursor: None,
            reading: false,
            next_log: Instant::now(),
            scroll: 0,
            log_rows: 0,
            navigation: 0,
            loaded: false,
            zoom: false,
            pending: HashSet::new(),
            focus: None,
            follow: None,
            samples: HashMap::new(),
            notice: None,
            next: Instant::now(),
            refreshing: false,
        }
    }
    fn current(&self) -> Option<&str> {
        self.rows.get(self.selected).map(String::as_str)
    }
    fn run(&self) -> Option<&Run> {
        if !matches!(self.tab, Tab::Runs | Tab::History) {
            return None;
        }
        self.snapshot.get(self.current()?)
    }
    fn message(&mut self, text: impl AsRef<str>) {
        self.notice = Some((
            clean(text.as_ref()),
            Instant::now() + Duration::from_secs(5),
        ));
    }
    fn sync(&mut self) {
        let keep = self.current().map(str::to_owned);
        let filter = self.filter.to_lowercase();
        let matches = |s: &str| filter.is_empty() || s.to_lowercase().contains(&filter);
        self.rows = match self.tab {
            Tab::Tasks => self
                .tasks
                .iter()
                .filter_map(|t| t["name"].as_str())
                .filter(|s| matches(s))
                .map(str::to_owned)
                .collect(),
            Tab::Groups => self
                .snapshot
                .groups
                .keys()
                .filter(|s| matches(s))
                .cloned()
                .collect(),
            Tab::Runs | Tab::History => self
                .snapshot
                .runs
                .iter()
                .filter(|r| {
                    let live = r.active() || r.status == "lost";
                    live == (self.tab == Tab::Runs)
                        && (matches(&label(r)) || matches(&r.id) || matches(&r.status))
                })
                .map(|r| r.id.clone())
                .collect(),
        };
        self.selected = keep
            .and_then(|id| self.rows.iter().position(|k| k == &id))
            .unwrap_or_else(|| self.selected.min(self.rows.len().saturating_sub(1)));
        self.select_log();
    }
    fn select_log(&mut self) {
        let id = self.run().map(|r| r.id.clone()).unwrap_or_default();
        if self.log_id != id {
            self.scroll = 0;
            self.log_rows = 0;
            self.logs.clear();
            self.log_cursor = None;
            self.log_id = id;
            self.next_log = Instant::now();
        }
        if self.log_id.is_empty() {
            self.zoom = false;
        }
    }

    fn read_tail(&mut self) {
        if self.reading || self.scroll > 0 || Instant::now() < self.next_log {
            return;
        }
        let Some(run) = self.run().cloned() else {
            return;
        };
        self.reading = true;
        self.next_log = Instant::now() + Duration::from_millis(750);
        let cursor = self.log_cursor;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = logstore::changed_tail(&run, 32 * 1024, cursor);
            let _ = tx.send(Update::Log(run.id, result));
        });
    }

    fn show_tail(&mut self, result: Result<String>) {
        if result.is_err() && !self.logs.is_empty() {
            self.message("Log temporarily unavailable · showing last output");
            return;
        }
        self.logs = match result {
            Ok(text) => text
                .lines()
                .rev()
                .take(500)
                .map(clean)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect(),
            Err(e) => vec![clean(&format!("Log unavailable · {e}"))],
        };
    }
    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        self.loaded = true;
        self.samples
            .retain(|id, _| snapshot.metrics.contains_key(id));
        for run in &snapshot.runs {
            if let Some(row) = snapshot.metrics.get(&run.id) {
                self.samples
                    .entry(run.id.clone())
                    .or_default()
                    .push(run, row);
            }
        }
        // A short-lived task can finish while its log is open. Keep that
        // generation selected rather than switching to an unrelated service.
        if self.focus.is_none()
            && self.tab == Tab::Runs
            && let Some(id) = self.current()
            && self.overlay.is_none()
            && (self.zoom || self.follow.as_deref() == Some(id))
            && snapshot
                .get(id)
                .is_some_and(|r| !r.active() && r.status != "lost")
        {
            self.focus = Some(id.to_owned());
        }
        self.snapshot = Arc::new(snapshot);
        if let Some(id) = &self.focus
            && let Some(run) = self.snapshot.get(id)
        {
            self.tab = if run.active() || run.status == "lost" {
                Tab::Runs
            } else {
                Tab::History
            };
            self.filter.clear();
            self.rows = vec![id.clone()];
            self.follow = self.focus.take();
            self.selected = 0;
        }
        self.sync();
    }
    fn action(&mut self, args: Vec<String>) {
        self.submit(args, None);
    }
    fn navigating(&mut self) {
        self.navigation = self.navigation.wrapping_add(1);
        self.focus = None;
        self.follow = None;
    }
    fn submit(&mut self, args: Vec<String>, input: Option<Value>) {
        if self.pending.len() >= 8 || !self.pending.insert(args.clone()) {
            self.message("Action already pending or queue full");
            return;
        }
        let (project, tx) = (self.project.clone(), self.tx.clone());
        if matches!(args[0].as_str(), "run" | "run-task" | "restart") {
            self.navigating();
        }
        let navigation = self.navigation;
        thread::spawn(move || {
            let result = data::execute(&project, &args, input);
            let _ = tx.send(Update::Action(args, navigation, result));
        });
    }
    fn receive(&mut self, update: Update) {
        match update {
            Update::Snapshot(result) => {
                self.refreshing = false;
                match result {
                    Ok(snapshot) => self.apply_snapshot(snapshot),
                    Err(e) => self.message(format!("Refresh failed · {e:#}")),
                }
            }
            Update::Log(id, result) => {
                self.reading = false;
                if self.log_id == id && self.scroll == 0 {
                    match result {
                        Ok(Some(page)) => {
                            self.log_cursor = Some(page.next_cursor);
                            self.show_tail(Ok(page.text));
                        }
                        Ok(None) => {}
                        Err(error) => self.show_tail(Err(error)),
                    }
                }
            }
            Update::Action(args, navigation, result) => {
                self.pending.remove(&args);
                self.next = Instant::now();
                match result {
                    Err(e) => {
                        if args[0] == "list-tasks" {
                            self.tasks.clear();
                            self.sync();
                        }
                        self.message(format!("{e:#}"));
                    }
                    Ok(value) if args[0] == "list-tasks" => {
                        if let Some(warning) = value["warning"].as_str() {
                            self.message(warning);
                        }
                        self.tasks = value["tasks"].as_array().cloned().unwrap_or_default();
                        self.sync();
                    }
                    Ok(value) if args[0] == "health" => {
                        if self.current() != Some(&args[1]) || navigation != self.navigation {
                            return;
                        }
                        if value["ready"] == true {
                            let probe = value["http_status"]
                                .as_u64()
                                .map_or_else(|| "TCP".into(), |code| format!("HTTP {code}"));
                            let address = value["address"].as_str().unwrap_or_default();
                            self.message(format!("Health check passed · {probe} · {address}"));
                        } else {
                            self.message(format!(
                                "Not ready · {}",
                                value["error"].as_str().unwrap_or("probe failed")
                            ));
                        }
                    }
                    Ok(value)
                        if args[0] == "down" && args.get(2).is_some_and(|s| s == "--plan") =>
                    {
                        if navigation == self.navigation
                            && self.tab == Tab::Groups
                            && self.current() == Some(&args[1])
                            && self.overlay.is_none()
                        {
                            self.review_plan(&args[1], &value);
                        }
                    }
                    Ok(value) => {
                        if navigation == self.navigation
                            && self.overlay.is_none()
                            && matches!(args[0].as_str(), "run" | "run-task" | "restart")
                        {
                            self.focus = value["id"]
                                .as_str()
                                .or_else(|| value["runs"].as_array()?.last()?["id"].as_str())
                                .map(str::to_owned);
                        }
                        self.message(format!(
                            "{} · {}",
                            args[0],
                            value["status"].as_str().unwrap_or("done")
                        ));
                    }
                }
            }
        }
    }
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = terminal::disable_raw_mode();
    }
}

pub fn show(project: Project, once: bool) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(project, tx);
    if once {
        app.apply_snapshot(Snapshot::read(&app.project, None)?);
        if let Some(run) = app.run() {
            app.show_tail(logstore::bounded_plain_tail(run, 32 * 1024));
        }
        let mut term = Terminal::new(TestBackend::new(112, 30))?;
        term.draw(|frame| view::draw(frame, &mut app))?;
        let buffer = term.backend().buffer();
        for y in 0..buffer.area.height {
            let mut line = String::new();
            let mut x = 0;
            while x < buffer.area.width {
                let part = buffer[(x, y)].symbol();
                line.push_str(part);
                x += unicode_width::UnicodeWidthStr::width(part).max(1) as u16;
            }
            println!("{}", line.trim_end());
        }
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "an interactive terminal is required, use 'runfader tui --once' for a snapshot"
    );
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    let mut term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    term.clear()?;
    let mut dirty = true;
    let mut closing = false;
    let mut visible = false;
    loop {
        for update in rx.try_iter() {
            dirty |= !matches!(update, Update::Log(_, Ok(None)));
            app.receive(update);
        }
        if closing && app.pending.is_empty() {
            break;
        }
        if visible {
            app.read_tail();
        }
        if app
            .notice
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() >= *until)
        {
            app.notice = None;
            dirty = true;
        }
        if !app.refreshing && Instant::now() >= app.next {
            app.refreshing = true;
            app.next = Instant::now() + Duration::from_millis(1500);
            let (project, tx) = (app.project.clone(), app.tx.clone());
            let previous = (!std::mem::take(&mut app.force_refresh)).then(|| app.snapshot.clone());
            thread::spawn(move || {
                let _ = tx.send(Update::Snapshot(Snapshot::read(
                    &project,
                    previous.as_deref(),
                )));
            });
        }
        if dirty {
            term.draw(|frame| {
                visible = view::fits(frame.area());
                view::draw(frame, &mut app)
            })?;
            dirty = false;
        }
        if event::poll(Duration::from_millis(90))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if closing {
                        continue;
                    }
                    if !visible
                        && !matches!(
                            key.code,
                            event::KeyCode::Char('q' | 'c') | event::KeyCode::Esc
                        )
                    {
                        continue;
                    }
                    if (!visible && key.code == event::KeyCode::Char('q')) || app.key(key) {
                        if app.demo && !app.pending.is_empty() {
                            closing = true;
                            app.message("Finishing demo action before cleanup…");
                            dirty = true;
                            continue;
                        }
                        break;
                    }
                    dirty = true;
                }
                Event::Paste(value) if visible && !closing => {
                    app.paste(&value);
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
    }
    Ok(())
}
