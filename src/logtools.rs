use crate::{
    logstore::{Snapshot, bounded_plain_tail, visible},
    store::{Project, Run},
};
use anyhow::{Context, Result, ensure};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

const CHUNK: u64 = 64 * 1024;
const SCAN_BYTES: u64 = 1024 * 1024;
const MAX_LINE: u64 = 16 * 1024;
const DISPLAY_LINE: usize = 1024;
const DEFAULT_TIMEOUT: u64 = 15;
pub const MAX_TIMEOUT: u64 = 120;
const POLL: Duration = Duration::from_millis(120);
const PORT_POLL: Duration = Duration::from_millis(300);

static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?ix)^(?:[ \t]*(?:error|fatal|critical|panic|traceback)\b|[ \t]*[\w.]+(?-i:Error|Exception)\b|thread\ .+\ panicked\ at)"#,
        r#"|\[(?:error|fatal|critical|panic)\]"#,
        r#"|\blevel[=:]\s*(?:error|fatal|critical|panic)\b"#,
        r#"|(?:^|\s)(?-i:ERROR|FATAL|CRITICAL|PANIC)(?:$|[\s:])"#,
    ))
    .expect("valid error-level regex")
});

fn structured_error(line: &str) -> Option<bool> {
    if !line.trim_start().starts_with('{') {
        return None;
    }
    let object = serde_json::from_str::<Value>(line).ok()?;
    ["level", "levelname", "severity"]
        .into_iter()
        .find_map(|key| {
            match object
                .get(key)?
                .as_str()?
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "err" | "error" | "severe" | "critical" | "panic" | "fatal" | "alert" | "emerg"
                | "emergency" => Some(true),
                "trace" | "debug" | "verbose" | "info" | "information" | "notice" | "warn"
                | "warning" | "success" => Some(false),
                _ => None,
            }
        })
}

enum Filter<'a> {
    Grep(&'a Regex),
    Error,
}

impl Filter<'_> {
    fn find(&self, line: &str) -> Option<usize> {
        let regex: &Regex = match self {
            Self::Grep(regex) => regex,
            Self::Error => {
                if let Some(error) = structured_error(line) {
                    return error.then_some(0);
                }
                &ERROR_LINE
            }
        };
        regex.find(line).map(|matched| matched.start())
    }
}

fn compile(pattern: &str, param: &str) -> Result<Regex> {
    ensure!(
        (1..=1024).contains(&pattern.chars().count()),
        "{param} must contain 1–1024 characters"
    );
    RegexBuilder::new(pattern)
        .size_limit(256 * 1024)
        .dfa_size_limit(256 * 1024)
        .build()
        .with_context(|| format!("invalid {param} regex"))
}

struct Line {
    start: u64,
    text: String,
}

struct Scanner {
    cursor: u64,
    start: u64,
    state: u8,
    skip_first: bool,
    long_lines: u64,
    visible: Vec<u8>,
}

impl Scanner {
    fn new(snapshot: &Snapshot<'_>, cursor: u64) -> Result<Self> {
        ensure!(cursor <= snapshot.size, "cursor exceeds log size");
        let cursor = cursor.max(snapshot.oldest);
        Ok(Self {
            cursor,
            start: cursor,
            state: snapshot.ansi_state(cursor, false)?,
            skip_first: !snapshot.starts_line(cursor)?,
            long_lines: 0,
            visible: Vec::new(),
        })
    }

    fn read(
        &mut self,
        snapshot: &Snapshot<'_>,
        end: u64,
        tail_lines: Option<usize>,
        mut line: impl FnMut(Line) -> Result<bool>,
    ) -> Result<bool> {
        let raw = snapshot.raw(self.cursor, end)?;
        // For an unfiltered tail, don't allocate strings that cannot survive
        // this chunk. Keep a spare line for every possible oversized record
        // and a preceding newline so all retained lines start in the chunk.
        // Still advance ANSI state, cursor and long-line counts for the prefix.
        let skip = tail_lines
            .and_then(|limit| {
                raw.iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, b)| **b == b'\n')
                    .nth(limit + raw.len() / MAX_LINE as usize)
                    .map(|(i, _)| i + 1)
            })
            .unwrap_or(0);
        for (i, byte) in raw.into_iter().enumerate() {
            let shown = visible(&mut self.state, byte);
            let len = self.cursor - self.start;
            self.cursor += 1;
            if byte == b'\n' {
                if let Some(record) = self.finish_line(len > MAX_LINE, i < skip)
                    && !line(record)?
                {
                    return Ok(false);
                }
            } else if i >= skip && shown && len < MAX_LINE && !self.skip_first {
                self.visible.push(byte);
            }
        }
        Ok(true)
    }

    fn finish_line(&mut self, too_long: bool, discard: bool) -> Option<Line> {
        let start = self.start;
        self.start = self.cursor;
        let record = if self.skip_first {
            self.skip_first = false;
            None
        } else if too_long {
            self.long_lines += 1;
            None
        } else if discard {
            None
        } else {
            let bytes = self.visible.strip_suffix(b"\r").unwrap_or(&self.visible);
            Some(Line {
                start,
                text: String::from_utf8_lossy(bytes).into_owned(),
            })
        };
        self.visible.clear();
        record
    }

    fn finish_terminal_fragment(&mut self) -> Option<Line> {
        if self.cursor > self.start {
            self.finish_line(self.cursor - self.start > MAX_LINE, false)
        } else {
            None
        }
    }

    fn next_cursor(&self) -> u64 {
        if !self.skip_first && self.cursor - self.start <= MAX_LINE {
            self.start
        } else {
            self.cursor
        }
    }
}

fn excerpt(text: &str, focus: usize) -> String {
    if text.len() <= DISPLAY_LINE {
        return text.to_owned();
    }
    let start = text.floor_char_boundary(focus.saturating_sub(DISPLAY_LINE / 4));
    let end = text.floor_char_boundary((start + DISPLAY_LINE).min(text.len()));
    let leading = if start > 0 { "…" } else { "" };
    let trailing = if end < text.len() { "…" } else { "" };
    format!("{leading}{}{trailing}", &text[start..end])
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Error,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogArgs {
    target: String,
    cursor: Option<u64>,
    max_bytes: Option<u64>,
    grep: Option<String>,
    level: Option<Level>,
    since: Option<u64>,
    lines: Option<usize>,
    context: Option<usize>,
}

impl LogArgs {
    pub fn read(self, project: &Project) -> Result<serde_json::Value> {
        let Self {
            target,
            cursor,
            max_bytes,
            grep,
            level,
            since,
            lines,
            context,
        } = self;
        if grep.is_none()
            && level.is_none()
            && since.is_none()
            && lines.is_none()
            && context.is_none()
        {
            return Ok(serde_json::to_value(project.plain_logs(
                &target,
                cursor,
                max_bytes.unwrap_or(2048),
            )?)?);
        }
        ensure!(
            max_bytes.is_none(),
            "max_bytes is only available in byte mode"
        );
        ensure!(
            grep.is_none() || level.is_none(),
            "choose either grep or level"
        );
        let pattern = grep.as_deref().map(|p| compile(p, "grep")).transpose()?;
        let filter = pattern
            .as_ref()
            .map(Filter::Grep)
            .or_else(|| level.as_ref().map(|_| Filter::Error));
        let limit = lines.unwrap_or(30);
        let context = context.unwrap_or(if level.is_some() { 6 } else { 0 });
        ensure!(
            (1..=100).contains(&limit),
            "lines must be between 1 and 100"
        );
        ensure!(context <= 20, "context must be between 0 and 20");
        ensure!(
            context == 0 || filter.is_some(),
            "context requires grep or level"
        );
        let mut page = serde_json::to_value(query(
            &project.resolve(&target)?,
            cursor,
            limit,
            filter,
            since,
            context,
            false,
        )?)?;
        if let Some(fields) = page.as_object_mut() {
            fields.retain(|key, value| match key.as_str() {
                "scan_limited" | "more" => value != false,
                "timestamps_missing" => since.is_some(),
                "omitted_long_lines" => value != 0,
                _ => true,
            });
        }
        Ok(page)
    }
}

#[derive(Serialize)]
struct LinePage {
    id: String,
    cursor: u64,
    next_cursor: u64,
    more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated_before: Option<u64>,
    // Without a cursor we scan a bounded tail instead of the full history.
    scan_limited: bool,
    timestamps_missing: bool,
    omitted_long_lines: u64,
    text: String,
}

// A one-shot check needs a useful failure even when many passing tests follow it.
// Prefer recognized diagnostics, then fall back to the last output of the process.
pub(crate) fn failure_excerpt(run: &Run) -> Option<String> {
    let error = query(run, None, 3, Some(Filter::Error), None, 0, true)
        .ok()
        .map(|p| p.text)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| run.error.clone())
        .or_else(|| bounded_plain_tail(run, 2048).ok())?;
    let text = error.trim();
    let start = text.rmatch_indices('\n').nth(2).map_or(0, |(i, _)| i + 1);
    let text = &text[start..];
    if text.is_empty() {
        return None;
    }
    let end = text.floor_char_boundary(512);
    Some(if end < text.len() {
        format!("{}…", &text[..end])
    } else {
        text.to_owned()
    })
}

struct Selection {
    lines: VecDeque<String>,
    before: VecDeque<String>,
    after: usize,
    limit: usize,
    context: usize,
    tail: bool,
}

impl Selection {
    fn add(&mut self, line: String, matched: Option<usize>) -> bool {
        if let Some(focus) = matched {
            let room = if self.tail {
                self.limit
            } else {
                self.limit - self.lines.len()
            };
            // Reserve one slot for the hit when there is a lot of context.
            while self.before.len() >= room {
                self.before.pop_front();
            }
            self.lines.append(&mut self.before);
            self.after = self.context;
            self.lines.push_back(excerpt(&line, focus));
        } else if self.after > 0 {
            self.after -= 1;
            self.lines.push_back(excerpt(&line, 0));
        } else if self.context > 0 {
            if self.before.len() == self.context {
                self.before.pop_front();
            }
            self.before.push_back(excerpt(&line, 0));
        }
        if self.tail {
            while self.lines.len() > self.limit {
                self.lines.pop_front();
            }
            true
        } else {
            self.lines.len() < self.limit
        }
    }
}

fn query(
    run: &Run,
    cursor: Option<u64>,
    lines: usize,
    filter: Option<Filter<'_>>,
    since: Option<u64>,
    context: usize,
    include_active_fragment: bool,
) -> Result<LinePage> {
    let snapshot = Snapshot::open(run)?;
    let wanted = cursor.unwrap_or(snapshot.size.saturating_sub(SCAN_BYTES));
    let mut scan = Scanner::new(&snapshot, wanted)?;
    let start = scan.cursor;
    let end = snapshot.size.min(start.saturating_add(SCAN_BYTES));
    let mut clock = since.map(|_| snapshot.clock(start)).transpose()?;
    let mut timestamps_missing = false;
    // Keep the match and both context sides within the requested line limit.
    let context = context.min((lines - 1) / 2);
    let mut selection = Selection {
        lines: VecDeque::new(),
        before: VecDeque::new(),
        after: 0,
        limit: lines,
        context,
        tail: cursor.is_none(),
    };
    let mut add = |line: Line| -> Result<bool> {
        if let (Some(clock), Some(since)) = (&mut clock, since) {
            let time = clock.time_at(line.start)?;
            timestamps_missing |= time.is_none();
            if time.is_none_or(|time| time < since) {
                selection.before.clear();
                selection.after = 0;
                return Ok(true);
            }
        }
        let hit = match &filter {
            Some(filter) => filter.find(&line.text),
            None => Some(0),
        };
        Ok(selection.add(line.text, hit))
    };
    let mut has_room = true;
    let tail_lines = (cursor.is_none() && filter.is_none() && since.is_none()).then_some(lines);
    while scan.cursor < end {
        let to = end.min(scan.cursor.saturating_add(CHUNK));
        has_room = scan.read(&snapshot, to, tail_lines, &mut add)?;
        if !has_room {
            break;
        }
    }
    if has_room
        && scan.cursor == snapshot.size
        && (!run.active() || include_active_fragment)
        && let Some(line) = scan.finish_terminal_fragment()
    {
        add(line)?;
    }
    // Preserve short unfinished lines for the next line query.
    let next_cursor = scan.next_cursor();
    let text = selection.lines.into_iter().map(|s| s + "\n").collect();
    Ok(LinePage {
        id: run.id.clone(),
        cursor: start,
        next_cursor,
        more: scan.cursor < snapshot.size && next_cursor > start,
        truncated_before: (wanted < snapshot.oldest).then_some(snapshot.oldest),
        scan_limited: (cursor.is_none() && start > snapshot.oldest)
            || (end < snapshot.size && scan.cursor == end),
        timestamps_missing,
        omitted_long_lines: scan.long_lines,
        text,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitArgs {
    target: String,
    pattern: Option<String>,
    port: Option<u16>,
    exit: Option<bool>,
    cursor: Option<u64>,
    timeout: Option<u64>,
    tail_lines: Option<usize>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Matched,
    Timeout,
    Exited,
}

#[derive(Serialize)]
pub struct WaitResult {
    id: String,
    status: String,
    condition: &'static str,
    outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated_before: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    omitted_long_lines: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl WaitArgs {
    pub fn wait(self, project: &Project) -> Result<WaitResult> {
        let Self {
            target,
            pattern,
            port,
            exit,
            cursor,
            timeout,
            tail_lines,
        } = self;
        ensure!(
            usize::from(pattern.is_some())
                + usize::from(port.is_some())
                + usize::from(exit.is_some())
                == 1
                && exit != Some(false),
            "choose exactly one of pattern, port or exit:true"
        );
        ensure!(port != Some(0), "port must be between 1 and 65535");
        ensure!(
            cursor.is_none() || pattern.is_some(),
            "cursor requires pattern"
        );
        let timeout = timeout.unwrap_or(DEFAULT_TIMEOUT);
        let tail_lines = tail_lines.unwrap_or(8);
        ensure!(
            timeout <= MAX_TIMEOUT,
            "timeout must be at most {MAX_TIMEOUT} seconds"
        );
        ensure!(
            (1..=20).contains(&tail_lines),
            "tail_lines must be between 1 and 20"
        );
        let pattern = pattern
            .as_deref()
            .map(|p| compile(p, "pattern"))
            .transpose()?;
        let condition = if pattern.is_some() {
            "pattern"
        } else if port.is_some() {
            "port"
        } else {
            "exit"
        };
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut run = project.resolve(&target)?;
        let dir = project.dir(&run.id)?;
        let mut scan: Option<Scanner> = None;
        let mut truncated_before = None;
        let mut omitted_long_lines = 0;
        let mut matched_line = None;
        let outcome = loop {
            if let Some(pattern) = &pattern {
                let snapshot = Snapshot::open(&run)?;
                let wanted = scan
                    .as_ref()
                    .map(|s| s.cursor)
                    .or(cursor)
                    .unwrap_or(snapshot.size);
                if wanted < snapshot.oldest {
                    truncated_before = Some(snapshot.oldest);
                    omitted_long_lines += scan.take().map_or(0, |s| s.long_lines);
                }
                let scanner = match &mut scan {
                    Some(scanner) => scanner,
                    None => scan.insert(Scanner::new(&snapshot, wanted)?),
                };
                let to = snapshot.size.min(scanner.cursor.saturating_add(SCAN_BYTES));
                let mut check = |line: Line| {
                    matched_line = pattern
                        .find(&line.text)
                        .map(|m| excerpt(&line.text, m.start()));
                    Ok(matched_line.is_none())
                };
                while scanner.cursor < to {
                    let end = to.min(scanner.cursor.saturating_add(CHUNK));
                    if !scanner.read(&snapshot, end, None, &mut check)?
                        || (timeout > 0 && Instant::now() >= deadline)
                    {
                        break;
                    }
                }
                if scanner.cursor == snapshot.size
                    && !run.active()
                    && run.status != "lost"
                    && let Some(line) = scanner.finish_terminal_fragment()
                {
                    check(line)?;
                }
                if matched_line.is_some() {
                    break Outcome::Matched;
                }
                if scanner.cursor < snapshot.size {
                    if Instant::now() >= deadline {
                        break Outcome::Timeout;
                    }
                    continue;
                }
            } else if port.is_some_and(|port| {
                run.active() && crate::endpoints::listening(project, &run, port)
            }) {
                break Outcome::Matched;
            }
            if !run.active() {
                break if exit == Some(true) && run.status != "lost" {
                    Outcome::Matched
                } else {
                    Outcome::Exited
                };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Outcome::Timeout;
            }
            thread::sleep(remaining.min(if port.is_some() { PORT_POLL } else { POLL }));
            run = project.read_run(&dir)?;
        };
        omitted_long_lines += scan.as_ref().map_or(0, |s| s.long_lines);
        let tail = if matches!(outcome, Outcome::Matched) && run.status != "failed" {
            None
        } else {
            let page = query(&run, None, tail_lines, None, None, 0, true)?;
            omitted_long_lines = omitted_long_lines.max(page.omitted_long_lines);
            Some(if page.text.is_empty() && page.omitted_long_lines > 0 {
                bounded_plain_tail(&run, DISPLAY_LINE as u64)?
            } else {
                page.text
            })
        };
        Ok(WaitResult {
            id: run.id,
            status: run.status,
            condition,
            outcome,
            exit_code: run.exit_code,
            port,
            line: matched_line,
            next_cursor: scan.map(|s| s.next_cursor()),
            truncated_before,
            omitted_long_lines: (omitted_long_lines > 0).then_some(omitted_long_lines),
            tail,
            error: run.error.map(|error| excerpt(&error, 0)),
        })
    }
}
