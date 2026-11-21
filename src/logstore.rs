use crate::store::{LogPage, Run, lock_file};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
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
fn visible(state: &mut u8, b: u8) -> bool {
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
    let lock = lock_file(&dir.join("log.lock"))?;
    let mut buf = [0; 16384];
    loop {
        let n = pipe.read(&mut buf)?;
        if n == 0 {
            break;
        }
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
                    let index = dir.join(format!("ansi-{old_base}.idx"));
                    if index.exists() {
                        fs::remove_file(index)?;
                    }
                }
                lock.unlock()?;
                base += len;
                len = 0;
                initial = state;
            }
            let count = data
                .len()
                .min((limit - len).min(STRIDE - len % STRIDE) as usize);
            let (chunk, rest) = data.split_at(count);
            file.write_all(chunk)?;
            for &b in chunk {
                visible(&mut state, b);
            }
            len += count as u64;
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
pub fn read(run: &Run, requested: Option<u64>, budget: u64, plain: bool) -> Result<LogPage> {
    ensure!(
        (4..=65536).contains(&budget),
        "max_bytes must be between 4 and 65536"
    );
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
            end: 0,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !parts.is_empty() => {}
        Err(e) => return Err(e.into()),
    }
    let oldest = parts[0].base;
    let size = parts.last().map_or(0, |s| s.base + s.len);
    let wanted = requested.unwrap_or(size.saturating_sub(budget));
    ensure!(wanted <= size, "cursor exceeds log size");
    let start = wanted.max(oldest);
    let end = size.min(start.saturating_add(budget));
    let mut raw = Vec::with_capacity((end - start) as usize);
    let mut state = NORMAL;
    for part in parts {
        if part.base >= end || part.base + part.len <= start {
            continue;
        }
        let mut f = File::open(part.path)?;
        let offset = start.saturating_sub(part.base);
        if plain && raw.is_empty() {
            state = part.initial;
            let mut remaining = offset;
            let block = offset / STRIDE;
            if block > 0
                && let Ok(mut index) = File::open(dir.join(format!("ansi-{}.idx", part.base)))
            {
                index.seek(SeekFrom::Start(block - 1))?;
                let mut at = [0];
                if index.read(&mut at)? == 1 {
                    state = at[0];
                    f.seek(SeekFrom::Start(block * STRIDE))?;
                    remaining -= block * STRIDE;
                }
            }
            let mut buf = [0u8; 16384];
            while remaining > 0 {
                let n = remaining.min(buf.len() as u64) as usize;
                f.read_exact(&mut buf[..n])?;
                for &b in &buf[..n] {
                    visible(&mut state, b);
                }
                remaining -= n as u64;
            }
        } else {
            f.seek(SeekFrom::Start(offset))?;
        }
        f.take((end - part.base).min(part.len) - offset)
            .read_to_end(&mut raw)?;
    }
    if run.active() || end < size {
        trim_incomplete(&mut raw);
    }
    let next = start + raw.len() as u64;
    if plain {
        raw.retain(|&b| visible(&mut state, b));
    }
    Ok(LogPage {
        id: run.id.clone(),
        cursor: start,
        next_cursor: next,
        more: next < size && (next == end || end < size),
        truncated_before: (wanted < oldest).then_some(oldest),
        text: String::from_utf8_lossy(&raw).into_owned(),
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    #[test]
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
