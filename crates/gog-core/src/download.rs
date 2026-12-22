//! Brings a directory into the state a manifest describes.
//!
//! Every file is assembled as `<name>.gogpart` and renamed once its checksums
//! match. Chunks are taken from the part file, then from the installed file,
//! and only then from the network. Installing, updating, repairing and resuming
//! are therefore the same operation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt, TryStreamExt, stream};
use md5::{Digest, Md5};
use reqwest::StatusCode;
use reqwest::header::RANGE;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::error::{Error, IoContext, Result};
use crate::links::LinkProvider;
use crate::manifest::{Chunk, Entry, Manifest, Source, galaxy_path, linux};
use crate::util::{free_space, hex, human_size, resolve_case};

const ATTEMPTS: usize = 6;
const FILES_AT_ONCE: usize = 4;
const BUF: usize = 1 << 20;

#[derive(Debug, Default)]
pub struct Progress {
    /// Bytes of game data to check or write.
    pub total: AtomicU64,
    pub done: AtomicU64,
    /// Bytes received from the network.
    pub network: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Trust files that are listed as finished or unchanged.
    Sync,
    /// Hash every installed file.
    Verify,
}

pub struct Job<'a> {
    pub http: reqwest::Client,
    pub links: LinkProvider,
    pub target: &'a Manifest,
    /// State the directory is in now, if known.
    pub installed: Option<&'a Manifest>,
    pub root: PathBuf,
    pub support: PathBuf,
    pub mode: Mode,
    pub connections: usize,
    pub progress: Arc<Progress>,
    pub cancel: CancellationToken,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Files that were missing, damaged or changed.
    pub written: usize,
    pub deleted: usize,
}

/// Remembers finished files, so a resumed job does not hash them again.
struct Journal {
    path: PathBuf,
    done: HashSet<PathBuf>,
    file: std::sync::Mutex<File>,
}

pub const JOURNAL: &str = ".gogtty-progress";

impl Journal {
    fn open(root: &Path, manifest: &Manifest) -> Result<Self> {
        use std::io::Write;
        let path = root.join(JOURNAL);
        let tag = format!(
            "{} {} {} {}",
            manifest.game_id,
            manifest.build_id,
            manifest.language,
            manifest.entries.len()
        );
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = old.lines();
        if lines.next() == Some(tag.as_str()) {
            let file = File::options().append(true).open(&path).at(&path)?;
            let done = lines.map(PathBuf::from).collect();
            return Ok(Self { path, done, file: file.into() });
        }
        let mut file = File::create(&path).at(&path)?;
        writeln!(file, "{tag}").at(&path)?;
        Ok(Self { path, done: HashSet::new(), file: file.into() })
    }

    fn add(&self, path: &Path) {
        use std::io::Write;
        // Losing a line only costs time on the next run.
        let line = format!("{}\n", path.display());
        let _ = self.file.lock().unwrap().write_all(line.as_bytes());
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".gogpart");
    dest.with_file_name(name)
}

impl Job<'_> {
    fn dest(&self, entry: &Entry) -> PathBuf {
        resolve_case(if entry.support { &self.support } else { &self.root }, &entry.path)
    }

    pub async fn run(&self) -> Result<Outcome> {
        std::fs::create_dir_all(&self.root).at(&self.root)?;
        if self.target.entries.iter().any(|e| e.support) {
            std::fs::create_dir_all(&self.support).at(&self.support)?;
        }
        let journal = Journal::open(&self.root, self.target)?;
        self.progress.total.store(self.target.total_size(), Relaxed);
        self.progress.done.store(0, Relaxed);

        let key = |e: &Entry| (e.support, e.path.to_string_lossy().to_lowercase());
        let old: HashMap<_, &Entry> = self
            .installed
            .map(|m| m.entries.iter().map(|e| (key(e), e)).collect())
            .unwrap_or_default();

        let mut work = Vec::new();
        for entry in &self.target.entries {
            let dest = self.dest(entry);
            let previous = old.get(&key(entry)).copied();
            let unchanged = previous.is_some_and(|p| p.same_content(entry));
            let trusted = self.mode == Mode::Sync
                && (unchanged || journal.done.contains(&entry.path))
                && matches_on_disk(entry, &dest);
            if trusted {
                self.progress.done.fetch_add(entry.size, Relaxed);
            } else {
                work.push((entry, previous, dest));
            }
        }
        self.check_space(&work)?;

        let connections = Arc::new(Semaphore::new(self.connections.max(1)));
        let written = AtomicU64::new(0);
        // Boxed and collected, the compiler cannot prove `Send` otherwise.
        let tasks: Vec<BoxFuture<'_, Result<()>>> = work
            .iter()
            .map(|(entry, previous, dest)| {
                let (connections, written, journal) = (&connections, &written, &journal);
                async move {
                    if self.cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    if self.file(entry, *previous, dest, connections).await? {
                        written.fetch_add(1, Relaxed);
                    }
                    journal.add(&entry.path);
                    Ok(())
                }
                .boxed()
            })
            .collect();
        let all = stream::iter(tasks).buffer_unordered(FILES_AT_ONCE).try_collect::<Vec<()>>();
        tokio::select! {
            result = all => { result?; }
            () = self.cancel.cancelled() => return Err(Error::Cancelled),
        }

        let deleted = self.remove_obsolete(&old, &key);
        for dir in &self.target.dirs {
            let dir = resolve_case(&self.root, dir);
            std::fs::create_dir_all(&dir).at(&dir)?;
        }
        let _ = std::fs::remove_file(&journal.path);
        Ok(Outcome { written: written.into_inner() as usize, deleted })
    }

    fn check_space(&self, work: &[(&Entry, Option<&Entry>, PathBuf)]) -> Result<()> {
        let size = |p: &Path| p.symlink_metadata().map_or(0, |m| m.len());
        let mut need = 0;
        let mut largest = 0;
        for (entry, _, dest) in work {
            // Old and new version of a file exist side by side for a moment.
            largest = largest.max(entry.size.min(size(dest)));
            need += entry.size.saturating_sub(size(dest).max(size(&part_path(dest))));
        }
        need += largest;
        match free_space(&self.root) {
            Some(free) if free < need => {
                Err(Error::NoSpace { need: human_size(need), free: human_size(free) })
            }
            _ => Ok(()),
        }
    }

    fn remove_obsolete<K: std::hash::Hash + Eq>(
        &self,
        old: &HashMap<K, &Entry>,
        key: &impl Fn(&Entry) -> K,
    ) -> usize {
        let keep: HashSet<K> = self.target.entries.iter().map(key).collect();
        let mut deleted = 0;
        for (_, entry) in old.iter().filter(|(k, _)| !keep.contains(k)) {
            deleted += usize::from(delete_entry(
                if entry.support { &self.support } else { &self.root },
                &entry.path,
            ));
        }
        deleted
    }

    /// Returns whether the file had to be written.
    async fn file(
        &self,
        entry: &Entry,
        previous: Option<&Entry>,
        dest: &Path,
        connections: &Arc<Semaphore>,
    ) -> Result<bool> {
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).at(dir)?;
            // Two files may create one directory in different case, so ask again.
        }
        let dest = &self.dest(entry);
        match &entry.source {
            Source::Link(target) => write_link(&self.root, &entry.path, dest, target),
            Source::Chunks(chunks) => {
                self.chunked(entry, chunks, previous, dest, connections).await
            }
            Source::MainBin { .. } | Source::Zip { .. } => {
                let (e, d) = (entry.clone(), dest.clone());
                if d.is_file() && blocking(move || check_whole(&e, &d)).await? {
                    self.progress.done.fetch_add(entry.size, Relaxed);
                    set_mode(dest, entry.executable)?;
                    return Ok(false);
                }
                let _permit = connections.acquire().await.expect("semaphore is never closed");
                self.streamed(entry, dest).await?;
                Ok(true)
            }
        }
    }

    async fn chunked(
        &self,
        entry: &Entry,
        chunks: &[Chunk],
        previous: Option<&Entry>,
        dest: &Path,
        connections: &Arc<Semaphore>,
    ) -> Result<bool> {
        let mut offset = 0;
        let mut layout = Vec::with_capacity(chunks.len());
        for c in chunks {
            layout.push((offset, c.clone()));
            offset += c.size;
        }

        // An intact file needs no part file.
        let (d, l, size) = (dest.to_path_buf(), layout.clone(), entry.size);
        let progress = self.progress.clone();
        if blocking(move || check_chunks(&d, &l, size, &progress)).await? {
            return Ok(false);
        }

        // Where else a chunk may already exist.
        let mut local: HashMap<String, u64> = HashMap::new();
        if let Some(Source::Chunks(old)) = previous.map(|p| &p.source) {
            let mut at = 0;
            for c in old {
                local.entry(c.md5.clone()).or_insert(at);
                at += c.size;
            }
        }
        for (at, c) in &layout {
            local.entry(c.md5.clone()).or_insert(*at);
        }

        let part = part_path(dest);
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)
            .at(&part)?;
        file.set_len(entry.size).at(&part)?;
        let file = Arc::new(file);
        let old = File::open(dest).ok().map(Arc::new);

        let tasks: Vec<BoxFuture<'_, Result<()>>> = layout
            .iter()
            .map(|(at, chunk)| {
                let (file, old, part) = (file.clone(), old.clone(), part.clone());
                let source = local.get(&chunk.md5).copied();
                let connections = connections.clone();
                async move {
                    let (c, f, at) = (chunk.clone(), file.clone(), *at);
                    let have = blocking(move || {
                        if read_chunk(&f, at, &c).is_some() {
                            return Ok(true);
                        }
                        if let Some(data) =
                            old.zip(source).and_then(|(old, from)| read_chunk(&old, from, &c))
                        {
                            f.write_all_at(&data, at).at(&part)?;
                            return Ok(true);
                        }
                        Ok(false)
                    })
                    .await?;
                    if !have {
                        let _permit =
                            connections.acquire().await.expect("semaphore is never closed");
                        self.fetch_chunk(entry, chunk, file, at).await?;
                    }
                    self.progress.done.fetch_add(chunk.size, Relaxed);
                    Ok(())
                }
                .boxed()
            })
            .collect();
        stream::iter(tasks)
            .buffer_unordered(self.connections.max(1))
            .try_collect::<Vec<()>>()
            .await?;

        set_mode(&part, entry.executable)?;
        std::fs::rename(&part, dest).at(dest)?;
        Ok(true)
    }

    async fn fetch_chunk(
        &self,
        entry: &Entry,
        chunk: &Chunk,
        file: Arc<File>,
        at: u64,
    ) -> Result<()> {
        let suffix = format!("/{}", galaxy_path(&chunk.compressed_md5)?);
        let mut last = Error::Checksum(entry.path.display().to_string());
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(backoff(attempt)).await;
            }
            let url = self.links.url(&entry.product, &suffix, attempt).await?;
            let mut data = Vec::with_capacity(chunk.compressed_size.min(64 << 20) as usize);
            let received = async {
                let mut resp = self.http.get(&url).send().await?.error_for_status()?;
                while let Some(bytes) = resp.chunk().await? {
                    self.progress.network.fetch_add(bytes.len() as u64, Relaxed);
                    data.extend_from_slice(&bytes);
                    if data.len() as u64 > chunk.compressed_size {
                        break;
                    }
                }
                Ok::<_, reqwest::Error>(())
            }
            .await;
            if let Err(e) = received {
                if matches!(e.status(), Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)) {
                    self.links.expire(&entry.product).await;
                }
                last = e.into();
                continue;
            }
            let (c, f) = (chunk.clone(), file.clone());
            let name = entry.path.clone();
            match blocking(move || unpack_chunk(&data, &c, &f, at, &name)).await {
                Ok(()) => return Ok(()),
                Err(e @ Error::Io { .. }) => return Err(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Files stored as one block: v1 `main.bin` slices and ZIP members.
    async fn streamed(&self, entry: &Entry, dest: &Path) -> Result<()> {
        let part = part_path(dest);
        let mut last = None;
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(backoff(attempt)).await;
            }
            let counted = AtomicU64::new(0);
            match self.stream_once(entry, &part, &counted).await {
                Ok(()) => {
                    set_mode(&part, entry.executable)?;
                    return std::fs::rename(&part, dest).at(dest);
                }
                Err(e @ (Error::Io { .. } | Error::Cancelled)) => return Err(e),
                Err(e) => {
                    self.progress.done.fetch_sub(counted.into_inner(), Relaxed);
                    let _ = std::fs::remove_file(&part);
                    last = Some(e);
                }
            }
        }
        Err(last.expect("at least one attempt"))
    }

    async fn stream_once(&self, entry: &Entry, part: &Path, counted: &AtomicU64) -> Result<()> {
        let (start, end, suffix) = match &entry.source {
            Source::MainBin { offset, .. } => (*offset, offset + entry.size, "/main.bin"),
            Source::Zip { start, end, .. } => (*start, *end, ""),
            _ => unreachable!("only called for streamed sources"),
        };
        let mut sink = Sink::new(entry, part)?;
        let mut pos = start;
        let mut failures = 0;
        while pos < end {
            let url = self.links.url(&entry.product, suffix, failures).await?;
            // Continue after interruptions instead of starting over.
            let result = async {
                let mut resp = self
                    .http
                    .get(&url)
                    .header(RANGE, format!("bytes={pos}-{}", end - 1))
                    .send()
                    .await?
                    .error_for_status()?;
                if resp.status() != StatusCode::PARTIAL_CONTENT {
                    return Ok(Some(Error::Format("server ignored the byte range".into())));
                }
                while let Some(bytes) = resp.chunk().await? {
                    let take = bytes.len().min((end - pos) as usize);
                    self.progress.network.fetch_add(take as u64, Relaxed);
                    let written = match tokio::task::block_in_place(|| sink.push(&bytes[..take])) {
                        Ok(n) => n,
                        Err(e) => return Ok(Some(e)),
                    };
                    self.progress.done.fetch_add(written, Relaxed);
                    counted.fetch_add(written, Relaxed);
                    pos += take as u64;
                    failures = 0;
                    if pos == end {
                        break;
                    }
                }
                Ok::<_, reqwest::Error>(None)
            }
            .await;
            match result {
                Ok(None) if pos == end => break,
                Ok(Some(e)) => return Err(e),
                other => {
                    failures += 1;
                    if let Err(e) = other {
                        if matches!(
                            e.status(),
                            Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                        ) {
                            self.links.expire(&entry.product).await;
                        }
                        if failures >= ATTEMPTS {
                            return Err(e.into());
                        }
                    } else if failures >= ATTEMPTS {
                        return Err(Error::Checksum(entry.path.display().to_string()));
                    }
                    tokio::time::sleep(backoff(failures)).await;
                }
            }
        }
        sink.finish()
    }
}

fn backoff(attempt: usize) -> Duration {
    Duration::from_millis(250 << attempt.min(5))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Error::other(format!("worker failed: {e}")))?
}

fn matches_on_disk(entry: &Entry, dest: &Path) -> bool {
    match &entry.source {
        Source::Link(_) => dest.is_symlink(),
        _ => dest.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == entry.size),
    }
}

fn read_chunk(file: &File, at: u64, chunk: &Chunk) -> Option<Vec<u8>> {
    let mut data = vec![0; usize::try_from(chunk.size).ok()?];
    file.read_exact_at(&mut data, at).ok()?;
    (hex(Md5::digest(&data)) == chunk.md5).then_some(data)
}

/// Counts progress only if the whole file is intact.
fn check_chunks(
    dest: &Path,
    layout: &[(u64, Chunk)],
    size: u64,
    progress: &Progress,
) -> Result<bool> {
    let Ok(file) = File::open(dest) else { return Ok(false) };
    if file.metadata().at(dest)?.len() != size {
        return Ok(false);
    }
    let mut counted = 0;
    for (at, chunk) in layout {
        if read_chunk(&file, *at, chunk).is_none() {
            progress.done.fetch_sub(counted, Relaxed);
            return Ok(false);
        }
        progress.done.fetch_add(chunk.size, Relaxed);
        counted += chunk.size;
    }
    Ok(true)
}

fn unpack_chunk(data: &[u8], chunk: &Chunk, file: &File, at: u64, name: &Path) -> Result<()> {
    use std::io::Read;
    let bad = || Error::Checksum(name.display().to_string());
    if hex(Md5::digest(data)) != chunk.compressed_md5 {
        return Err(bad());
    }
    let mut plain = Vec::with_capacity(chunk.size.min(64 << 20) as usize);
    flate2::read::ZlibDecoder::new(data)
        .take(chunk.size + 1)
        .read_to_end(&mut plain)
        .map_err(|_| bad())?;
    if plain.len() as u64 != chunk.size || hex(Md5::digest(&plain)) != chunk.md5 {
        return Err(bad());
    }
    file.write_all_at(&plain, at).at(name)
}

fn check_whole(entry: &Entry, dest: &Path) -> Result<bool> {
    use std::io::Read;
    let mut file = File::open(dest).at(dest)?;
    if file.metadata().at(dest)?.len() != entry.size {
        return Ok(false);
    }
    let mut sum = Sum::new(&entry.source);
    let mut buf = vec![0; BUF];
    loop {
        match file.read(&mut buf).at(dest)? {
            0 => return Ok(sum.matches()),
            n => sum.update(&buf[..n]),
        }
    }
}

enum Sum {
    Md5(Md5, String),
    Crc(crc32fast::Hasher, u32),
}

impl Sum {
    fn new(source: &Source) -> Self {
        match source {
            Source::MainBin { md5, .. } => Self::Md5(Md5::new(), md5.clone()),
            Source::Zip { crc32, .. } => Self::Crc(crc32fast::Hasher::new(), *crc32),
            _ => unreachable!("chunked files are checked per chunk"),
        }
    }
    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Md5(h, _) => h.update(data),
            Self::Crc(h, _) => h.update(data),
        }
    }
    fn matches(self) -> bool {
        match self {
            // GOG leaves the hash out for empty files.
            Self::Md5(h, want) => want.is_empty() || hex(h.finalize()) == want,
            Self::Crc(h, want) => h.finalize() == want,
        }
    }
}

/// Writes a streamed file while unpacking and hashing it.
struct Sink {
    file: File,
    path: PathBuf,
    name: String,
    size: u64,
    written: u64,
    sum: Sum,
    /// Local ZIP header, until it is complete.
    header: Option<Vec<u8>>,
    inflate: Option<flate2::Decompress>,
    buf: Vec<u8>,
}

impl Sink {
    fn new(entry: &Entry, part: &Path) -> Result<Self> {
        Ok(Self {
            file: File::create(part).at(part)?,
            path: part.to_path_buf(),
            name: entry.path.display().to_string(),
            size: entry.size,
            written: 0,
            sum: Sum::new(&entry.source),
            header: matches!(entry.source, Source::Zip { .. }).then(Vec::new),
            inflate: None,
            buf: vec![0; 256 * 1024],
        })
    }

    fn push(&mut self, data: &[u8]) -> Result<u64> {
        let before = self.written;
        if let Some(mut head) = self.header.take() {
            head.extend_from_slice(data);
            match linux::local_header(&head) {
                Some((at, deflated)) if head.len() >= at => {
                    if deflated {
                        self.inflate = Some(flate2::Decompress::new(false));
                    }
                    let body = head.split_off(at);
                    self.body(&body)?;
                }
                None if head.len() >= 30 => return Err(Error::Checksum(self.name.clone())),
                _ => self.header = Some(head),
            }
        } else {
            self.body(data)?;
        }
        Ok(self.written - before)
    }

    fn body(&mut self, mut data: &[u8]) -> Result<()> {
        use flate2::{FlushDecompress, Status};
        let Some(mut inflate) = self.inflate.take() else {
            // A data descriptor may follow the content.
            let n = data.len().min((self.size - self.written) as usize);
            return self.write(&data[..n]);
        };
        let mut buf = std::mem::take(&mut self.buf);
        let result = loop {
            let (read, produced) = (inflate.total_in(), inflate.total_out());
            let Ok(status) = inflate.decompress(data, &mut buf, FlushDecompress::None) else {
                break Err(Error::Checksum(self.name.clone()));
            };
            data = &data[(inflate.total_in() - read) as usize..];
            let n = (inflate.total_out() - produced) as usize;
            if self.written + n as u64 > self.size {
                break Err(Error::Checksum(self.name.clone()));
            }
            if let Err(e) = self.write(&buf[..n]) {
                break Err(e);
            }
            let full = n == buf.len();
            if status == Status::StreamEnd || (data.is_empty() && !full) || (n == 0 && !full) {
                break Ok(());
            }
        };
        self.buf = buf;
        self.inflate = Some(inflate);
        result
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        use std::io::Write;
        self.sum.update(data);
        self.written += data.len() as u64;
        self.file.write_all(data).at(&self.path)
    }

    fn finish(self) -> Result<()> {
        if self.written == self.size && self.sum.matches() {
            Ok(())
        } else {
            Err(Error::Checksum(self.name))
        }
    }
}

fn set_mode(path: &Path, executable: bool) -> Result<()> {
    let mode = if executable { 0o755 } else { 0o644 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).at(path)
}

fn write_link(root: &Path, rel: &Path, dest: &Path, target: &str) -> Result<bool> {
    // Resolve the target by hand: it must stay inside the game directory.
    let mut depth = rel.components().count() as i64 - 1;
    for comp in Path::new(target).components() {
        depth += match comp {
            std::path::Component::Normal(_) => 1,
            std::path::Component::CurDir => 0,
            std::path::Component::ParentDir => -1,
            _ => i64::MIN / 2,
        };
        if depth < 0 {
            return Err(Error::UnsafePath(format!("{} -> {target}", rel.display())));
        }
    }
    debug_assert!(dest.starts_with(root));
    if std::fs::read_link(dest).is_ok_and(|t| t == Path::new(target)) {
        return Ok(false);
    }
    let _ = std::fs::remove_file(dest);
    std::os::unix::fs::symlink(target, dest).at(dest)?;
    Ok(true)
}

/// Delete one file and the directories that become empty.
pub fn delete_entry(root: &Path, rel: &Path) -> bool {
    let path = resolve_case(root, rel);
    let _ = std::fs::remove_file(part_path(&path));
    let gone = std::fs::remove_file(&path).is_ok();
    let mut dir = path.parent();
    while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
    gone
}
