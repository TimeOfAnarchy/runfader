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
    Ok(parts)
}
pub fn pump(mut pipe: std::io::PipeReader, dir: &Path) -> Result<()> {
    let limit = std::env::var("RUNFADER_LOG_SEGMENT_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_SEGMENT)
        .clamp(4096, 64 * 1024 * 1024);
    let active = dir.join("output.log");
    let mut file = OpenOptions::new().append(true).open(&active)?;
    let (mut base, mut len, mut initial, mut state) = (0, 0, NORMAL, NORMAL);
    let mut previous = None;
    let mut starts_line = true;
    let mut timing = None;
    let mut last_time = None;
    let lock = lock_file(&dir.join("log.lock"))?;
    let mut buf = [0; 16384];
    loop {
        let n = pipe.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let ingested = now();
        let mut data = &buf[..n];
        while !data.is_empty() {
            if len == limit {
                lock.lock()?;
                let dest = dir.join(format!("segment-{base}-{initial}-{state}.log"));
                match fs::rename(&active, &dest) {
                    Ok(()) => {
                        file = OpenOptions::new()
                            .create_new(true)
                            .append(true)
                            .open(&active)?
                    }
                    #[cfg(windows)]
                    Err(e) if matches!(e.raw_os_error(), Some(32 | 5)) => {
                        let pending = dest.with_extension("log.pending");
                        fs::copy(&active, &pending)?;
                        OpenOptions::new()
                            .write(true)
                            .open(&active)?
                            .set_len(0)
                            .context("truncating current log")?;
                        fs::rename(pending, &dest)?;
                    }
                    Err(e) => return Err(e.into()),
                }
                if let Some((old, old_base)) = previous.replace((dest, base)) {
                    fs::remove_file(old)?;
                    for index in [
                        dir.join(format!("ansi-{old_base}.idx")),
                        ingestion_index(dir, old_base),
                    ] {
                        if index.exists() {
                            fs::remove_file(index)?;
                        }
                    }
                }
                lock.unlock()?;
                base += len;
                len = 0;
                initial = state;
                timing = None;
                last_time = None;
            }
            let count = data
                .len()
                .min((limit - len).min(STRIDE - len % STRIDE) as usize);
            let (chunk, rest) = data.split_at(count);
            if last_time != Some(ingested) {
                if timing.is_none() {
                    let mut index = File::create(ingestion_index(dir, base))?;
                    index.write_all(&[u8::from(starts_line)])?;
                    timing = Some(index);
                }
                // Publish time before its bytes. A reader's raw length limits
                // which records it can use, even if a write is in progress.
                let mut entry = [0; 12];
                entry[..4].copy_from_slice(&(len as u32).to_le_bytes());
                entry[4..].copy_from_slice(&ingested.to_le_bytes());
                timing.as_mut().unwrap().write_all(&entry)?;
                last_time = Some(ingested);
            }
            file.write_all(chunk)?;
            for &b in chunk {
                visible(&mut state, b);
            }
            len += count as u64;
            starts_line = chunk.ends_with(b"\n");
            if len.is_multiple_of(STRIDE) {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join(format!("ansi-{base}.idx")))?
                    .write_all(&[state])?;
            }
            data = rest;
        }
    }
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
        let lock = lock_file(&dir.join("log.lock"))?;
        lock.lock_shared()?;
        let mut parts = archives(dir)?;
        let (base, initial) = parts
            .last()
            .map_or((0, NORMAL), |s| (s.base + s.len, s.end));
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
        Ok(Self {
            dir,
            oldest: parts[0].base,
            size: parts.last().map_or(0, |s| s.base + s.len),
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
        if block > 0 {
            if let Ok(mut index) = File::open(self.dir.join(format!("ansi-{}.idx", part.base))) {
                let checkpoint = block.min(index.metadata()?.len());
                if checkpoint > 0 {
                    index.seek(SeekFrom::Start(checkpoint - 1))?;
                    let mut at = [0];
                    index.read_exact(&mut at)?;
                    state = at[0];
                    from = checkpoint * STRIDE;
                }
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
            if offset < part.len {
                match File::open(ingestion_index(self.dir, part.base)) {
                    Ok(file) => clocks.push(SegmentClock::new(file, part.base, part.len, offset)?),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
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
            if clock.base + offset > cursor {
                break;
            }
            clock.current = Some(time);
            clock.advance()?;
        }
        Ok(clock.current)
    }
}

pub fn read(run: &Run, requested: Option<u64>, budget: u64, plain: bool) -> Result<LogPage> {
    read_page(run, requested, budget, plain, true)
}

pub fn bounded_plain_tail(run: &Run, budget: u64) -> Result<String> {
    Ok(read_page(run, None, budget, true, false)?.text)
}

fn read_page(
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
    let snapshot = Snapshot::open(run)?;
    let size = snapshot.size;
    let wanted = requested.unwrap_or(size.saturating_sub(budget));
    ensure!(wanted <= size, "cursor exceeds log size");
    let start = wanted.max(snapshot.oldest);
    let end = size.min(start.saturating_add(budget));
    let mut raw = snapshot.raw(start, end)?;
    if run.active() || end < size {
        trim_incomplete(&mut raw);
    }
    let next = start + raw.len() as u64;
    if plain && !raw.is_empty() {
        let mut state = snapshot.ansi_state(start, exact_legacy)?;
        raw.retain(|&b| visible(&mut state, b));
    }
    Ok(LogPage {
        id: run.id.clone(),
        cursor: start,
        next_cursor: next,
        more: next < size && (next == end || end < size),
        truncated_before: (wanted < snapshot.oldest).then_some(snapshot.oldest),
        text: String::from_utf8_lossy(&raw).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;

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
