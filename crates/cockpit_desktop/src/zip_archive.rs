//! A reader of the release's zip, which the Windows app's update unpacks. It reads the central
//! directory, checks each entry and its local header against it before anything unpacks, and
//! checks each entry's size and CRC-32 as it unpacks.
//!
//! It reads what `tar -a` writes for the release: stored and deflated entries, with their sizes and
//! CRC-32 in a data descriptor after the data. It refuses encryption, several disks, and ZIP64,
//! which the release never needs: its files are each well under 4 GB, and fewer than 65,535.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::ops::Range;

use flate2::Crc;
use flate2::bufread::DeflateDecoder;

const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const END_SIGNATURE: u32 = 0x0605_4b50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const DESCRIPTOR_SIGNATURE: u32 = 0x0807_4b50;

const LOCAL_LEN: usize = 30;
const CENTRAL_LEN: usize = 46;
const END_LEN: usize = 22;
const ZIP64_LOCATOR_LEN: usize = 20;
const DESCRIPTOR_LEN: usize = 12;

// A 16-bit or 32-bit field set to this tells that a ZIP64 record holds the value.
const ZIP64_MARK_16: u16 = u16::MAX;
const ZIP64_MARK_32: u32 = u32::MAX;
const ZIP64_EXTRA_ID: u16 = 0x0001;

// The bits of the general purpose flags the reader looks at.
const ENCRYPTED: u16 = 1 << 0;
const DATA_DESCRIPTOR: u16 = 1 << 3;
const STRONG_ENCRYPTION: u16 = 1 << 6;
const MASKED_DIRECTORY: u16 = 1 << 13;

const STORED: u16 = 0;
const DEFLATED: u16 = 8;

/// What separates the parts of an entry's name.
pub const NAME_SEPARATOR: char = NAME_SEPARATOR_BYTE as char;
const NAME_SEPARATOR_BYTE: u8 = b'/';

/// The names Windows gives its devices, with or without an extension.
const DEVICES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// The bytes one read of a deflated entry gives at most.
const CHUNK: usize = 64 * 1024;

/// The most an archive may hold, against one made to fill the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub entries: usize,
    /// The most bytes one entry may unpack to.
    pub entry_bytes: u64,
    /// The most bytes all the entries may unpack to together.
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Stored,
    Deflated,
}

/// An entry of the archive, checked against its local header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its path in the archive, with `/` between its parts, and without a folder's last `/`.
    pub name: String,
    pub kind: EntryKind,
    /// The bytes it unpacks to.
    pub size: u64,
    method: Method,
    crc: u32,
    /// Where its compressed bytes are in the archive.
    data: Range<usize>,
}

/// What makes an entry's name one the reader refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameProblem {
    #[error("is empty")]
    Empty,
    #[error("is absolute")]
    Absolute,
    #[error("holds a backslash")]
    Backslash,
    #[error("holds a colon, which Windows reads as a drive or a stream")]
    Colon,
    #[error("climbs out of its folder with ..")]
    Parent,
    #[error("has an empty part or a . part")]
    EmptyPart,
    #[error("holds a character other than letters, digits, ., - and _")]
    Character,
    #[error("ends a part with a dot, which Windows drops")]
    TrailingDot,
    #[error("names a Windows device")]
    Device,
}

#[derive(Debug, thiserror::Error)]
pub enum ZipError {
    /// The archive does not hold together: the text says where.
    #[error("it is damaged: {0}")]
    Damaged(&'static str),
    #[error("it uses ZIP64, which the release's zip never needs")]
    Zip64,
    #[error("{name} is encrypted")]
    Encrypted { name: String },
    #[error("{name} is compressed with method {method}, which the update does not read")]
    Method { name: String, method: u16 },
    #[error("the name {name:?} {problem}")]
    Name { name: String, problem: NameProblem },
    #[error("it holds {0} twice")]
    Duplicate(String),
    #[error("it holds {first} and {second}, whose names differ only by case")]
    CaseTwins { first: String, second: String },
    #[error("it holds {0} as a file and as a folder")]
    FileAndFolder(String),
    #[error("it holds more than {0} entries")]
    TooManyEntries(usize),
    #[error("{name} unpacks to more than {} MB", limit / 1024 / 1024)]
    EntryTooLarge { name: String, limit: u64 },
    #[error("it unpacks to more than {} MB", .0 / 1024 / 1024)]
    TooLarge(u64),
    #[error("{0}'s local header does not match the zip's directory")]
    HeaderMismatch(String),
    #[error("{0}'s data descriptor does not match the zip's directory")]
    Descriptor(String),
    #[error("{0}'s data runs into another entry or into the directory")]
    Overlap(String),
    #[error("{name} does not unpack: {source}")]
    Corrupt { name: String, source: io::Error },
    #[error("{0} does not unpack to the size the zip's directory gives")]
    Size(String),
    #[error("{0} does not match its CRC-32")]
    Crc(String),
}

/// Why an entry did not unpack: the archive, or the writer it went to.
#[derive(Debug, thiserror::Error)]
pub enum UnpackError {
    #[error(transparent)]
    Zip(#[from] ZipError),
    #[error(transparent)]
    Write(io::Error),
}

/// An archive whose entries all passed the checks that need no unpacking.
#[derive(Debug)]
pub struct ZipArchive<'bytes> {
    bytes: &'bytes [u8],
    entries: Vec<Entry>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let field: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(field))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let field: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(field))
}

/// The bytes from `at` on, `len` of them.
fn bytes_at(bytes: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    bytes.get(at..at.checked_add(len)?)
}

fn to_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// The end of central directory record: where the directory is, and how many entries it lists.
struct End {
    entries: usize,
    directory: Range<usize>,
}

/// Finds the end record, whose comment must run to the archive's end.
fn find_end(bytes: &[u8]) -> Result<End, ZipError> {
    let last = bytes
        .len()
        .checked_sub(END_LEN)
        .ok_or(ZipError::Damaged("it is too short to be a zip"))?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let at = (first..=last)
        .rev()
        .find(|&at| {
            u32_at(bytes, at) == Some(END_SIGNATURE)
                && u16_at(bytes, at + 20).map(usize::from) == Some(last - at)
        })
        .ok_or(ZipError::Damaged(
            "it has no end of central directory record",
        ))?;
    let field16 = |offset| u16_at(bytes, at + offset).unwrap_or(ZIP64_MARK_16);
    let field32 = |offset| u32_at(bytes, at + offset).unwrap_or(ZIP64_MARK_32);
    let (disk, directory_disk) = (field16(4), field16(6));
    let (on_disk, entries) = (field16(8), field16(10));
    let (size, offset) = (field32(12), field32(16));
    let locator = at
        .checked_sub(ZIP64_LOCATOR_LEN)
        .and_then(|locator| u32_at(bytes, locator));
    if [disk, directory_disk, on_disk, entries].contains(&ZIP64_MARK_16)
        || [size, offset].contains(&ZIP64_MARK_32)
        || locator == Some(ZIP64_LOCATOR_SIGNATURE)
    {
        return Err(ZipError::Zip64);
    }
    if disk != 0 || directory_disk != 0 || on_disk != entries {
        return Err(ZipError::Damaged("it spans several disks"));
    }
    let start = to_usize(offset);
    if start.checked_add(to_usize(size)) != Some(at) {
        return Err(ZipError::Damaged(
            "its directory does not end where its end record starts",
        ));
    }
    Ok(End {
        entries: usize::from(entries),
        directory: start..at,
    })
}

/// An entry as the central directory gives it, before its local header is read.
struct Listed {
    name: String,
    raw_name: Vec<u8>,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u32,
    size: u32,
    local: usize,
}

/// Reads the directory's entries, in its order.
fn read_directory(bytes: &[u8], end: &End) -> Result<Vec<Listed>, ZipError> {
    let cut = || ZipError::Damaged("its directory is cut short");
    let mut at = end.directory.start;
    let mut listed = Vec::with_capacity(end.entries);
    for _ in 0..end.entries {
        let header = bytes_at(bytes, at, CENTRAL_LEN).ok_or_else(cut)?;
        if u32_at(header, 0) != Some(CENTRAL_SIGNATURE) {
            return Err(ZipError::Damaged(
                "its directory holds something other than entries",
            ));
        }
        let field16 = |offset| u16_at(header, offset).unwrap_or(0);
        let field32 = |offset| u32_at(header, offset).unwrap_or(0);
        let name_len = usize::from(field16(28));
        let extra_len = usize::from(field16(30));
        let comment_len = usize::from(field16(32));
        let name_at = at + CENTRAL_LEN;
        let raw_name = bytes_at(bytes, name_at, name_len).ok_or_else(cut)?;
        let extra = bytes_at(bytes, name_at + name_len, extra_len).ok_or_else(cut)?;
        let entry = Listed {
            name: String::from_utf8_lossy(raw_name).into_owned(),
            raw_name: raw_name.to_vec(),
            flags: field16(8),
            method: field16(10),
            crc: field32(16),
            compressed: field32(20),
            size: field32(24),
            local: to_usize(field32(42)),
        };
        let marked = [entry.compressed, entry.size, field32(42)].contains(&ZIP64_MARK_32)
            || field16(34) == ZIP64_MARK_16;
        if marked || has_zip64_extra(extra) {
            return Err(ZipError::Zip64);
        }
        if field16(34) != 0 {
            return Err(ZipError::Damaged("it spans several disks"));
        }
        at = name_at + name_len + extra_len + comment_len;
        if at > end.directory.end {
            return Err(cut());
        }
        listed.push(entry);
    }
    if at != end.directory.end {
        return Err(ZipError::Damaged(
            "its directory holds more than its entries",
        ));
    }
    Ok(listed)
}

/// Whether an extra field holds a ZIP64 record. A field cut short counts as one.
fn has_zip64_extra(mut extra: &[u8]) -> bool {
    while !extra.is_empty() {
        let (Some(id), Some(len)) = (u16_at(extra, 0), u16_at(extra, 2)) else {
            return true;
        };
        if id == ZIP64_EXTRA_ID {
            return true;
        }
        let Some(rest) = extra.get(4 + usize::from(len)..) else {
            return true;
        };
        extra = rest;
    }
    false
}

/// Checks a name, and tells whether it is a folder's, which ends with `/`. Returns the name without
/// that `/`.
fn check_name(raw: &[u8]) -> Result<(&str, EntryKind), NameProblem> {
    if raw.is_empty() {
        return Err(NameProblem::Empty);
    }
    if raw.first() == Some(&NAME_SEPARATOR_BYTE) {
        return Err(NameProblem::Absolute);
    }
    if raw.contains(&b'\\') {
        return Err(NameProblem::Backslash);
    }
    if raw.contains(&b':') {
        return Err(NameProblem::Colon);
    }
    let (path, kind) = match raw.strip_suffix(&[NAME_SEPARATOR_BYTE]) {
        Some(path) => (path, EntryKind::Folder),
        None => (raw, EntryKind::File),
    };
    for part in path.split(|&byte| byte == NAME_SEPARATOR_BYTE) {
        check_part(part)?;
    }
    // Every byte is ASCII once each part passed.
    let path = std::str::from_utf8(path).map_err(|_| NameProblem::Character)?;
    Ok((path, kind))
}

fn check_part(part: &[u8]) -> Result<(), NameProblem> {
    match part {
        b"" | b"." => return Err(NameProblem::EmptyPart),
        b".." => return Err(NameProblem::Parent),
        _ => {}
    }
    let allowed = |byte: &u8| byte.is_ascii_alphanumeric() || b".-_".contains(byte);
    if !part.iter().all(allowed) {
        return Err(NameProblem::Character);
    }
    if part.last() == Some(&b'.') {
        return Err(NameProblem::TrailingDot);
    }
    let stem = part.split(|&byte| byte == b'.').next().unwrap_or(part);
    if DEVICES
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device.as_bytes()))
    {
        return Err(NameProblem::Device);
    }
    Ok(())
}

/// Refuses two names that Windows takes for one, a folder spelled in two ways, and a name that is a
/// file and a folder's.
fn check_unique(entries: &[Entry]) -> Result<(), ZipError> {
    let mut seen: BTreeMap<String, &Entry> = BTreeMap::new();
    for entry in entries {
        if let Some(other) = seen.insert(entry.name.to_ascii_lowercase(), entry) {
            return Err(if other.name == entry.name {
                ZipError::Duplicate(entry.name.clone())
            } else {
                ZipError::CaseTwins {
                    first: other.name.clone(),
                    second: entry.name.clone(),
                }
            });
        }
    }
    let mut spellings: BTreeMap<String, &str> = BTreeMap::new();
    for entry in entries {
        let own = (entry.kind == EntryKind::Folder).then_some(entry.name.as_str());
        let folders = entry
            .name
            .match_indices(NAME_SEPARATOR)
            .filter_map(|(at, _)| entry.name.get(..at))
            .chain(own);
        for folder in folders {
            let lower = folder.to_ascii_lowercase();
            if let Some(file) = seen.get(&lower).filter(|seen| seen.kind == EntryKind::File) {
                return Err(ZipError::FileAndFolder(file.name.clone()));
            }
            if let Some(first) = spellings.insert(lower, folder)
                && first != folder
            {
                return Err(ZipError::CaseTwins {
                    first: first.to_owned(),
                    second: folder.to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// Where the descriptor after `data_end` ends, when it matches the directory's `listed`. It may
/// start with its signature or not.
fn descriptor_end(bytes: &[u8], data_end: usize, listed: &Listed) -> Option<usize> {
    let matches = |at: usize| {
        u32_at(bytes, at) == Some(listed.crc)
            && u32_at(bytes, at + 4) == Some(listed.compressed)
            && u32_at(bytes, at + 8) == Some(listed.size)
    };
    let signed = data_end + 4;
    if u32_at(bytes, data_end) == Some(DESCRIPTOR_SIGNATURE) && matches(signed) {
        Some(signed + DESCRIPTOR_LEN)
    } else if matches(data_end) {
        Some(data_end + DESCRIPTOR_LEN)
    } else {
        None
    }
}

/// Reads `listed`'s local header and checks it against the directory. Returns the entry, and
/// where its local header, data and descriptor end.
fn read_local(bytes: &[u8], listed: &Listed, end: &End) -> Result<(Entry, usize), ZipError> {
    let name = || listed.name.clone();
    if listed.flags & (ENCRYPTED | STRONG_ENCRYPTION | MASKED_DIRECTORY) != 0 {
        return Err(ZipError::Encrypted { name: name() });
    }
    let method = match listed.method {
        STORED => Method::Stored,
        DEFLATED => Method::Deflated,
        method => {
            return Err(ZipError::Method {
                name: name(),
                method,
            });
        }
    };
    let (path, kind) = check_name(&listed.raw_name).map_err(|problem| ZipError::Name {
        name: name(),
        problem,
    })?;
    let mismatch = || ZipError::HeaderMismatch(name());
    let header = bytes_at(bytes, listed.local, LOCAL_LEN).ok_or_else(mismatch)?;
    let field16 = |offset| u16_at(header, offset).unwrap_or(0);
    let field32 = |offset| u32_at(header, offset).unwrap_or(0);
    let flags = field16(6);
    if u32_at(header, 0) != Some(LOCAL_SIGNATURE)
        || flags & (ENCRYPTED | STRONG_ENCRYPTION) != 0
        || field16(8) != listed.method
    {
        return Err(mismatch());
    }
    // A local header whose sizes and CRC-32 follow the data may leave them at 0.
    let deferred = flags & DATA_DESCRIPTOR != 0;
    let sums = [
        (field32(14), listed.crc),
        (field32(18), listed.compressed),
        (field32(22), listed.size),
    ];
    let sums_agree = sums
        .iter()
        .all(|&(local, listed)| local == listed || (deferred && local == 0));
    let name_len = usize::from(field16(26));
    let extra_len = usize::from(field16(28));
    let name_at = listed.local + LOCAL_LEN;
    if !sums_agree || bytes_at(bytes, name_at, name_len) != Some(listed.raw_name.as_slice()) {
        return Err(mismatch());
    }
    let data_start = name_at + name_len + extra_len;
    let data_end = data_start
        .checked_add(to_usize(listed.compressed))
        .filter(|&data_end| data_end <= end.directory.start)
        .ok_or_else(|| ZipError::Overlap(name()))?;
    let span_end = if deferred {
        descriptor_end(bytes, data_end, listed).ok_or_else(|| ZipError::Descriptor(name()))?
    } else {
        data_end
    };
    if span_end > end.directory.start {
        return Err(ZipError::Overlap(name()));
    }
    if method == Method::Stored && listed.compressed != listed.size {
        return Err(ZipError::Size(name()));
    }
    if kind == EntryKind::Folder && listed.size != 0 {
        return Err(ZipError::Damaged("a folder's entry holds data"));
    }
    let entry = Entry {
        name: path.to_owned(),
        kind,
        size: u64::from(listed.size),
        method,
        crc: listed.crc,
        data: data_start..data_end,
    };
    Ok((entry, span_end))
}

/// The bytes an entry takes in the archive, from its local header to the end of its data or
/// descriptor, and its index among the entries. Spans sort by where they start.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Span {
    start: usize,
    end: usize,
    entry: usize,
}

impl<'bytes> ZipArchive<'bytes> {
    /// Reads the archive `bytes` and checks every entry, within `limits`, without unpacking any.
    pub fn read(bytes: &'bytes [u8], limits: Limits) -> Result<Self, ZipError> {
        let end = find_end(bytes)?;
        if end.entries > limits.entries {
            return Err(ZipError::TooManyEntries(limits.entries));
        }
        let listed = read_directory(bytes, &end)?;
        let mut entries = Vec::with_capacity(listed.len());
        let mut spans = Vec::with_capacity(listed.len());
        let mut total: u64 = 0;
        for listed in &listed {
            let (entry, span_end) = read_local(bytes, listed, &end)?;
            if entry.size > limits.entry_bytes {
                return Err(ZipError::EntryTooLarge {
                    name: entry.name,
                    limit: limits.entry_bytes,
                });
            }
            total = total.saturating_add(entry.size);
            if total > limits.total_bytes {
                return Err(ZipError::TooLarge(limits.total_bytes));
            }
            spans.push(Span {
                start: listed.local,
                end: span_end,
                entry: entries.len(),
            });
            entries.push(entry);
        }
        check_unique(&entries)?;
        spans.sort_unstable();
        for pair in spans.windows(2) {
            if let [before, after] = pair
                && after.start < before.end
            {
                let name = entries.get(after.entry).map(|entry| entry.name.clone());
                return Err(ZipError::Overlap(name.unwrap_or_default()));
            }
        }
        Ok(Self { bytes, entries })
    }

    /// The entries, in the order of the directory.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Unpacks `entry` into `out`, and checks its size and CRC-32. On an error, `out` may hold
    /// part of the entry.
    pub fn unpack(&self, entry: &Entry, out: &mut impl Write) -> Result<(), UnpackError> {
        let data = self
            .bytes
            .get(entry.data.clone())
            .ok_or(ZipError::Damaged("an entry's data runs past its end"))?;
        let mut crc = Crc::new();
        match entry.method {
            Method::Stored => {
                crc.update(data);
                out.write_all(data).map_err(UnpackError::Write)?;
            }
            Method::Deflated => inflate(entry, data, &mut crc, out)?,
        }
        if crc.sum() != entry.crc {
            return Err(ZipError::Crc(entry.name.clone()).into());
        }
        Ok(())
    }
}

/// Inflates `data`, the compressed bytes of `entry`, into `out`. It stops as soon as the output
/// passes the size the directory gives.
fn inflate(
    entry: &Entry,
    data: &[u8],
    crc: &mut Crc,
    out: &mut impl Write,
) -> Result<(), UnpackError> {
    use std::io::Read;

    let mut decoder = DeflateDecoder::new(data);
    let mut chunk = vec![0; CHUNK];
    let mut written: u64 = 0;
    loop {
        let read = match decoder.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => {
                let name = entry.name.clone();
                return Err(ZipError::Corrupt { name, source }.into());
            }
        };
        written = written.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if written > entry.size {
            return Err(ZipError::Size(entry.name.clone()).into());
        }
        let bytes = chunk.get(..read).unwrap_or_default();
        crc.update(bytes);
        out.write_all(bytes).map_err(UnpackError::Write)?;
    }
    let consumed = usize::try_from(decoder.total_in()).ok();
    if written != entry.size || consumed != Some(data.len()) {
        return Err(ZipError::Size(entry.name.clone()).into());
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    use super::*;

    const LIMITS: Limits = Limits {
        entries: 16,
        entry_bytes: 1024,
        total_bytes: 4096,
    };

    /// An entry for [`zip`] to write, which may break a rule on purpose.
    #[derive(Debug, Clone)]
    pub struct Item {
        pub name: Vec<u8>,
        pub content: Vec<u8>,
        pub method: u16,
        /// The CRC-32 and sizes follow the data, as `tar -a` writes them, with the signature.
        pub descriptor: bool,
        pub flags: u16,
        /// The CRC-32 the directory gives, in place of the content's.
        pub crc: Option<u32>,
        /// The size the directory gives, in place of the content's.
        pub size: Option<u32>,
        /// The name the local header gives, in place of the directory's.
        pub local_name: Option<Vec<u8>>,
        pub central_extra: Vec<u8>,
        /// The descriptor gives this CRC-32 in place of the directory's.
        pub descriptor_crc: Option<u32>,
    }

    impl Item {
        /// A deflated file with a data descriptor, as `tar -a` writes one.
        pub fn file(name: &str, content: &[u8]) -> Self {
            Self {
                name: name.as_bytes().to_vec(),
                content: content.to_vec(),
                method: DEFLATED,
                descriptor: true,
                flags: 0,
                crc: None,
                size: None,
                local_name: None,
                central_extra: Vec::new(),
                descriptor_crc: None,
            }
        }

        pub fn stored(name: &str, content: &[u8]) -> Self {
            Self {
                method: STORED,
                descriptor: false,
                ..Self::file(name, content)
            }
        }

        pub fn folder(name: &str) -> Self {
            Self::stored(&format!("{name}/"), b"")
        }
    }

    fn crc_of(bytes: &[u8]) -> u32 {
        let mut crc = Crc::new();
        crc.update(bytes);
        crc.sum()
    }

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn len16(bytes: &[u8]) -> [u8; 2] {
        u16::try_from(bytes.len()).unwrap().to_le_bytes()
    }

    fn len32(len: usize) -> [u8; 4] {
        u32::try_from(len).unwrap().to_le_bytes()
    }

    /// The archive of `items`, as a zip writer would make it, with each rule they break.
    pub fn zip(items: &[Item]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut directory = Vec::new();
        for item in items {
            let data = if item.method == DEFLATED {
                deflate(&item.content)
            } else {
                item.content.clone()
            };
            let crc = item.crc.unwrap_or_else(|| crc_of(&item.content));
            let size = item
                .size
                .unwrap_or_else(|| u32::try_from(item.content.len()).unwrap());
            let flags = item.flags | if item.descriptor { DATA_DESCRIPTOR } else { 0 };
            let offset = len32(bytes.len());
            let local_name = item.local_name.as_ref().unwrap_or(&item.name);
            bytes.extend(LOCAL_SIGNATURE.to_le_bytes());
            bytes.extend([20, 0]);
            bytes.extend(flags.to_le_bytes());
            bytes.extend(item.method.to_le_bytes());
            bytes.extend([0; 4]);
            if item.descriptor {
                bytes.extend([0; 12]);
            } else {
                bytes.extend(crc.to_le_bytes());
                bytes.extend(len32(data.len()));
                bytes.extend(size.to_le_bytes());
            }
            bytes.extend(len16(local_name));
            bytes.extend([0, 0]);
            bytes.extend(local_name);
            bytes.extend(&data);
            if item.descriptor {
                bytes.extend(DESCRIPTOR_SIGNATURE.to_le_bytes());
                bytes.extend(item.descriptor_crc.unwrap_or(crc).to_le_bytes());
                bytes.extend(len32(data.len()));
                bytes.extend(size.to_le_bytes());
            }
            directory.extend(CENTRAL_SIGNATURE.to_le_bytes());
            directory.extend([20, 3, 20, 0]);
            directory.extend(flags.to_le_bytes());
            directory.extend(item.method.to_le_bytes());
            directory.extend([0; 4]);
            directory.extend(crc.to_le_bytes());
            directory.extend(len32(data.len()));
            directory.extend(size.to_le_bytes());
            directory.extend(len16(&item.name));
            directory.extend(len16(&item.central_extra));
            // The comment's length, the disk, and the internal and external attributes.
            directory.extend([0; 10]);
            directory.extend(offset);
            directory.extend(&item.name);
            directory.extend(&item.central_extra);
        }
        let directory_at = len32(bytes.len());
        let count = u16::try_from(items.len()).unwrap().to_le_bytes();
        bytes.extend(&directory);
        bytes.extend(END_SIGNATURE.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(count);
        bytes.extend(count);
        bytes.extend(len32(directory.len()));
        bytes.extend(directory_at);
        bytes.extend([0, 0]);
        bytes
    }

    fn read_error(items: &[Item]) -> String {
        let bytes = zip(items);
        ZipArchive::read(&bytes, LIMITS).unwrap_err().to_string()
    }

    fn unpacked(archive: &ZipArchive<'_>, name: &str) -> Result<Vec<u8>, String> {
        let entry = archive
            .entries()
            .iter()
            .find(|entry| entry.name == name)
            .unwrap();
        let mut out = Vec::new();
        archive
            .unpack(entry, &mut out)
            .map_err(|error| error.to_string())?;
        Ok(out)
    }

    #[test]
    fn stored_and_deflated_entries_unpack() {
        let text = b"Made-up library bytes. ".repeat(20);
        let bytes = zip(&[
            Item::folder("speech"),
            Item::file("speech/ggml.dll", &text),
            Item::stored("LICENSE", b"Made-up license."),
        ]);

        let archive = ZipArchive::read(&bytes, LIMITS).unwrap();

        let names: Vec<(&str, EntryKind)> = archive
            .entries()
            .iter()
            .map(|entry| (entry.name.as_str(), entry.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("speech", EntryKind::Folder),
                ("speech/ggml.dll", EntryKind::File),
                ("LICENSE", EntryKind::File),
            ]
        );
        assert_eq!(unpacked(&archive, "speech/ggml.dll"), Ok(text));
        assert_eq!(
            unpacked(&archive, "LICENSE"),
            Ok(b"Made-up license.".to_vec())
        );
    }

    #[test]
    fn a_descriptor_without_its_signature_reads_too() {
        let mut bytes = zip(&[Item::file("a.dll", b"abc")]);
        let signature = DESCRIPTOR_SIGNATURE.to_le_bytes();
        let at = bytes
            .windows(4)
            .position(|window| window == signature)
            .unwrap();
        bytes.drain(at..at + 4);
        // The directory and its end record moved back by the 4 bytes taken out.
        let end = bytes.len() - END_LEN;
        let offset = u32_at(&bytes, end + 16).unwrap() - 4;
        bytes.splice(end + 16..end + 20, offset.to_le_bytes());

        let archive = ZipArchive::read(&bytes, LIMITS).unwrap();

        assert_eq!(unpacked(&archive, "a.dll"), Ok(b"abc".to_vec()));
    }

    #[test]
    fn a_wrong_crc_fails_the_unpack() {
        let bad = Item {
            crc: Some(0x1234_5678),
            ..Item::stored("speech/ggml.dll", b"bytes")
        };
        let bad_deflated = Item {
            crc: Some(0x1234_5678),
            descriptor: false,
            ..Item::file("speech/transcribe.dll", b"more bytes")
        };
        let bytes = zip(&[bad, bad_deflated]);

        let archive = ZipArchive::read(&bytes, LIMITS).unwrap();

        assert_eq!(
            unpacked(&archive, "speech/ggml.dll"),
            Err("speech/ggml.dll does not match its CRC-32".to_owned())
        );
        assert_eq!(
            unpacked(&archive, "speech/transcribe.dll"),
            Err("speech/transcribe.dll does not match its CRC-32".to_owned())
        );
    }

    #[test]
    fn a_descriptor_that_disagrees_with_the_directory_is_refused() {
        let item = Item {
            descriptor_crc: Some(0x1234_5678),
            ..Item::file("a.dll", b"abc")
        };

        assert_eq!(
            read_error(&[item]),
            "a.dll's data descriptor does not match the zip's directory"
        );
    }

    #[test]
    fn a_local_header_that_disagrees_with_the_directory_is_refused() {
        let renamed = Item {
            local_name: Some(b"other.dll".to_vec()),
            ..Item::stored("a.dll", b"abc")
        };

        assert_eq!(
            read_error(&[renamed]),
            "a.dll's local header does not match the zip's directory"
        );
    }

    #[test]
    fn bad_paths_are_refused() {
        let cases = [
            ("/etc/passwd", "is absolute"),
            ("../yetack-desktop.exe", "climbs out of its folder with .."),
            ("speech/../../x.dll", "climbs out of its folder with .."),
            (r"speech\ggml.dll", "holds a backslash"),
            (
                "C:/Windows/x.dll",
                "holds a colon, which Windows reads as a drive or a stream",
            ),
            (
                "LICENSE:stream",
                "holds a colon, which Windows reads as a drive or a stream",
            ),
            ("speech//x.dll", "has an empty part or a . part"),
            ("./x.dll", "has an empty part or a . part"),
            ("x.dll.", "ends a part with a dot, which Windows drops"),
            ("speech/NUL.dll", "names a Windows device"),
            ("com1", "names a Windows device"),
            (
                "speech/x~1.dll",
                "holds a character other than letters, digits, ., - and _",
            ),
            (
                "caf\u{e9}.dll",
                "holds a character other than letters, digits, ., - and _",
            ),
        ];

        for (name, problem) in cases {
            assert_eq!(
                read_error(&[Item::stored(name, b"x")]),
                format!("the name {name:?} {problem}"),
                "{name}"
            );
        }
        assert_eq!(
            read_error(&[Item::stored("", b"")]),
            "the name \"\" is empty"
        );
    }

    #[test]
    fn duplicates_and_names_that_differ_only_by_case_are_refused() {
        assert_eq!(
            read_error(&[Item::stored("a.dll", b"1"), Item::stored("a.dll", b"2")]),
            "it holds a.dll twice"
        );
        assert_eq!(
            read_error(&[
                Item::stored("speech/ggml.dll", b"1"),
                Item::stored("Speech/GGML.dll", b"2")
            ]),
            "it holds speech/ggml.dll and Speech/GGML.dll, whose names differ only by case"
        );
        assert_eq!(
            read_error(&[
                Item::stored("speech", b"1"),
                Item::stored("SPEECH/a.dll", b"2")
            ]),
            "it holds speech as a file and as a folder"
        );
    }

    #[test]
    fn a_folder_spelled_with_two_cases_is_refused() {
        assert_eq!(
            read_error(&[
                Item::stored("speech/transcribe.dll", b"1"),
                Item::stored("Speech/ggml.dll", b"2")
            ]),
            "it holds speech and Speech, whose names differ only by case"
        );
        assert_eq!(
            read_error(&[
                Item::folder("Speech"),
                Item::stored("speech/ggml.dll", b"2")
            ]),
            "it holds Speech and speech, whose names differ only by case"
        );
    }

    #[test]
    fn sizes_over_the_limits_are_refused_before_any_unpacking() {
        let big = vec![0; 1025];
        let half = vec![0; 1000];

        assert_eq!(
            read_error(&[Item::file("big.dll", &big)]),
            "big.dll unpacks to more than 0 MB"
        );
        let many: Vec<Item> = (0..5)
            .map(|index| Item::file(&format!("part{index}.dll"), &half))
            .collect();
        assert_eq!(read_error(&many), "it unpacks to more than 0 MB");
        let too_many: Vec<Item> = (0..17)
            .map(|index| Item::stored(&format!("f{index}"), b""))
            .collect();
        assert_eq!(read_error(&too_many), "it holds more than 16 entries");
    }

    #[test]
    fn an_entry_that_inflates_past_its_size_stops_there() {
        let bomb = Item {
            size: Some(10),
            descriptor: false,
            ..Item::file("bomb.dll", &[0; 1000])
        };
        let bytes = zip(&[bomb]);
        let archive = ZipArchive::read(&bytes, LIMITS).unwrap();
        let entry = archive.entries().first().unwrap();

        let mut out = Vec::new();
        let error = archive.unpack(entry, &mut out).unwrap_err();

        assert_eq!(
            error.to_string(),
            "bomb.dll does not unpack to the size the zip's directory gives"
        );
        assert!(out.len() <= CHUNK, "{}", out.len());
    }

    #[test]
    fn encryption_other_methods_and_zip64_are_refused() {
        let encrypted = Item {
            flags: ENCRYPTED,
            ..Item::stored("a.dll", b"abc")
        };
        let bzip2 = Item {
            method: 12,
            ..Item::stored("a.dll", b"abc")
        };
        let mut zip64_extra = ZIP64_EXTRA_ID.to_le_bytes().to_vec();
        zip64_extra.extend([8, 0]);
        zip64_extra.extend(3_u64.to_le_bytes());
        let zip64 = Item {
            central_extra: zip64_extra,
            ..Item::stored("a.dll", b"abc")
        };
        let marked = Item {
            size: Some(u32::MAX),
            ..Item::file("a.dll", b"abc")
        };

        assert_eq!(read_error(&[encrypted]), "a.dll is encrypted");
        assert_eq!(
            read_error(&[bzip2]),
            "a.dll is compressed with method 12, which the update does not read"
        );
        assert_eq!(
            read_error(&[zip64]),
            "it uses ZIP64, which the release's zip never needs"
        );
        assert_eq!(
            read_error(&[marked]),
            "it uses ZIP64, which the release's zip never needs"
        );
    }

    #[test]
    fn entries_that_share_their_data_are_refused() {
        // b.dll's local header and data, which a.dll's data holds whole.
        let alone = zip(&[Item::stored("b.dll", b"xyz")]);
        let inner = alone.get(..LOCAL_LEN + "b.dll".len() + 3).unwrap();
        let mut bytes = zip(&[Item::stored("a.dll", inner), Item::stored("b.dll", b"xyz")]);
        // The directory's b.dll then points into a.dll's data.
        let directory = to_usize(u32_at(&bytes, bytes.len() - END_LEN + 16).unwrap());
        let second = directory + CENTRAL_LEN + "a.dll".len();
        bytes.splice(second + 42..second + 46, len32(LOCAL_LEN + "a.dll".len()));

        assert_eq!(
            ZipArchive::read(&bytes, LIMITS).unwrap_err().to_string(),
            "b.dll's data runs into another entry or into the directory"
        );
    }

    #[test]
    fn a_wrong_local_header_is_refused() {
        let mut bytes = zip(&[Item::stored("a.dll", b"abc"), Item::stored("b.dll", b"abc")]);
        // The directory's b.dll points at a.dll's local header.
        let directory = to_usize(u32_at(&bytes, bytes.len() - END_LEN + 16).unwrap());
        let second = directory + CENTRAL_LEN + "a.dll".len();
        bytes.splice(second + 42..second + 46, [0; 4]);

        assert_eq!(
            ZipArchive::read(&bytes, LIMITS).unwrap_err().to_string(),
            "b.dll's local header does not match the zip's directory"
        );
    }

    /// Xorshift, so that every run damages the archive in the same ways.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(bound).unwrap()).unwrap()
        }
    }

    /// Damages an archive in many ways. None may panic, and an archive that still reads unpacks
    /// each entry to its size at most, with a name that passes the checks.
    #[test]
    fn damaged_archives_fail_cleanly() {
        let text = b"Made-up library bytes. ".repeat(40);
        let good = zip(&[
            Item::folder("speech"),
            Item::file("speech/ggml.dll", &text),
            Item::stored("LICENSE", b"Made-up license."),
            Item {
                descriptor: false,
                ..Item::file("speech/transcribe.dll", &text)
            },
        ]);
        let len = u32::try_from(good.len()).unwrap();
        let values = [
            0,
            1,
            2,
            0xff,
            0xffff,
            0xffff_ffff,
            len,
            len - 1,
            len + 1,
            1 << 31,
        ];
        let mut random = Random(0x2545_f491_4f6c_dd1d);
        let mut read = 0;
        for _ in 0..20_000 {
            let mut bytes = good.clone();
            for _ in 0..=random.below(3) {
                if bytes.len() < 8 {
                    break;
                }
                // Half the damage goes to the directory and its end record, at the archive's end.
                let room = bytes.len() - 4;
                let at = if random.below(2) == 0 {
                    room - 1 - random.below(room.min(300))
                } else {
                    random.below(room)
                };
                let value = values[random.below(values.len())];
                match random.below(4) {
                    0 => bytes[at] = random.next().to_le_bytes()[0],
                    1 => bytes[at..at + 2].copy_from_slice(&value.to_le_bytes()[..2]),
                    2 => bytes[at..at + 4].copy_from_slice(&value.to_le_bytes()),
                    _ => bytes.truncate(at.max(1)),
                }
            }
            let Ok(archive) = ZipArchive::read(&bytes, LIMITS) else {
                continue;
            };
            read += 1;
            for entry in archive.entries() {
                assert!(check_name(entry.name.as_bytes()).is_ok(), "{}", entry.name);
                let mut out = Vec::new();
                let unpacked = archive.unpack(entry, &mut out);
                let out_len = u64::try_from(out.len()).unwrap();
                if unpacked.is_ok() {
                    assert_eq!(out_len, entry.size, "{}", entry.name);
                } else {
                    assert!(out_len <= entry.size, "{}", entry.name);
                }
            }
        }
        assert!(read > 0, "some damage leaves the archive readable");
    }

    #[test]
    fn a_cut_archive_is_damaged() {
        let bytes = zip(&[Item::file("a.dll", b"abc")]);

        for len in [0, 10, bytes.len() - 1] {
            let error = ZipArchive::read(bytes.get(..len).unwrap(), LIMITS).unwrap_err();
            assert!(matches!(error, ZipError::Damaged(_)), "{len}: {error}");
        }
    }
}
