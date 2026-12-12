mod crc32;
mod sys;

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crc32::crc32;

const MAGIC: [u8; 8] = *b"PFLXST01";
const FORMAT_VERSION: u32 = 1;
const HEADER_SIZE: usize = 24;
const TAG_PUT: u8 = 1;
const TAG_DELETE: u8 = 2;

const DEFAULT_COMPACT_THRESHOLD: i64 = 1 << 20;
const APPEND_BUF_SIZE: usize = 64 << 10;
const REPLAY_BUF_SIZE: usize = 1 << 20;
const SYNC_EVERY_COMMITS: u32 = 32;

type Records = HashMap<Vec<u8>, Arc<[u8]>>;

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub sync_on_commit: bool,

    pub compact_threshold: i64,

    pub max_value_size: i64,
}

impl Options {
    fn normalized(self) -> Options {
        Options {
            sync_on_commit: self.sync_on_commit,
            compact_threshold: if self.compact_threshold <= 0 {
                DEFAULT_COMPACT_THRESHOLD
            } else {
                self.compact_threshold
            },
            max_value_size: if self.max_value_size < 0 {
                0
            } else {
                self.max_value_size
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub records: i64,
    pub snapshot_bytes: i64,
    pub delta_bytes: i64,
    pub compactions: i64,
}

#[derive(Clone, Debug)]
pub enum Error {
    Closed,
    ValueTooLarge,
    Removed(PathBuf),
    EarlierAppendFailed(Arc<Error>),
    Io {
        op: &'static str,
        path: PathBuf,
        source: Arc<io::Error>,
    },
    BadMagic,
    UnsupportedVersion(u32),
    HeaderCrcMismatch {
        got: u32,
        want: u32,
    },
}

impl Error {
    fn io(op: &'static str, path: &Path, source: io::Error) -> Error {
        Error::Io {
            op,
            path: path.to_path_buf(),
            source: Arc::new(source),
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(self, Error::Closed)
    }

    pub fn is_value_too_large(&self) -> bool {
        matches!(self, Error::ValueTooLarge)
    }

    pub fn is_removed(&self) -> bool {
        match self {
            Error::Removed(_) => true,
            Error::EarlierAppendFailed(inner) => inner.is_removed(),
            _ => false,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Closed => write!(f, "store: database is closed"),
            Error::ValueTooLarge => write!(f, "store: value exceeds MaxValueSize"),
            Error::Removed(path) => {
                write!(f, "{}: store: file was removed while open", path.display())
            }
            Error::EarlierAppendFailed(inner) => {
                write!(
                    f,
                    "store: earlier append failed, Compact to repair: {inner}"
                )
            }
            Error::Io { op, path, source } => write!(f, "store: {op} {}: {source}", path.display()),
            Error::BadMagic => write!(f, "store: bad magic, not a store file"),
            Error::UnsupportedVersion(v) => write!(f, "store: unsupported format version {v}"),
            Error::HeaderCrcMismatch { got, want } => {
                write!(
                    f,
                    "store: header CRC mismatch: got {got:08x} want {want:08x}"
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::EarlierAppendFailed(inner) => Some(&**inner),
            Error::Io { source, .. } => Some(&**source),
            _ => None,
        }
    }
}

pub struct Db {
    opts: Options,
    inner: Mutex<Inner>,
}

struct Inner {
    path: PathBuf,
    f: Option<File>,
    buf: Vec<u8>,
    records: Records,

    snapshot_bytes: i64,
    delta_bytes: i64,
    compactions: i64,
    closed: bool,
    commits_since_sync: u32,
    fail_err: Option<Arc<Error>>,

    payload_buf: Vec<u8>,
    frame_buf: Vec<u8>,
}

pub fn open(path: impl AsRef<Path>, opts: Options) -> Result<Db, Error> {
    let opts = opts.normalized();
    let path = path.as_ref().to_path_buf();
    let file = sys::open_store_file(&path).map_err(|e| Error::io("open", &path, e))?;
    let mut inner = Inner {
        path,
        f: Some(file),
        buf: Vec::with_capacity(APPEND_BUF_SIZE),
        records: Records::new(),
        snapshot_bytes: 0,
        delta_bytes: 0,
        compactions: 0,
        closed: false,
        commits_since_sync: 0,
        fail_err: None,
        payload_buf: Vec::new(),
        frame_buf: Vec::new(),
    };
    let valid = match inner.replay() {
        Ok(valid) => valid,
        Err(e) if is_header_error(&e) => {
            inner.f = None;
            let path = inner.path.clone();
            drop(inner);
            quarantine_corrupt(&path)?;
            return open(&path, opts);
        }
        Err(e) => return Err(e),
    };
    {
        let Inner { path, f, .. } = &mut inner;
        let f = f.as_mut().ok_or(Error::Closed)?;
        f.seek(SeekFrom::Start(valid))
            .map_err(|e| Error::io("seek", path, e))?;
    }
    inner.snapshot_bytes = valid as i64;
    Ok(Db {
        opts,
        inner: Mutex::new(inner),
    })
}

fn is_header_error(err: &Error) -> bool {
    matches!(
        err,
        Error::BadMagic | Error::UnsupportedVersion(_) | Error::HeaderCrcMismatch { .. }
    )
}

fn quarantine_corrupt(path: &Path) -> Result<(), Error> {
    let mut n: u32 = 0;
    loop {
        let mut candidate_os = path.as_os_str().to_os_string();
        if n == 0 {
            candidate_os.push(".corrupt");
        } else {
            candidate_os.push(format!(".corrupt-{n}"));
        }
        let candidate = PathBuf::from(candidate_os);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                n += 1;
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io("quarantine corrupt store", path, e)),
        }
        match std::fs::rename(path, &candidate) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => {
                if candidate.symlink_metadata().is_ok() {
                    n += 1;
                    continue;
                }
                return Err(Error::io("quarantine corrupt store", path, e));
            }
        }
    }
}

pub struct Inspection {
    pub size: u64,
    pub valid: u64,
    pub records: Vec<(Vec<u8>, Vec<u8>)>,
}

pub fn inspect(path: impl AsRef<Path>) -> Result<Inspection, Error> {
    let path = path.as_ref();
    let mut f = File::open(path).map_err(|e| Error::io("open", path, e))?;
    let size = f.metadata().map_err(|e| Error::io("stat", path, e))?.len();
    let mut hdr = [0u8; HEADER_SIZE];
    read_header(path, &mut f, &mut hdr)?;
    f.seek(SeekFrom::Start(HEADER_SIZE as u64))
        .map_err(|e| Error::io("seek", path, e))?;
    let mut records = Records::new();
    let mut payload_buf = Vec::new();
    let valid = {
        let mut r = BufReader::with_capacity(REPLAY_BUF_SIZE, &mut f);
        replay_frames(&mut r, size, &mut records, &mut payload_buf)
    };
    let mut out: Vec<(Vec<u8>, Vec<u8>)> =
        records.into_iter().map(|(k, v)| (k, v.to_vec())).collect();
    out.sort();
    Ok(Inspection {
        size,
        valid,
        records: out,
    })
}

impl Db {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn get(&self, key: impl AsRef<[u8]>) -> Option<Arc<[u8]>> {
        self.lock().records.get(key.as_ref()).cloned()
    }

    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn put(&self, key: impl AsRef<[u8]>, value: &[u8]) -> Result<(), Error> {
        if self.opts.max_value_size > 0 && value.len() as i64 > self.opts.max_value_size {
            return Err(Error::ValueTooLarge);
        }
        let mut inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if inner.fail_err.is_some() {
            return Err(inner.failed());
        }
        inner
            .records
            .insert(key.as_ref().to_vec(), Arc::from(value));
        if let Err(e) = inner.append_put(key.as_ref(), value, self.opts.compact_threshold) {
            return Err(inner.fail(e));
        }
        inner.after_append(self.opts.sync_on_commit)
    }

    pub fn delete(&self, key: impl AsRef<[u8]>) -> Result<(), Error> {
        let key = key.as_ref();
        let mut inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if !inner.records.contains_key(key) {
            return Ok(());
        }
        if inner.fail_err.is_some() {
            return Err(inner.failed());
        }
        inner.records.remove(key);
        if let Err(e) = inner.append_delete(key, self.opts.compact_threshold) {
            return Err(inner.fail(e));
        }
        inner.after_append(self.opts.sync_on_commit)
    }

    pub fn for_each<F>(&self, mut f: F) -> Result<(), Error>
    where
        F: FnMut(&[u8], &[u8]) -> bool,
    {
        let inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        for (key, value) in &inner.records {
            if !f(key, value) {
                break;
            }
        }
        Ok(())
    }

    pub fn commit(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if inner.fail_err.is_some() {
            return Err(inner.failed());
        }
        inner.commits_since_sync = inner.commits_since_sync.saturating_add(1);
        let sync = inner.commits_since_sync >= SYNC_EVERY_COMMITS;
        if let Err(e) = inner.flush_locked(sync) {
            return Err(inner.fail(e));
        }
        if sync {
            inner.commits_since_sync = 0;
        }
        Ok(())
    }

    pub fn sync(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if inner.fail_err.is_some() {
            return Err(inner.failed());
        }
        if let Err(e) = inner.flush_locked(true) {
            return Err(inner.fail(e));
        }
        inner.commits_since_sync = 0;
        Ok(())
    }

    pub fn compact(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        inner.compact()
    }

    pub fn stats(&self) -> Stats {
        let inner = self.lock();
        Stats {
            records: inner.records.len() as i64,
            snapshot_bytes: inner.snapshot_bytes,
            delta_bytes: inner.delta_bytes,
            compactions: inner.compactions,
        }
    }

    pub fn close(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.closed {
            return Ok(());
        }
        inner.closed = true;
        let err = inner.flush_locked(true);
        inner.f = None;
        err
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        inner.closed = true;
        let _ = inner.flush_locked(true);
        inner.f = None;
    }
}

impl Inner {
    fn replay(&mut self) -> Result<u64, Error> {
        let Inner {
            path,
            f,
            records,
            payload_buf,
            ..
        } = self;
        let path: &Path = path;
        let f = f.as_mut().ok_or(Error::Closed)?;
        let size = f.metadata().map_err(|e| Error::io("stat", path, e))?.len();

        if size == 0 {
            write_header(path, f)?;
            return Ok(HEADER_SIZE as u64);
        }
        if size < HEADER_SIZE as u64 {
            f.set_len(0).map_err(|e| Error::io("truncate", path, e))?;
            write_header(path, f)?;
            return Ok(HEADER_SIZE as u64);
        }

        let mut hdr = [0u8; HEADER_SIZE];
        read_header(path, f, &mut hdr)?;
        f.seek(SeekFrom::Start(HEADER_SIZE as u64))
            .map_err(|e| Error::io("seek", path, e))?;
        let valid = {
            let mut r = BufReader::with_capacity(REPLAY_BUF_SIZE, &mut *f);
            replay_frames(&mut r, size, records, payload_buf)
        };

        if valid != size {
            f.set_len(valid)
                .map_err(|e| Error::io("truncate torn tail", path, e))?;
        }
        Ok(valid)
    }

    fn append_put(&mut self, key: &[u8], value: &[u8], threshold: i64) -> Result<(), Error> {
        {
            let Inner { payload_buf, .. } = &mut *self;
            payload_buf.clear();
            append_uvarint(payload_buf, key.len() as u64);
            payload_buf.extend_from_slice(key);
            append_uvarint(payload_buf, value.len() as u64);
            payload_buf.extend_from_slice(value);
        }
        self.append_frame(TAG_PUT, threshold)
    }

    fn after_append(&mut self, sync: bool) -> Result<(), Error> {
        if !sync {
            return Ok(());
        }
        if let Err(e) = self.flush_locked(true) {
            return Err(self.fail(e));
        }
        Ok(())
    }

    fn flush_locked(&mut self, sync: bool) -> Result<(), Error> {
        self.flush_buffer()?;
        if sync {
            let Inner { path, f, .. } = self;
            let f = f.as_mut().ok_or(Error::Closed)?;
            f.sync_all().map_err(|e| Error::io("fsync", path, e))?;
        }
        self.removed()
    }

    fn flush_buffer(&mut self) -> Result<(), Error> {
        let Inner { path, f, buf, .. } = self;
        if buf.is_empty() {
            return Ok(());
        }
        let f = f.as_mut().ok_or(Error::Closed)?;
        if let Err(e) = f.write_all(buf) {
            return Err(Error::io("flush", path, e));
        }
        buf.clear();
        Ok(())
    }

    fn removed(&self) -> Result<(), Error> {
        match std::fs::metadata(&self.path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::Removed(self.path.clone())),
            Err(e) => Err(Error::io("stat", &self.path, e)),
        }
    }

    fn fail(&mut self, err: Error) -> Error {
        match &self.fail_err {
            Some(sticky) => Error::EarlierAppendFailed(Arc::clone(sticky)),
            None => {
                self.fail_err = Some(Arc::new(err.clone()));
                err
            }
        }
    }

    fn failed(&self) -> Error {
        match &self.fail_err {
            Some(sticky) => Error::EarlierAppendFailed(Arc::clone(sticky)),
            None => Error::Closed,
        }
    }

    fn append_delete(&mut self, key: &[u8], threshold: i64) -> Result<(), Error> {
        {
            let Inner { payload_buf, .. } = &mut *self;
            payload_buf.clear();
            append_uvarint(payload_buf, key.len() as u64);
            payload_buf.extend_from_slice(key);
        }
        self.append_frame(TAG_DELETE, threshold)
    }

    fn append_frame(&mut self, tag: u8, threshold: i64) -> Result<(), Error> {
        let frame_len = {
            let Inner {
                frame_buf,
                payload_buf,
                ..
            } = &mut *self;
            frame_buf.clear();
            frame_buf.push(tag);
            frame_buf.extend_from_slice(&(payload_buf.len() as u32).to_le_bytes());
            frame_buf.extend_from_slice(&crc32(payload_buf).to_le_bytes());
            frame_buf.extend_from_slice(payload_buf);
            frame_buf.len()
        };
        let full = {
            let Inner { buf, frame_buf, .. } = &mut *self;
            buf.extend_from_slice(frame_buf);
            buf.len() >= APPEND_BUF_SIZE
        };
        if full {
            self.flush_buffer()?;
        }
        self.delta_bytes += frame_len as i64;
        if self.delta_bytes >= threshold {
            return self.compact();
        }
        Ok(())
    }

    fn compact(&mut self) -> Result<(), Error> {
        let path = self.path.clone();
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (mut tmp, tmp_path) = match create_temp(&dir, &base) {
            Ok(pair) => pair,
            Err(e) => return Err(Error::io("compact temp", &path, e)),
        };

        let written = {
            let mut out = io::BufWriter::with_capacity(APPEND_BUF_SIZE, &mut tmp);
            let result = (|| -> io::Result<i64> {
                let n = write_snapshot(&mut out, &self.records)?;
                out.flush()?;
                Ok(n)
            })();
            drop(out);
            match result {
                Ok(n) => n,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(Error::io("compact frame", &path, e));
                }
            }
        };
        if let Err(e) = tmp.sync_all() {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(Error::io("compact sync", &path, e));
        }
        drop(tmp);

        if let Err(e) = self.flush_buffer() {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(self.fail(e));
        }
        self.f = None;
        if let Err(e) = std::fs::rename(&tmp_path, &path) {
            let _ = std::fs::remove_file(&tmp_path);
            self.reopen()?;
            return Err(Error::io("compact rename", &path, e));
        }
        self.reopen()?;

        self.snapshot_bytes = written;
        self.delta_bytes = 0;
        self.compactions += 1;
        self.fail_err = None;
        Ok(())
    }

    fn reopen(&mut self) -> Result<(), Error> {
        let file = match sys::open_store_file(&self.path) {
            Ok(f) => f,
            Err(e) => {
                self.f = None;
                return Err(Error::io("reopen", &self.path, e));
            }
        };
        let mut file = file;
        if let Err(e) = file.seek(SeekFrom::End(0)) {
            self.f = None;
            return Err(Error::io("seek", &self.path, e));
        }
        self.f = Some(file);
        Ok(())
    }
}

fn encode_header(dst: &mut [u8; HEADER_SIZE]) {
    dst[0..8].copy_from_slice(&MAGIC);
    dst[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    dst[12..16].copy_from_slice(&0u32.to_le_bytes());
    let crc = crc32(&dst[0..16]);
    dst[16..20].copy_from_slice(&crc.to_le_bytes());
    dst[20..24].copy_from_slice(&0u32.to_le_bytes());
}

fn validate_header(hdr: &[u8]) -> Result<(), Error> {
    if hdr[0..8] != MAGIC {
        return Err(Error::BadMagic);
    }
    let version = u32::from_le_bytes(hdr[8..12].try_into().expect("4 bytes"));
    if version != FORMAT_VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    let got = u32::from_le_bytes(hdr[16..20].try_into().expect("4 bytes"));
    let want = crc32(&hdr[0..16]);
    if got != want {
        return Err(Error::HeaderCrcMismatch { got, want });
    }
    Ok(())
}

fn append_uvarint(dst: &mut Vec<u8>, mut x: u64) {
    while x >= 0x80 {
        dst.push((x as u8) | 0x80);
        x >>= 7;
    }
    dst.push(x as u8);
}

fn uvarint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut x: u64 = 0;
    let mut shift: u32 = 0;
    for (i, &b) in buf.iter().enumerate() {
        if i == 10 {
            return None;
        }
        if b < 0x80 {
            if i == 9 && b > 1 {
                return None;
            }
            return Some((x | ((b as u64) << shift), i + 1));
        }
        x |= ((b & 0x7f) as u64) << shift;
        shift += 7;
    }
    None
}

fn append_put_frame(dst: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let mut payload = Vec::with_capacity(key.len() + value.len() + 12);
    append_uvarint(&mut payload, key.len() as u64);
    payload.extend_from_slice(key);
    append_uvarint(&mut payload, value.len() as u64);
    payload.extend_from_slice(value);

    dst.push(TAG_PUT);
    dst.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    dst.extend_from_slice(&crc32(&payload).to_le_bytes());
    dst.extend_from_slice(&payload);
}

fn write_snapshot<W: Write>(out: &mut W, records: &Records) -> io::Result<i64> {
    let mut hdr = [0u8; HEADER_SIZE];
    encode_header(&mut hdr);
    out.write_all(&hdr)?;

    let mut keys: Vec<&[u8]> = records.keys().map(Vec::as_slice).collect();
    keys.sort_unstable();
    let mut frame: Vec<u8> = Vec::new();
    let mut written = HEADER_SIZE as i64;
    for key in keys {
        frame.clear();
        append_put_frame(&mut frame, key, &records[key]);
        out.write_all(&frame)?;
        written += frame.len() as i64;
    }
    Ok(written)
}

fn create_temp(dir: &Path, base: &str) -> io::Result<(File, PathBuf)> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let mut last = io::Error::new(io::ErrorKind::AlreadyExists, "no free temp name");
    for _ in 0..64 {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!("{base}.compact-{pid}-{n}"));
        match File::create_new(&candidate) {
            Ok(f) => return Ok((f, candidate)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

fn read_header(path: &Path, f: &mut File, hdr: &mut [u8; HEADER_SIZE]) -> Result<(), Error> {
    f.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io("seek", path, e))?;
    f.read_exact(hdr)
        .map_err(|e| Error::io("read header", path, e))?;
    validate_header(hdr)
}

fn write_header(path: &Path, f: &mut File) -> Result<(), Error> {
    let mut hdr = [0u8; HEADER_SIZE];
    encode_header(&mut hdr);
    f.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io("seek", path, e))?;
    f.write_all(&hdr)
        .map_err(|e| Error::io("write header", path, e))?;
    f.sync_all().map_err(|e| Error::io("sync header", path, e))
}

fn replay_frames<R: Read>(
    r: &mut R,
    size: u64,
    records: &mut Records,
    payload_buf: &mut Vec<u8>,
) -> u64 {
    let mut off = HEADER_SIZE as u64;
    let mut valid = off;
    loop {
        let mut tag = [0u8; 1];
        if r.read_exact(&mut tag).is_err() {
            break;
        }
        off += 1;
        if tag[0] != TAG_PUT && tag[0] != TAG_DELETE {
            break;
        }
        let mut scratch = [0u8; 8];
        if r.read_exact(&mut scratch).is_err() {
            break;
        }
        off += 8;
        let payload_len = u32::from_le_bytes(scratch[0..4].try_into().expect("4 bytes")) as u64;
        let want = u32::from_le_bytes(scratch[4..8].try_into().expect("4 bytes"));
        if payload_len > size - off {
            break;
        }
        payload_buf.clear();
        payload_buf.resize(payload_len as usize, 0);
        if r.read_exact(payload_buf).is_err() {
            break;
        }
        off += payload_len;
        if crc32(payload_buf) != want {
            break;
        }
        if !apply_payload(tag[0], payload_buf, records) {
            break;
        }
        valid = off;
    }
    valid
}

fn apply_payload(tag: u8, payload: &[u8], records: &mut Records) -> bool {
    let Some((klen, n)) = uvarint(payload) else {
        return false;
    };
    if klen > (payload.len() - n) as u64 {
        return false;
    }
    let key = &payload[n..n + klen as usize];
    let mut n = n + klen as usize;

    match tag {
        TAG_DELETE => {
            if n != payload.len() {
                return false;
            }
            records.remove(key);
        }
        TAG_PUT => {
            let Some((vlen, m)) = uvarint(&payload[n..]) else {
                return false;
            };
            if vlen > (payload.len() - (n + m)) as u64 {
                return false;
            }
            n += m;
            let value = &payload[n..n + vlen as usize];
            n += vlen as usize;
            if n != payload.len() {
                return false;
            }
            records.insert(key.to_vec(), Arc::from(value));
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod quarantine_tests {
    use super::{HEADER_SIZE, Options, open};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        dir: PathBuf,
    }

    impl TempDir {
        fn new() -> TempDir {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("pflx-quarantine-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            TempDir { dir }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn suffixed(path: &Path, suffix: &str) -> PathBuf {
        let mut os = path.as_os_str().to_os_string();
        os.push(suffix);
        PathBuf::from(os)
    }

    fn corrupt_header(path: &Path, kind: u8) -> Vec<u8> {
        {
            let db = open(path, Options::default()).expect("create valid store");
            db.put(b"k", b"v").expect("put");
            db.commit().expect("commit");
            db.close().expect("close");
        }
        let mut raw = fs::read(path).expect("read valid store");
        assert!(raw.len() >= HEADER_SIZE, "valid store shorter than header");
        match kind {
            0 => raw[0] = b'X',
            1 => raw[8..12].copy_from_slice(&99u32.to_le_bytes()),
            _ => raw[16] ^= 0xff,
        }
        fs::write(path, &raw).expect("write corrupt header");
        raw
    }

    #[test]
    fn header_corrupt_is_quarantined_and_reopens_empty() {
        for kind in 0u8..3 {
            let dir = TempDir::new();
            let path = dir.join("index.pflx");
            let raw = corrupt_header(&path, kind);
            let db = open(&path, Options::default())
                .unwrap_or_else(|e| panic!("kind {kind}: open header-corrupt store: {e}"));
            assert!(
                db.is_empty(),
                "kind {kind}: quarantined store must be empty"
            );
            assert!(db.get(b"k").is_none(), "kind {kind}: old record must miss");
            let corrupt = suffixed(&path, ".corrupt");
            assert_eq!(
                fs::read(&corrupt).unwrap_or_else(|e| panic!("kind {kind}: read {corrupt:?}: {e}")),
                raw,
                "kind {kind}: corrupt bytes must be preserved verbatim"
            );
            db.put(b"fresh", b"ok").expect("put after quarantine");
            db.commit().expect("commit after quarantine");
            db.close().expect("close after quarantine");
            let reopened = open(&path, Options::default()).expect("reopen fresh store");
            assert_eq!(reopened.get(b"fresh").as_deref(), Some(&b"ok"[..]));
            assert!(
                reopened.get(b"k").is_none(),
                "kind {kind}: old record after reopen"
            );
            reopened.close().expect("close reopened");
            assert_eq!(fs::read(&corrupt).expect("reread corrupt"), raw);
        }
    }

    #[test]
    fn header_corrupt_quarantine_never_overwrites() {
        let dir = TempDir::new();
        let path = dir.join("index.pflx");
        let first = corrupt_header(&path, 0);
        let db = open(&path, Options::default()).expect("first quarantine open");
        db.close().expect("close");

        let mut again = corrupt_header(&path, 0);
        again[1] = b'Z';
        fs::write(&path, &again).expect("write again corrupt");
        let db = open(&path, Options::default()).expect("second quarantine open");
        assert!(db.is_empty());
        db.close().expect("close");
        assert_eq!(
            fs::read(suffixed(&path, ".corrupt")).expect("read .corrupt"),
            first
        );
        assert_eq!(
            fs::read(suffixed(&path, ".corrupt-1")).expect("read .corrupt-1"),
            again
        );
    }
}

#[cfg(test)]
mod batch_sync_tests {
    use super::{Options, open};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        dir: PathBuf,
    }

    impl TempDir {
        fn new() -> TempDir {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("pflx-batchsync-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            TempDir { dir }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn commits_batch_fsync_and_reopen_sees_all_without_explicit_sync() {
        let dir = TempDir::new();
        let path = dir.join("index.pflx");
        let db = open(&path, Options::default()).expect("open");
        for i in 0..40u32 {
            db.put(format!("k{i}").as_bytes(), format!("v{i}").as_bytes())
                .expect("put");
            db.commit().expect("commit");
        }
        assert_eq!(
            db.lock().commits_since_sync,
            8,
            "fsync must have run at commit 32 only"
        );
        drop(db);
        let db = open(&path, Options::default()).expect("reopen");
        for i in 0..40u32 {
            let expected = format!("v{i}");
            assert_eq!(
                db.get(format!("k{i}").as_bytes()).as_deref(),
                Some(expected.as_bytes()),
                "k{i} after reopen"
            );
        }
        db.sync().expect("sync");
        assert_eq!(db.lock().commits_since_sync, 0);
        db.sync().expect("sync again");
        db.close().expect("close");
    }
}
