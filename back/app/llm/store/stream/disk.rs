//! A data line is durable before its index entry. Each fixed-size entry
//! commits the end offset and a digest bound to this run, attempt and
//! position. A torn index suffix or uncommitted data is never replayed.
use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    time::Instant,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::super::files::RunDir;
use super::{AIMessage, BATCH, FRAMES, Frame, Key, Live, PAGE, StoreError, StreamMode};

const ENTRY: u64 = 8 + 32;
const MAX_LINE: u64 = (6 * BATCH + 256) as u64; // Escaped JSON control bytes.

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    call: Uuid,
    block: Uuid,
    mode: StreamMode,
    complete: bool,
    text: String,
}

fn storage(_: io::Error) -> StoreError {
    StoreError::storage()
}

fn index_entry(key: Key, sequence: u64, end: u64, line: &[u8]) -> [u8; ENTRY as usize] {
    let mut entry = [0; ENTRY as usize];
    entry[..8].copy_from_slice(&end.to_be_bytes());
    let hash = Sha256::new()
        .chain_update(key.run.as_bytes())
        .chain_update(key.attempt.as_bytes())
        .chain_update(sequence.to_be_bytes())
        .chain_update(end.to_be_bytes())
        .chain_update(line)
        .finalize();
    entry[8..].copy_from_slice(&hash);
    entry
}

fn length(file: &File) -> Result<u64, StoreError> {
    Ok(file.metadata().map_err(storage)?.len())
}

fn expired_count(dir: &RunDir, attempt: Uuid) -> Result<Option<u64>, StoreError> {
    dir.open(&format!("{attempt}.expired"), false)?
        .map(|file| length(&file).map(|size| size / ENTRY))
        .transpose()
}

struct Journal {
    index: File,
    data: File,
    count: u64,
}

impl Journal {
    fn open(dir: &RunDir, attempt: Uuid, create: bool) -> Result<Option<Self>, StoreError> {
        let index = dir.open(&format!("{attempt}.idx"), create)?;
        let data = dir.open(&format!("{attempt}.ndjson"), create)?;
        match (index, data) {
            (Some(index), Some(data)) => Ok(Some(Self {
                count: length(&index)? / ENTRY,
                index,
                data,
            })),
            (None, None) => Ok(None),
            // Creation starts with the index. A crash before creating the
            // first data file cannot have committed any frames.
            (Some(index), None) if length(&index)? == 0 => Ok(None),
            // A required companion file went missing.
            _ => Err(StoreError::storage()),
        }
    }

    fn offset(&mut self, sequence: u64) -> Result<u64, StoreError> {
        if sequence == 0 {
            return Ok(0);
        }
        let mut bytes = [0; 8];
        self.index
            .seek(SeekFrom::Start((sequence - 1) * ENTRY))
            .map_err(storage)?;
        self.index.read_exact(&mut bytes).map_err(storage)?;
        Ok(u64::from_be_bytes(bytes))
    }

    fn page(&mut self, key: Key, after: u64) -> Result<Vec<Frame>, StoreError> {
        if after > self.count {
            return Err(StoreError::storage());
        }
        let mut offset = self.offset(after)?;
        self.index
            .seek(SeekFrom::Start(after * ENTRY))
            .map_err(storage)?;
        self.data.seek(SeekFrom::Start(offset)).map_err(storage)?;
        let mut index = BufReader::new(&self.index);
        let mut data = BufReader::new(&self.data);
        let mut frames = Vec::new();
        let mut bytes = 0;
        for sequence in after + 1..=self.count.min(after + FRAMES as u64) {
            let mut entry = [0; ENTRY as usize];
            index.read_exact(&mut entry).map_err(storage)?;
            let end = u64::from_be_bytes(entry[..8].try_into().unwrap());
            if end <= offset || end - offset > MAX_LINE {
                return Err(StoreError::storage());
            }
            let mut line = vec![0; (end - offset) as usize];
            data.read_exact(&mut line).map_err(storage)?;
            if line.last() != Some(&b'\n') || entry != index_entry(key, sequence, end, &line) {
                return Err(StoreError::storage());
            }
            let part: Line = serde_json::from_slice(&line).map_err(|_| StoreError::storage())?;
            if part.text.len() > BATCH {
                return Err(StoreError::storage());
            }
            bytes += part.text.len();
            if bytes > PAGE {
                break;
            }
            let mut message = AIMessage::text(part.text, part.block.to_string());
            message.stream_mode = part.mode;
            message.stream_complete = Some(part.complete);
            frames.push(Frame {
                sequence,
                call: part.call,
                message,
            });
            offset = end;
        }
        Ok(frames)
    }

    fn last(&mut self, key: Key) -> Result<Option<Frame>, StoreError> {
        self.page(key, self.count.saturating_sub(1))
            .map(|mut frames| frames.pop())
    }

    fn truncate(&self, count: u64, end: u64) -> Result<(), StoreError> {
        // Remove the reference before touching the payload.
        if length(&self.index)? != count * ENTRY {
            self.index.set_len(count * ENTRY).map_err(storage)?;
            self.index.sync_data().map_err(storage)?;
        }
        if length(&self.data)? != end {
            self.data.set_len(end).map_err(storage)?;
            self.data.sync_data().map_err(storage)?;
        }
        Ok(())
    }
}

pub(super) fn read(key: Key, after: u64) -> Result<Vec<Frame>, StoreError> {
    let dir = RunDir::existing(key.run)?;
    if let Some(count) = expired_count(&dir, key.attempt)? {
        return if after == count {
            Ok(Vec::new())
        } else {
            Err(StoreError::Conflict("cursor_expired"))
        };
    }
    match Journal::open(&dir, key.attempt, false)? {
        Some(mut journal) => journal.page(key, after),
        None if after == 0 => Ok(Vec::new()),
        None => Err(StoreError::storage()),
    }
}

pub(super) fn highwater(key: Key) -> Result<u64, StoreError> {
    let dir = RunDir::existing(key.run)?;
    if let Some(count) = expired_count(&dir, key.attempt)? {
        return Ok(count);
    }
    let Some(mut journal) = Journal::open(&dir, key.attempt, false)? else {
        return Ok(0);
    };
    journal.last(key)?;
    Ok(journal.count)
}

pub(super) fn resume(key: Key, call: Uuid) -> Result<u64, StoreError> {
    let dir = RunDir::existing(key.run)?;
    if expired_count(&dir, key.attempt)?.is_some() {
        return Err(StoreError::LostLease);
    }
    let Some(mut journal) = Journal::open(&dir, key.attempt, false)? else {
        return Ok(0);
    };
    if journal.last(key)?.is_some_and(|last| last.call == call) {
        // A new physical send must acquire its own call identity.
        return Err(StoreError::LostLease);
    }
    let end = journal.offset(journal.count)?;
    if length(&journal.data)? != end || length(&journal.index)? != journal.count * ENTRY {
        let writable = Journal::open(&dir, key.attempt, true)?.ok_or_else(StoreError::storage)?;
        writable.truncate(journal.count, end)?;
    }
    Ok(journal.count)
}

pub(super) fn append(
    key: Key,
    frames: impl AsRef<[Frame]> + IntoIterator<Item = Frame>,
    live: &Live,
    deadline: Instant,
) -> Result<(), StoreError> {
    let dir = RunDir::existing(key.run)?;
    let check = || {
        if Instant::now() >= deadline || live.window.lock().unwrap().revoked {
            return Err(StoreError::LostLease);
        }
        Ok(())
    };
    check()?;
    if expired_count(&dir, key.attempt)?.is_some() {
        return Err(StoreError::LostLease);
    }
    let mut data = Vec::new();
    let mut ends = [0usize; FRAMES];
    let count = frames.as_ref().len();
    if count == 0 || count > FRAMES {
        return Err(StoreError::storage());
    }
    for (position, frame) in frames.as_ref().iter().enumerate() {
        serde_json::to_writer(
            &mut data,
            &Line {
                call: frame.call,
                block: frame
                    .message
                    .stream_id
                    .as_deref()
                    .and_then(|id| id.parse().ok())
                    .ok_or_else(StoreError::storage)?,
                mode: frame.message.stream_mode,
                complete: frame.message.stream_complete == Some(true),
                text: frame.message.content.clone(),
            },
        )
        .map_err(|_| StoreError::storage())?;
        data.push(b'\n');
        ends[position] = data.len();
    }
    // Reserve the entire batch before creating either companion file.
    dir.reserve(data.len() as u64 + count as u64 * ENTRY)?;
    let mut journal = Journal::open(&dir, key.attempt, true)?.ok_or_else(StoreError::storage)?;
    if journal.count == 0 {
        dir.sync()?;
    }
    let offset = journal.offset(journal.count)?;
    if length(&journal.data)? != offset || length(&journal.index)? != journal.count * ENTRY {
        return Err(StoreError::storage());
    }
    let mut start = 0;
    let mut index = Vec::with_capacity(count * ENTRY as usize);
    for (position, frame) in frames.as_ref().iter().enumerate() {
        if frame.sequence != journal.count + position as u64 + 1 {
            return Err(StoreError::LostLease);
        }
        let end = ends[position];
        index.extend_from_slice(&index_entry(
            key,
            frame.sequence,
            offset + end as u64,
            &data[start..end],
        ));
        start = end;
    }
    let commit = (|| {
        journal.data.write_all(&data).map_err(storage)?;
        journal.data.sync_data().map_err(storage)?;
        check()?;
        journal.index.write_all(&index).map_err(storage)?;
        journal.index.sync_data().map_err(storage)?;
        live.publish(frames, deadline)
    })();
    if commit.is_err() {
        journal.truncate(journal.count, offset)?;
    }
    commit
}

/// Called only after committing stream expiry for an immutable attempt.
/// Keep its indexed cursor so snapshot readers can resume at the same end.
pub(super) fn purge(dir: &RunDir, attempt: Uuid) -> Result<(), StoreError> {
    if expired_count(dir, attempt)?.is_none() {
        if Journal::open(dir, attempt, false)?.is_none() {
            return Ok(());
        }
        fs::rename(
            dir.path().join(format!("{attempt}.idx")),
            dir.path().join(format!("{attempt}.expired")),
        )
        .map_err(storage)?;
        dir.sync()?;
    }
    let name = format!("{attempt}.ndjson");
    if dir.open(&name, false)?.is_some() {
        fs::remove_file(dir.path().join(name)).map_err(storage)?;
        dir.sync()?;
    }
    Ok(())
}
