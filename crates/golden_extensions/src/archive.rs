use std::{borrow::Borrow, collections::BTreeMap, fmt, ops::Range, str::FromStr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ContractResult, InvalidIdentity, package::invalid_package};

pub(crate) const MANIFEST_PATH: &str = "manifest.json";
const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const END_BYTES: usize = 22;
const ZIP_VERSION: u16 = 20;
const UNIX_ZIP_VERSION: u16 = 0x0314;
const UTF8: u16 = 1 << 11;
const DOS_DATE: u16 = 0x21;
const REGULAR_FILE: u32 = 0o100644 << 16;

/// Host-owned ceilings for stored ZIP packages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveLimits {
    pub max_files: u16,
    pub max_payload_bytes: u32,
    pub max_manifest_bytes: u32,
    pub max_archive_bytes: u32,
}

impl ArchiveLimits {
    pub const MAXIMUM: Self = Self {
        max_files: 512,
        max_payload_bytes: 32 * 1024 * 1024,
        max_manifest_bytes: 1024 * 1024,
        max_archive_bytes: 36 * 1024 * 1024,
    };

    pub(crate) fn check(self) -> ContractResult<()> {
        let max = Self::MAXIMUM;
        if self.max_files == 0
            || self.max_files > max.max_files
            || self.max_payload_bytes > max.max_payload_bytes
            || self.max_manifest_bytes == 0
            || self.max_manifest_bytes > max.max_manifest_bytes
            || self.max_archive_bytes == 0
            || self.max_archive_bytes > max.max_archive_bytes
        {
            return Err(invalid_package(
                "/archiveLimits",
                "archive limits exceed the supported profile",
            ));
        }
        Ok(())
    }

    pub(crate) fn check_archive(self, size: usize) -> ContractResult<()> {
        self.check()?;
        if size > self.max_archive_bytes as usize {
            return Err(invalid_package("/archive", "archive exceeds its byte limit"));
        }
        Ok(())
    }
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self::MAXIMUM
    }
}

/// Relative file names in the package's portable ASCII path profile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct PackagePath(String);

impl PackagePath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for PackagePath {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for PackagePath {
    type Err = InvalidIdentity;

    fn from_str(path: &str) -> Result<Self, Self::Err> {
        if path.len() > 240 || !path.split('/').all(portable_component) {
            return Err(InvalidIdentity("expected a normalized, portable relative package path"));
        }
        Ok(Self(path.into()))
    }
}

impl TryFrom<String> for PackagePath {
    type Error = InvalidIdentity;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        path.parse()
    }
}

impl From<PackagePath> for String {
    fn from(path: PackagePath) -> Self {
        path.0
    }
}

impl fmt::Display for PackagePath {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

fn portable_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with('.')
        || part.len() > 80
        || !part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or_default().to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") {
        return false;
    }
    !matches!(
        stem.as_bytes(),
        [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
    )
}

pub(crate) fn validate_paths<'a>(paths: impl IntoIterator<Item = &'a PackagePath>) -> ContractResult<()> {
    let mut names = BTreeMap::new();
    for path in paths {
        let full = path.as_str();
        let directories = full.match_indices('/').map(|(index, _)| (&full[..index], false));
        for (prefix, file) in directories.chain([(full, true)]) {
            match names.entry(prefix.to_ascii_lowercase()) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert((prefix, file));
                }
                std::collections::btree_map::Entry::Occupied(slot) if slot.get() == &(prefix, false) && !file => {}
                std::collections::btree_map::Entry::Occupied(_) => {
                    return Err(invalid_package("/files", format!("ambiguous file or directory {full}")));
                }
            }
        }
    }
    Ok(())
}

struct Budget {
    limits: ArchiveLimits,
    files: usize,
    payload: usize,
}

impl Budget {
    fn new(limits: ArchiveLimits) -> Self {
        Self {
            limits,
            files: 0,
            payload: 0,
        }
    }

    fn charge(&mut self, path: &PackagePath, bytes: usize) -> ContractResult<()> {
        self.files += 1;
        if self.files > self.limits.max_files as usize {
            return Err(invalid_package(
                "/files",
                "archive exceeds its regular file count limit",
            ));
        }
        if path.as_str() == MANIFEST_PATH {
            if bytes > self.limits.max_manifest_bytes as usize {
                return Err(invalid_package("/manifest", "manifest exceeds its byte limit"));
            }
        } else {
            self.payload = self
                .payload
                .checked_add(bytes)
                .filter(|sum| *sum <= self.limits.max_payload_bytes as usize)
                .ok_or_else(|| invalid_package("/files", "archive exceeds its payload byte limit"))?;
        }
        Ok(())
    }
}

pub(crate) fn write(entries: &BTreeMap<PackagePath, &[u8]>, limits: ArchiveLimits) -> ContractResult<Vec<u8>> {
    limits.check()?;
    if entries.len() > limits.max_files as usize {
        return Err(invalid_package(
            "/files",
            "archive exceeds its regular file count limit",
        ));
    }
    validate_paths(entries.keys())?;
    let mut budget = Budget::new(limits);
    let mut size = END_BYTES;
    for (path, data) in entries {
        budget.charge(path, data.len())?;
        size += 30 + 46 + path.as_str().len() * 2 + data.len();
    }
    limits.check_archive(size)?;

    let mut out = Vec::with_capacity(size);
    let mut directory = Vec::new();
    for (path, data) in entries {
        let offset = out.len() as u32;
        let name = path.as_str().as_bytes();
        let file = EntryHeader {
            crc: crc32fast::hash(data),
            bytes: data.len() as u32,
            name_bytes: name.len() as u16,
        };

        put32(&mut out, LOCAL);
        file.write(&mut out);
        put16(&mut out, 0); // extra length
        out.extend_from_slice(name);
        out.extend_from_slice(data);

        put32(&mut directory, CENTRAL);
        put16(&mut directory, UNIX_ZIP_VERSION);
        file.write(&mut directory);
        directory.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attributes
        put32(&mut directory, REGULAR_FILE);
        put32(&mut directory, offset);
        directory.extend_from_slice(name);
    }
    let offset = out.len() as u32;
    out.extend_from_slice(&directory);
    put32(&mut out, END);
    put32(&mut out, 0); // disk numbers
    put16(&mut out, entries.len() as u16);
    put16(&mut out, entries.len() as u16);
    put32(&mut out, directory.len() as u32);
    put32(&mut out, offset);
    put16(&mut out, 0); // archive comment
    Ok(out)
}

pub(crate) fn read(bytes: &[u8], limits: ArchiveLimits) -> ContractResult<BTreeMap<PackagePath, Range<usize>>> {
    limits.check_archive(bytes.len())?;
    let end_offset = bytes.len().checked_sub(END_BYTES).ok_or_else(malformed)?;
    let mut end = Reader::new(&bytes[end_offset..]);
    if end.u32()? != END || end.u32()? != 0 {
        return Err(malformed());
    }
    let count = end.u16()?;
    if count == 0 || count > limits.max_files || count != end.u16()? {
        return Err(invalid_package("/files", "invalid ZIP regular file count"));
    }
    let size = end.u32()? as usize;
    let offset = end.u32()? as usize;
    if offset.checked_add(size) != Some(end_offset) || end.u16()? != 0 {
        return Err(malformed());
    }

    let mut local = Reader::new(&bytes[..offset]);
    let mut central = Reader::new(&bytes[offset..end_offset]);
    let mut entries = BTreeMap::new();
    let mut budget = Budget::new(limits);
    for _ in 0..count {
        if central.u32()? != CENTRAL || central.u16()? != UNIX_ZIP_VERSION {
            return Err(malformed());
        }
        let file = EntryHeader::read(&mut central)?;
        if central.take(8)? != [0; 8] || central.u32()? != REGULAR_FILE || central.u32()? as usize != local.position {
            return Err(invalid_package(
                "/files",
                "ZIP directory must index contiguous, stored regular files",
            ));
        }
        let name = central.take(file.name_bytes as usize)?;
        let path: PackagePath = std::str::from_utf8(name)
            .map_err(|_| malformed())?
            .parse()
            .map_err(|error: InvalidIdentity| invalid_package("/files", error.to_string()))?;
        if entries.last_key_value().is_some_and(|(previous, _)| previous >= &path) {
            return Err(invalid_package(
                "/files",
                "ZIP entries must have unique paths in lexical order",
            ));
        }
        budget.charge(&path, file.bytes as usize)?;

        if local.u32()? != LOCAL
            || EntryHeader::read(&mut local)? != file
            || local.u16()? != 0
            || local.take(name.len())? != name
        {
            return Err(invalid_package(
                "/files",
                format!("inconsistent ZIP headers for {path}"),
            ));
        }
        let start = local.position;
        let data = local.take(file.bytes as usize)?;
        if crc32fast::hash(data) != file.crc {
            return Err(invalid_package("/files", format!("ZIP checksum mismatch for {path}")));
        }
        entries.insert(path, start..local.position);
    }
    if !local.finished() || !central.finished() {
        return Err(malformed());
    }
    validate_paths(entries.keys())?;
    Ok(entries)
}

#[derive(PartialEq, Eq)]
struct EntryHeader {
    crc: u32,
    bytes: u32,
    name_bytes: u16,
}

impl EntryHeader {
    fn write(&self, out: &mut Vec<u8>) {
        for word in [ZIP_VERSION, UTF8, 0, 0, DOS_DATE] {
            put16(out, word);
        }
        for word in [self.crc, self.bytes, self.bytes] {
            put32(out, word);
        }
        put16(out, self.name_bytes);
    }

    fn read(reader: &mut Reader<'_>) -> ContractResult<Self> {
        for expected in [ZIP_VERSION, UTF8, 0, 0, DOS_DATE] {
            if reader.u16()? != expected {
                return Err(invalid_package(
                    "/files",
                    "ZIP requires stored UTF-8 files with fixed metadata",
                ));
            }
        }
        let crc = reader.u32()?;
        let bytes = reader.u32()?;
        if reader.u32()? != bytes {
            return Err(malformed());
        }
        Ok(Self {
            crc,
            bytes,
            name_bytes: reader.u16()?,
        })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn take(&mut self, count: usize) -> ContractResult<&'a [u8]> {
        let end = self.position.checked_add(count).ok_or_else(malformed)?;
        let output = self.bytes.get(self.position..end).ok_or_else(malformed)?;
        self.position = end;
        Ok(output)
    }

    fn u16(&mut self) -> ContractResult<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("two bytes")))
    }

    fn u32(&mut self) -> ContractResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four bytes")))
    }

    fn finished(&self) -> bool {
        self.position == self.bytes.len()
    }
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn malformed() -> Box<crate::Diagnostic> {
    invalid_package("/archive", "malformed stored ZIP structure")
}
