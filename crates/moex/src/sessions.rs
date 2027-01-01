//! Discover externally dated sessions without extracting or changing the input.
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use backteste_rs_core::{parse_session_date, EventSource};
use zip::{CompressionMethod, ZipArchive};

use super::MoexEventSource;

const MAX_FILE_BYTES: u64 = 128 << 30;
const MAX_MEMBERS: u64 = 4096;
const MAX_DIRECTORY_BYTES: u64 = 16 << 20;

/// One full day of order events. Dates belong to the log, not its container.
#[derive(Clone, Debug)]
pub struct Session {
    pub date: String,
    pub path: PathBuf,
    pub member: Option<String>,
    size: u64,
    crc32: Option<u32>,
    version: InputVersion,
}

/// File metadata used to detect changes between session discovery and EOF.
/// This avoids retaining a file handle per day. Inputs must remain immutable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputVersion {
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl InputVersion {
    /// Capture the version of the actual open file used by a reader.
    pub fn from_file(file: &File) -> Result<Self, String> {
        Self::new(file.metadata().map_err(|e| e.to_string())?)
    }

    fn new(meta: Metadata) -> Result<Self, String> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file() {
            return Err("expected a regular file".into());
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }

    /// Recheck the named input so a replacement during replay also fails.
    pub fn verify_path(&self, path: &Path) -> Result<(), String> {
        self.verify(Self::new(path.metadata().map_err(|e| e.to_string())?)?)
    }

    fn verify(&self, current: Self) -> Result<(), String> {
        if self.size != current.size {
            return Err("input byte count changed after discovery".into());
        }
        if *self != current {
            return Err("input changed after discovery".into());
        }
        Ok(())
    }
}

pub fn validate_date(date: &str) -> Result<(), String> {
    parse_session_date(date).map(|_| ())
}

fn date_from_name(path: &Path) -> Result<String, String> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let date = stem.strip_prefix("OrderLog").unwrap_or_default();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !(path.extension().is_none()
        || ext.eq_ignore_ascii_case("csv")
        || ext.eq_ignore_ascii_case("txt"))
        || validate_date(date).is_err()
    {
        return Err(format!(
            "{}: expected OrderLogYYYYMMDD with a valid date and optional .txt or .csv",
            path.display()
        ));
    }
    Ok(date.to_owned())
}

// ZipArchive deduplicates entries by name. Check the original entry count
// before it allocates its index, then reject any silently shadowed member.
fn directory_count(file: &mut File) -> io::Result<usize> {
    // EOCD: 22 fixed bytes followed by a comment of at most 65535 bytes.
    const EOCD: usize = 22;
    let len = file.metadata()?.len();
    let n = len.min((EOCD + usize::from(u16::MAX)) as u64) as usize;
    let mut tail = vec![0; n];
    file.seek(SeekFrom::End(-(n as i64)))?;
    file.read_exact(&mut tail)?;
    let offset = tail
        .windows(EOCD)
        .enumerate()
        .rev()
        .find(|(i, h)| {
            h.starts_with(b"PK\x05\x06")
                && i + EOCD + usize::from(u16::from_le_bytes([h[20], h[21]])) == n
        })
        .map(|(i, _)| i)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing ZIP end record"))?;
    let mut end = &tail[offset + 10..];
    let mut count = u64::from(u16::from_le_bytes(read_array(&mut end)?));
    let mut size = u64::from(u32::from_le_bytes(read_array(&mut end)?));
    // A ZIP64 locator, when present, immediately precedes the ordinary EOCD.
    let position = len - (n - offset) as u64;
    if position >= 20 {
        file.seek(SeekFrom::Start(position - 20))?;
        if read_array::<4>(file)? == *b"PK\x06\x07" {
            file.seek(SeekFrom::Current(4))?;
            let start = u64::from_le_bytes(read_array(file)?);
            file.seek(SeekFrom::Start(start))?;
            if read_array::<4>(file)? != *b"PK\x06\x06" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid ZIP64 end record",
                ));
            }
            file.seek(SeekFrom::Current(28))?;
            count = u64::from_le_bytes(read_array(file)?);
            size = u64::from_le_bytes(read_array(file)?);
        }
    }
    if count > MAX_MEMBERS || size > MAX_DIRECTORY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP central directory exceeds limits",
        ));
    }
    Ok(count as usize)
}

fn read_array<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn open_zip(mut file: File) -> Result<ZipArchive<File>, String> {
    let count = directory_count(&mut file).map_err(|e| e.to_string())?;
    let mut zip = ZipArchive::new(file).map_err(|e| e.to_string())?;
    if zip.has_duplicate_names() || count != zip.len() {
        return Err("duplicate ZIP member name or inconsistent entry count".into());
    }
    zip.validate_header_consistency()
        .map_err(|e| e.to_string())?;
    Ok(zip)
}

fn scan(path: &Path, sessions: &mut Vec<Session>) -> Result<(), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let version = InputVersion::from_file(&file)?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        if version.size > MAX_FILE_BYTES {
            return Err("order log exceeds size limit".into());
        }
        sessions.push(Session {
            date: date_from_name(path)?,
            path: path.to_owned(),
            member: None,
            size: version.size,
            crc32: None,
            version,
        });
        return Ok(());
    }
    let zip = open_zip(file)?;
    let before = sessions.len();
    for i in 0..zip.len() {
        let entry = zip
            .by_index_data(i)
            .map_err(|e| format!("entry {i}: {e}"))?;
        let name = entry.name().map_err(|e| format!("entry {i}: {e}"))?;
        if name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
            || name
                .trim_end_matches('/')
                .split('/')
                .any(|p| matches!(p, "" | "." | ".."))
            || entry.enclosed_name().is_none()
            || entry.is_symlink()
        {
            return Err(format!("unsafe ZIP member {name:?}"));
        }
        if entry.is_dir() {
            continue;
        }
        if entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(format!("{name}: encrypted or unsupported ZIP member"));
        }
        if entry.size() > MAX_FILE_BYTES {
            return Err(format!("{name}: order log exceeds size limit"));
        }
        sessions.push(Session {
            date: date_from_name(Path::new(name.as_ref()))?,
            path: path.to_owned(),
            member: Some(name.into_owned()),
            size: entry.size(),
            crc32: Some(entry.crc32()),
            version,
        });
    }
    if sessions.len() == before {
        return Err("ZIP contains no order logs".into());
    }
    Ok(())
}

/// Sort by calendar date, rejecting ambiguities before replay begins.
pub fn discover(paths: &[PathBuf]) -> Result<Vec<Session>, String> {
    if paths.is_empty() {
        return Err("at least one input path is required".into());
    }
    let mut sessions = Vec::new();
    for path in paths {
        // A callback can change the working directory before a later replay.
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        scan(&path, &mut sessions).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    sessions.sort_by(|a, b| a.date.cmp(&b.date));
    for pair in sessions.windows(2) {
        if pair[0].date == pair[1].date {
            return Err(format!(
                "duplicate session date {} in {} and {}",
                pair[0].date,
                pair[0].label(),
                pair[1].label()
            ));
        }
    }
    Ok(sessions)
}

impl Session {
    fn label(&self) -> String {
        match &self.member {
            Some(name) => format!("{}!{name}", self.path.display()),
            None => self.path.display().to_string(),
        }
    }

    /// Replay one complete log through the same parser as a plain CSV.
    /// Requiring EOF makes ZIP checksum validation part of a successful run.
    pub fn replay<T>(
        &self,
        f: impl FnOnce(&mut dyn EventSource) -> Result<T, String>,
    ) -> Result<T, String> {
        self.read(None, f)
    }

    /// The inclusive prefix excludes the old future from the event stream.
    /// Drain the remaining record timestamps before reporting EOF so that
    /// a later regression cannot hide an earlier event on another symbol.
    pub fn replay_through<T>(
        &self,
        cutoff_micros: u64,
        f: impl FnOnce(&mut dyn EventSource) -> Result<T, String>,
    ) -> Result<T, String> {
        if cutoff_micros >= 86_400_000_000 {
            return Err("cutoff outside session day".into());
        }
        self.read(Some(cutoff_micros), f)
    }

    fn read<T>(
        &self,
        cutoff: Option<u64>,
        f: impl FnOnce(&mut dyn EventSource) -> Result<T, String>,
    ) -> Result<T, String> {
        let replay = || {
            let file = File::open(&self.path).map_err(|e| e.to_string())?;
            self.version.verify(InputVersion::from_file(&file)?)?;
            let result = if let Some(name) = &self.member {
                let mut zip = open_zip(file)?;
                let member = zip.by_name(name).map_err(|e| e.to_string())?;
                if member.size() != self.size || Some(member.crc32()) != self.crc32 {
                    return Err("ZIP member changed after discovery".into());
                }
                replay_reader(member, self.size, cutoff, f)
            } else {
                replay_reader(file, self.size, cutoff, f)
            }?;
            self.version.verify_path(&self.path)?;
            Ok::<_, String>(result)
        };
        replay().map_err(|e| format!("{}: {e}", self.label()))
    }
}

fn replay_reader<T>(
    reader: impl Read,
    size: u64,
    cutoff: Option<u64>,
    f: impl FnOnce(&mut dyn EventSource) -> Result<T, String>,
) -> Result<T, String> {
    // The extra byte distinguishes a true EOF from an understated size.
    let mut bounded = reader.take(size + 1);
    let mut source = MoexEventSource::from_reader(&mut bounded)?;
    source.cutoff_micros = cutoff;
    let result = f(&mut source);
    if let Some(error) = source.failed {
        return Err(error.0);
    }
    let result = result.map_err(|e| format!("line {}: {e}", source.line))?;
    if !source.ended && source.next_event().map_err(|e| e.0)?.is_some() {
        return Err(format!("line {}: session stopped before EOF", source.line));
    }
    let line = source.line;
    drop(source);
    if bounded.limit() != 1 {
        return Err(format!(
            "line {line}: actual byte count differs from declared size {size}"
        ));
    }
    Ok(result)
}
