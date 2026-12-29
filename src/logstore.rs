use crate::store::{LogPage, Run, lock_file, now};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const DEFAULT_SEGMENT: u64 = 4 * 1024 * 1024;
const STRIDE: u64 = 16384;
const NORMAL: u8 = 0;
const ESC: u8 = 1;
const CSI: u8 = 2;
const STRING: u8 = 3;
const STRING_ESC: u8 = 4;
const ESC_INTERMEDIATE: u8 = 5;

// A suspended viewer must not stall rotation and fill the service pipe.
fn log_lock(dir: &Path, shared: bool) -> Result<File> {
    let file = lock_file(&dir.join("log.lock"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    loop {
        let acquired = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match acquired {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            Err(e) => return Err(e).context("log is busy"),
        }
    }
}

// Consume one raw byte. Carry state across reads, pages and rotated segments.
pub(super) fn visible(state: &mut u8, b: u8) -> bool {
    let next = match (*state, b) {
        (NORMAL, 0x1b) => ESC,
        (NORMAL, _) => return true,
        (STRING, 7) | (STRING_ESC, b'\\') => NORMAL,
        (STRING | STRING_ESC, 0x1b) => STRING_ESC,
        (STRING | STRING_ESC, _) => STRING,
        (_, 0x1b) => ESC,
        (ESC, b'[') => CSI,
        (ESC, b']' | b'P' | b'X' | b'^' | b'_') => STRING,
        (ESC | ESC_INTERMEDIATE, 0x20..=0x2f) => ESC_INTERMEDIATE,
        (CSI, 0x40..=0x7e) => NORMAL,
        (CSI, 0x18 | 0x1a) => NORMAL,
        (CSI, _) => CSI,
        _ => NORMAL,
    };
    *state = next;
    false
}
struct Part {
    path: PathBuf,
    base: u64,
    len: u64,
    initial: u8,
    end: u8,
}

fn ingestion_index(dir: &Path, base: u64) -> PathBuf {
    dir.join(format!("ingest-{base}.idx"))
}
fn archives(dir: &Path) -> Result<Vec<Part>> {
    let mut parts = vec![];
    for e in fs::read_dir(dir)? {
        let e = e?;
        let n = e.file_name();
        let n = n.to_string_lossy();
        // A Windows viewer may deny renaming its open file. During copy and
        // truncate the pending copy is authoritative only after truncation.
        let candidate = if let Some(name) = n.strip_suffix(".pending") {
            if fs::metadata(dir.join("output.log")).is_ok_and(|m| m.len() == 0) {
                name
            } else {
                continue;
            }
        } else {
            &n
        };
        let Some(fields) = candidate
            .strip_prefix("segment-")
            .and_then(|n| n.strip_suffix(".log"))
        else {
            continue;
        };
        let mut p = fields.split('-');
        if let (Some(base), Some(initial), Some(end), None) = (
            p.next().and_then(|v| v.parse().ok()),
            p.next().and_then(|v| v.parse().ok()),
            p.next().and_then(|v| v.parse().ok()),
            p.next(),
        ) {
            parts.push(Part {
                path: e.path(),
                base,
                len: e.metadata()?.len(),
                initial,
                end,
            });
        }
    }
    parts.sort_by_key(|p| p.base);
    // A previous archive may be waiting for a Windows reader to close it.
    // Only the newest sealed segment belongs to the logical log.
    if parts.len() > 1 {
        parts.drain(..parts.len() - 1);
    }
    Ok(parts)
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Warning {
    pub message: String,
    pub dropped_bytes: u64,
}

#[derive(Default)]
struct Health {
    warning: Option<Warning>,
    next_report: Option<std::time::Instant>,
}

impl Health {
    fn warn(&mut self, message: impl std::fmt::Display) {
        if self.warning.is_none() {
            eprintln!("Runfader log: {message}");
            self.warning = Some(Warning {
                message: message.to_string(),
                dropped_bytes: 0,
            });
        }
    }

    fn report(&mut self, dir: &Path, final_update: bool) {
        if let Some(warning) = &self.warning
            && (final_update
                || self
                    .next_report
                    .is_none_or(|t| std::time::Instant::now() >= t))
        {
            let _ = crate::store::publish(&dir.join("log-warning.json"), warning, false);
            self.next_report = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        }
    }
}

pub fn finish(pump: std::thread::JoinHandle<Result<()>>, dir: &Path) {
    let error = match pump.join() {
        Ok(Ok(())) => return,
        Ok(Err(e)) => format!("reading output: {e:#}"),
        Err(_) => "log writer stopped unexpectedly".to_string(),
    };
    let mut health = Health::default();
    health.warn(error);
    health.report(dir, true);
}

struct Writer<'a> {
    dir: &'a Path,
    limit: u64,
    file: Option<File>,
    base: u64,
    len: u64,
    initial: u8,
    state: u8,
    starts_line: bool,
    timing: Option<File>,
    last_time: Option<u64>,
    missing_time: bool,
    missing_ansi: bool,
    // At most one extra archive may be waiting for a viewer to release it.
    archives: std::collections::VecDeque<(PathBuf, u64)>,
    health: Health,
}

impl Writer<'_> {
    fn retire(&mut self) -> Result<()> {
        while self.archives.len() > 1 {
            let (path, base) = self.archives.front().unwrap();
            for file in [
                self.dir.join(format!("ansi-{base}.idx")),
                ingestion_index(self.dir, *base),
                path.clone(),
            ] {
                if file != *path && !file.is_file() {
                    continue;
                }
                if let Err(e) = fs::remove_file(&file)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(e).with_context(|| format!("retiring {}", file.display()));
                }
            }
            self.archives.pop_front();
        }
        Ok(())
    }

    fn rotate(&mut self) -> Result<()> {
        let _lock = log_lock(self.dir, false)?;
        self.retire()?;
        let active = self.dir.join("output.log");
        let dest = self.dir.join(format!(
            "segment-{}-{}-{}.log",
            self.base, self.initial, self.state
        ));
        match fs::rename(&active, &dest) {
            Ok(()) => self.file = None,
            #[cfg(windows)]
            Err(e) if matches!(e.raw_os_error(), Some(32 | 5)) => {
                let pending = dest.with_extension("log.pending");
                fs::copy(&active, &pending)?;
                OpenOptions::new()
                    .write(true)
                    .open(&active)?
                    .set_len(0)
                    .context("truncating current log")?;
                if let Err(e) = fs::rename(&pending, &dest) {
                    // The pending file still holds the full segment.
                    self.file = None;
                    self.archives.push_back((pending, self.base));
                    self.reset_segment();
                    return Err(e.into());
                }
            }
            Err(e) => return Err(e.into()),
        }
        self.archives.push_back((dest, self.base));
        self.reset_segment();
        if let Err(e) = self.retire() {
            self.health.warn(format!("{e:#}"));
        }
        self.open()?;
        Ok(())
    }

    fn reset_segment(&mut self) {
        self.base += self.len;
        self.len = 0;
        self.initial = self.state;
        self.timing = None;
        self.last_time = None;
        self.missing_time = false;
        self.missing_ansi = false;
    }

    fn open(&mut self) -> std::io::Result<()> {
        if let Some((path, _)) = self.archives.back_mut()
            && path.extension().is_some_and(|ext| ext == "pending")
        {
            let dest = path.with_extension("");
            fs::rename(&*path, &dest)?;
            *path = dest;
        }
        if self.file.is_none() {
            self.file = Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.dir.join("output.log"))?,
            );
        }
        Ok(())
    }

    fn timestamp(&mut self, ingested: u64) -> std::io::Result<()> {
        if self.timing.is_none() {
            let mut index = File::create(ingestion_index(self.dir, self.base))?;
            index.write_all(&[u8::from(self.starts_line)])?;
            self.timing = Some(index);
        }
        let mut entry = [0; 12];
        entry[..4].copy_from_slice(&(self.len as u32).to_le_bytes());
        entry[4..].copy_from_slice(&ingested.to_le_bytes());
        self.timing.as_mut().unwrap().write_all(&entry)?;
        self.last_time = Some(ingested);
        Ok(())
    }

    fn append(&mut self, data: &[u8], ingested: u64) -> Result<usize> {
        if self.len == self.limit {
            self.rotate()?;
        }
        self.open()?;
        let count = data
            .len()
            .min((self.limit - self.len).min(STRIDE - self.len % STRIDE) as usize);
        if !self.missing_time
            && self.last_time != Some(ingested)
            && let Err(e) = self.timestamp(ingested)
        {
            self.missing_time = true;
            if self.timing.take().is_some() {
                let _ = fs::remove_file(ingestion_index(self.dir, self.base));
            }
            self.health
                .warn(format!("timestamp index unavailable: {e}"));
        }
        let n = self.file.as_mut().unwrap().write(&data[..count])?;
        ensure!(n > 0, "could not append output");
        for &b in &data[..n] {
            visible(&mut self.state, b);
        }
        self.len += n as u64;
        self.starts_line = data[n - 1] == b'\n';
        if self.len.is_multiple_of(STRIDE)
            && !self.missing_ansi
            && let Err(e) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(format!("ansi-{}.idx", self.base)))
                .and_then(|mut file| file.write_all(&[self.state]))
        {
            self.missing_ansi = true;
            self.health.warn(format!("ANSI index unavailable: {e}"));
        }
        Ok(n)
    }
}

pub fn pump(mut pipe: std::io::PipeReader, dir: &Path) -> Result<()> {
    use std::time::{Duration, Instant};
    let limit = std::env::var("RUNFADER_LOG_SEGMENT_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_SEGMENT)
        .clamp(4096, 64 * 1024 * 1024);
    let mut sink = Writer {
        dir,
        limit,
        file: None,
        base: 0,
        len: 0,
        initial: NORMAL,
        state: NORMAL,
        starts_line: true,
        timing: None,
        last_time: None,
        missing_time: false,
        missing_ansi: false,
        archives: Default::default(),
        health: Default::default(),
    };
    let mut buf = [0; 16384];
    let mut retry = Instant::now();
    let mut skipped = 0u64;
    let mut marker = Vec::new();
    loop {
        let n = match pipe.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            break;
        }
        let mut data = &buf[..n];
        let ingested = now();
        // Never block a child on a failed disk or allocate an unbounded queue.
        while !data.is_empty() && Instant::now() >= retry {
            if skipped > 0 && marker.is_empty() {
                marker = format!("\n[Runfader: skipped {skipped} bytes during log failure]\n")
                    .into_bytes();
                skipped = 0;
            }
            let writing_marker = !marker.is_empty();
            match sink.append(if writing_marker { &marker } else { data }, ingested) {
                Ok(n) if writing_marker => {
                    marker.drain(..n);
                }
                Ok(n) => data = &data[n..],
                Err(e) => {
                    sink.health.warn(format!("unable to store output: {e:#}"));
                    retry = Instant::now() + Duration::from_millis(250);
                }
            }
        }
        if !data.is_empty() {
            skipped += data.len() as u64;
            sink.health.warning.as_mut().unwrap().dropped_bytes += data.len() as u64;
        }
        sink.health.report(dir, false);
    }
    let _ = sink.retire();
    sink.health.report(dir, true);
    Ok(())
}
fn trim_incomplete(bytes: &mut Vec<u8>) {
    for i in (bytes.len().saturating_sub(3)..bytes.len()).rev() {
        let b = bytes[i];
        if b & 0xc0 == 0x80 {
            continue;
        }
        let width = match b {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 1,
        };
        if bytes.len() - i < width {
            bytes.truncate(i);
        }
        break;
    }
}
pub(super) struct Snapshot<'a> {
    dir: &'a Path,
    parts: Vec<Part>,
    pub oldest: u64,
    pub size: u64,
    _lock: File,
}

impl<'a> Snapshot<'a> {
    pub fn open(run: &'a Run) -> Result<Self> {
        let dir = run.log_path.parent().context("missing log directory")?;
        let lock = log_lock(dir, true)?;
        let mut parts = archives(dir)?;
        let (base, initial) = match parts.last() {
            Some(s) => (
                s.base
                    .checked_add(s.len)
                    .context("invalid archived log offset")?,
                s.end,
            ),
            None => (0, NORMAL),
        };
        match fs::metadata(&run.log_path) {
            Ok(meta) => parts.push(Part {
                path: run.log_path.clone(),
                base,
                len: meta.len(),
                initial,
                end: NORMAL,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !parts.is_empty() => {}
            Err(e) => return Err(e.into()),
        }
        let size = parts.last().context("missing log")?;
        let size = size
            .base
            .checked_add(size.len)
            .context("invalid log length")?;
        Ok(Self {
            dir,
            oldest: parts[0].base,
            size,
            parts,
            _lock: lock,
        })
    }

    fn part_at(&self, cursor: u64) -> &Part {
        self.parts
            .iter()
            .rev()
            .find(|part| part.base <= cursor)
            .unwrap()
    }

    pub fn starts_line(&self, cursor: u64) -> Result<bool> {
        if cursor == 0 {
            return Ok(true);
        }
        if cursor > self.oldest {
            return Ok(self.raw(cursor - 1, cursor)? == b"\n");
        }
        let index = File::open(ingestion_index(self.dir, self.oldest));
        Ok(matches!(
            index.and_then(|mut f| {
                let mut marker = [0];
                f.read_exact(&mut marker)?;
                Ok(marker)
            }),
            Ok([1])
        ))
    }

    pub fn raw(&self, start: u64, end: u64) -> Result<Vec<u8>> {
        ensure!(start <= end && end <= self.size, "invalid log range");
        let mut raw = Vec::with_capacity((end - start) as usize);
        for part in &self.parts {
            let from = start.max(part.base);
            let to = end.min(part.base + part.len);
            if from < to {
                let mut f = File::open(&part.path)?;
                f.seek(SeekFrom::Start(from - part.base))?;
                let tail = raw.len();
                raw.resize(tail + (to - from) as usize, 0);
                f.read_exact(&mut raw[tail..])?;
            }
        }
        Ok(raw)
    }

    pub fn ansi_state(&self, cursor: u64, exact_legacy: bool) -> Result<u8> {
        let part = self.part_at(cursor);
        let offset = cursor - part.base;
        let mut state = part.initial;
        let mut from = 0;
        let block = offset / STRIDE;
        if block > 0
            && let Ok(mut index) = File::open(self.dir.join(format!("ansi-{}.idx", part.base)))
        {
            let checkpoint = block.min(index.metadata()?.len());
            if checkpoint > 0 {
                index.seek(SeekFrom::Start(checkpoint - 1))?;
                let mut at = [0];
                index.read_exact(&mut at)?;
                state = at[0];
                from = checkpoint * STRIDE;
            }
        }
        if !exact_legacy && offset - from > STRIDE {
            // Legacy runs can lack a nearby checkpoint. Ordinary ANSI
            // sequences fit in this lookback; byte mode keeps exact replay.
            from = offset - STRIDE;
            state = NORMAL;
        }
        let mut file = File::open(&part.path)?;
        file.seek(SeekFrom::Start(from))?;
        let mut buf = [0; STRIDE as usize];
        while from < offset {
            let n = (offset - from).min(STRIDE) as usize;
            file.read_exact(&mut buf[..n])?;
            for &b in &buf[..n] {
                visible(&mut state, b);
            }
            from += n as u64;
        }
        Ok(state)
    }

    pub fn clock(&self, cursor: u64) -> Result<IngestionClock> {
        let mut clocks = Vec::new();
        for part in &self.parts {
            let offset = cursor.saturating_sub(part.base);
            if offset < part.len
                && let Ok(file) = File::open(ingestion_index(self.dir, part.base))
                && let Ok(clock) = SegmentClock::new(file, part.base, part.len, offset)
            {
                clocks.push(clock);
            }
        }
        Ok(IngestionClock { clocks })
    }
}

struct SegmentClock {
    reader: BufReader<File>,
    base: u64,
    end: u64,
    left: u64,
    current: Option<u64>,
    next: Option<(u64, u64)>,
}

impl SegmentClock {
    const RECORD: u64 = 12;

    fn entry(reader: &mut BufReader<File>) -> Result<(u64, u64)> {
        let mut bytes = [0; Self::RECORD as usize];
        reader.read_exact(&mut bytes)?;
        let offset = u32::from_le_bytes(bytes[..4].try_into()?);
        let time = u64::from_le_bytes(bytes[4..].try_into()?);
        Ok((u64::from(offset), time))
    }

    fn new(file: File, base: u64, len: u64, offset: u64) -> Result<Self> {
        let count = file.metadata()?.len().saturating_sub(1) / Self::RECORD;
        let mut reader = BufReader::new(file);
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = low + (high - low) / 2;
            reader.seek(SeekFrom::Start(1 + mid * Self::RECORD))?;
            if Self::entry(&mut reader)?.0 <= offset {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let first = low.saturating_sub(1);
        reader.seek(SeekFrom::Start(1 + first * Self::RECORD))?;
        let mut clock = Self {
            reader,
            base,
            end: base + len,
            left: count - first,
            current: None,
            next: None,
        };
        clock.advance()?;
        Ok(clock)
    }

    fn advance(&mut self) -> Result<()> {
        self.next = if self.left == 0 {
            None
        } else {
            self.left -= 1;
            Some(Self::entry(&mut self.reader)?)
        };
        Ok(())
    }
}

pub(super) struct IngestionClock {
    clocks: Vec<SegmentClock>,
}

impl IngestionClock {
    pub fn time_at(&mut self, cursor: u64) -> Result<Option<u64>> {
        let Some(clock) = self
            .clocks
            .iter_mut()
            .find(|c| (c.base..c.end).contains(&cursor))
        else {
            return Ok(None);
        };
        while let Some((offset, time)) = clock.next {
            if offset > cursor - clock.base {
                break;
            }
            clock.current = Some(time);
            clock.advance()?;
        }
        Ok(clock.current)
    }
}

pub fn read(run: &Run, requested: Option<u64>, budget: u64, plain: bool) -> Result<LogPage> {
    Snapshot::open(run)?.page(run, requested, budget, plain, true)
}

pub fn bounded_plain_tail(run: &Run, budget: u64) -> Result<String> {
    Ok(Snapshot::open(run)?
        .page(run, None, budget, true, false)?
        .text)
}

// Compare the absolute end across rotated segments, not just output.log's
// length. A cursor before an incomplete UTF-8 suffix will still cause a
// final read on exit.
pub fn changed_tail(run: &Run, budget: u64, previous: Option<u64>) -> Result<Option<LogPage>> {
    let snapshot = Snapshot::open(run)?;
    if Some(snapshot.size) == previous {
        return Ok(None);
    }
    snapshot.page(run, None, budget, true, false).map(Some)
}

impl Snapshot<'_> {
    fn page(
        &self,
        run: &Run,
        requested: Option<u64>,
        budget: u64,
        plain: bool,
        exact_legacy: bool,
    ) -> Result<LogPage> {
        ensure!(
            (4..=65536).contains(&budget),
            "max_bytes must be between 4 and 65536"
        );
        let size = self.size;
        let wanted = requested.unwrap_or(size.saturating_sub(budget));
        ensure!(wanted <= size, "cursor exceeds log size");
        let start = wanted.max(self.oldest);
        let end = size.min(start.saturating_add(budget));
        let mut raw = self.raw(start, end)?;
        if run.active() || end < size {
            trim_incomplete(&mut raw);
        }
        let next = start + raw.len() as u64;
        if plain && !raw.is_empty() {
            let mut state = self.ansi_state(start, exact_legacy)?;
            raw.retain(|&b| visible(&mut state, b));
        }
        Ok(LogPage {
            id: run.id.clone(),
            cursor: start,
            next_cursor: next,
            more: next < size && (next == end || end < size),
            truncated_before: (wanted < self.oldest).then_some(self.oldest),
            text: String::from_utf8_lossy(&raw).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn changed_tail_tracks_rotation_and_a_split_utf8_suffix() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("output.log");
        let mut run: Run = serde_json::from_value(serde_json::json!({
            "id":"r-sample", "argv":["test"], "cwd":dir.path(), "actor":"human",
            "created_ms":1, "log_path":path, "status":"running", "pinned":false
        }))?;
        fs::write(&path, "first")?;
        let first = changed_tail(&run, 5, None)?.unwrap();
        assert_eq!(first.text, "first");
        assert!(changed_tail(&run, 5, Some(first.next_cursor))?.is_none());
        fs::rename(&path, dir.path().join("segment-0-0-0.log"))?;
        fs::write(&path, b"next\xf0")?;
        let next = changed_tail(&run, 5, Some(first.next_cursor))?.unwrap();
        assert_eq!(next.text, "next");
        assert_eq!(next.next_cursor, 9);
        run.status = "exited".into();
        let last = changed_tail(&run, 5, Some(next.next_cursor))?.unwrap();
        assert_eq!(last.text, "next\u{fffd}");
        assert_eq!(last.next_cursor, 10);
        Ok(())
    }

    #[test]
    fn bounds_ansi_replay_with_a_stale_checkpoint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("output.log");
        let offset = STRIDE * 3;
        let mut bytes = vec![b'x'; offset as usize];
        bytes[..4].copy_from_slice(b"\x1b]0;");
        fs::write(&path, bytes)?;
        fs::write(dir.path().join("ansi-0.idx"), [STRING])?;
        let snapshot = Snapshot {
            dir: dir.path(),
            parts: vec![Part {
                path,
                base: 0,
                len: offset,
                initial: NORMAL,
                end: STRING,
            }],
            oldest: 0,
            size: offset,
            _lock: lock_file(&dir.path().join("log.lock"))?,
        };
        assert_eq!(snapshot.ansi_state(offset, true)?, STRING);
        assert_eq!(snapshot.ansi_state(offset, false)?, NORMAL);
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn rotates_while_viewer_denies_delete_sharing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let active = dir.path().join("output.log");
        File::create(&active)?;
        let _viewer = OpenOptions::new().read(true).share_mode(3).open(&active)?;
        let (reader, mut writer) = std::io::pipe()?;
        let payload = vec![b'x'; DEFAULT_SEGMENT as usize + 17];
        std::thread::scope(|scope| -> Result<()> {
            let writer = scope.spawn(move || writer.write_all(&payload));
            pump(reader, dir.path())?;
            writer.join().unwrap()?;
            Ok(())
        })?;
        assert_eq!(fs::metadata(active)?.len(), 17);
        assert_eq!(archives(dir.path())?[0].len, DEFAULT_SEGMENT);
        Ok(())
    }
}
