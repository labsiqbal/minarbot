//! The backup file: one tar archive written and read as a stream.
//!
//! Entries come in a fixed order: the manifest, the sealed keys, the database,
//! the agent folders and last a trailer. The trailer holds a SHA-256 over every
//! earlier entry (name, kind, size and content), so a restore knows the file is
//! whole and unchanged before it publishes anything. `docs/backup.md` describes
//! the layout.

use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub const MANIFEST: &str = "minarbot-backup.json";
pub const KEYS: &str = "keys.json";
pub const DATABASE: &str = "database.sqlite";
pub const TRAILER: &str = "minarbot-backup-end.json";
pub const FORMAT: &str = "minarbot-workspace";
/// Backup format version 1 is the bare SQLite file earlier releases wrote.
pub const VERSION: i64 = 2;
/// The size of the manifest, the keys and the trailer has a ceiling.
pub const SMALL_ENTRY: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File,
    Directory,
    Link,
}

impl Kind {
    fn tag(self) -> u8 {
        match self {
            Kind::File => b'f',
            Kind::Directory => b'd',
            Kind::Link => b'l',
        }
    }
}

#[derive(Default)]
pub struct Digests {
    hash: Sha256,
    entries: u64,
}

impl Digests {
    fn begin(&mut self, name: &str, kind: Kind, size: u64, link: &[u8]) {
        self.entries += 1;
        self.hash.update(name.as_bytes());
        self.hash.update([0, kind.tag()]);
        self.hash.update(size.to_be_bytes());
        self.hash.update((link.len() as u64).to_be_bytes());
        self.hash.update(link);
    }

    fn trailer(&self) -> Vec<u8> {
        serde_json::json!({"entries": self.entries, "sha256": hex(&self.hash.clone().finalize())})
            .to_string()
            .into_bytes()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Hashing<'a, R> {
    inner: R,
    hash: &'a mut Sha256,
    read: u64,
}

impl<R: Read> Read for Hashing<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.hash.update(&buffer[..count]);
        self.read += count as u64;
        Ok(count)
    }
}

pub struct Writer<W: Write> {
    builder: tar::Builder<W>,
    digests: Digests,
}

fn header(kind: tar::EntryType, mode: u32, size: u64, mtime: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode & 0o777);
    header.set_size(size);
    header.set_mtime(mtime);
    header.set_uid(0);
    header.set_gid(0);
    header
}

impl<W: Write> Writer<W> {
    pub fn new(output: W) -> Self {
        let mut builder = tar::Builder::new(output);
        builder.mode(tar::HeaderMode::Deterministic);
        Self {
            builder,
            digests: Digests::default(),
        }
    }

    /// Writes `size` bytes of `content` as `name`. A source that ends early (a
    /// file that shrank while it was read) fails the backup instead of padding it.
    pub fn file(
        &mut self,
        name: &str,
        mode: u32,
        mtime: u64,
        size: u64,
        content: impl Read,
    ) -> io::Result<()> {
        self.digests.begin(name, Kind::File, size, b"");
        let mut reader = Hashing {
            inner: content.take(size),
            hash: &mut self.digests.hash,
            read: 0,
        };
        let mut head = header(tar::EntryType::Regular, mode, size, mtime);
        self.builder.append_data(&mut head, name, &mut reader)?;
        if reader.read != size {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{name} changed while the backup was taken. Take the backup again."),
            ));
        }
        Ok(())
    }

    pub fn bytes(&mut self, name: &str, content: &[u8]) -> io::Result<()> {
        self.file(name, 0o600, 0, content.len() as u64, content)
    }

    pub fn directory(&mut self, name: &str, mode: u32, mtime: u64) -> io::Result<()> {
        self.digests.begin(name, Kind::Directory, 0, b"");
        let mut head = header(tar::EntryType::Directory, mode, 0, mtime);
        self.builder.append_data(&mut head, name, io::empty())
    }

    pub fn link(&mut self, name: &str, target: &[u8], mtime: u64) -> io::Result<()> {
        self.digests.begin(name, Kind::Link, 0, target);
        let mut head = header(tar::EntryType::Symlink, 0o777, 0, mtime);
        let target = std::ffi::OsStr::from_bytes(target);
        self.builder.append_link(&mut head, name, target)
    }

    /// Writes the trailer and the end-of-archive marker.
    pub fn finish(mut self) -> io::Result<W> {
        let trailer = self.digests.trailer();
        let mut head = header(tar::EntryType::Regular, 0o600, trailer.len() as u64, 0);
        self.builder
            .append_data(&mut head, TRAILER, trailer.as_slice())?;
        self.builder.into_inner()
    }
}

use std::os::unix::ffi::OsStrExt;

/// One entry as a restore sees it. Whatever is left unread when it is dropped
/// is still read, so the checksum always covers the whole entry.
pub struct Entry<'w, 'a, R: Read> {
    pub name: String,
    pub kind: Kind,
    pub mode: u32,
    pub size: u64,
    pub link: Vec<u8>,
    content: tar::Entry<'a, R>,
    hash: &'w mut Sha256,
}

impl<R: Read> Read for Entry<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.content.read(buffer)?;
        self.hash.update(&buffer[..count]);
        Ok(count)
    }
}

impl<R: Read> Drop for Entry<'_, '_, R> {
    fn drop(&mut self) {
        let _ = io::copy(self, &mut io::sink());
    }
}

impl<R: Read> Entry<'_, '_, R> {
    pub fn small(&mut self) -> io::Result<Vec<u8>> {
        if self.size > SMALL_ENTRY {
            return Err(invalid());
        }
        let mut bytes = Vec::with_capacity(self.size as usize);
        self.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

pub fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "This backup file is damaged or incomplete.",
    )
}

/// Reads an archive entry by entry and checks the trailer at the end.
pub struct Reader<R: Read> {
    archive: tar::Archive<R>,
}

pub struct Walk<'a, R: Read> {
    entries: tar::Entries<'a, R>,
    hash: Sha256,
    count: u64,
}

impl<R: Read> Reader<R> {
    pub fn new(input: R) -> Self {
        Self {
            archive: tar::Archive::new(input),
        }
    }

    pub fn walk(&mut self) -> io::Result<Walk<'_, R>> {
        Ok(Walk {
            entries: self.archive.entries().map_err(|_| invalid())?,
            hash: Sha256::new(),
            count: 0,
        })
    }
}

impl<'a, R: Read> Walk<'a, R> {
    /// The next entry, or `None` once the trailer has been read and its
    /// checksum matches everything before it.
    pub fn next(&mut self) -> io::Result<Option<Entry<'_, 'a, R>>> {
        let entry = self
            .entries
            .next()
            .ok_or_else(invalid)?
            .map_err(|_| invalid())?;
        let name = String::from_utf8(entry.path_bytes().into_owned()).map_err(|_| invalid())?;
        let size = entry.size();
        let mode = entry.header().mode().map_err(|_| invalid())?;
        let kind = match entry.header().entry_type() {
            tar::EntryType::Regular => Kind::File,
            tar::EntryType::Directory => Kind::Directory,
            tar::EntryType::Symlink => Kind::Link,
            _ => return Err(invalid()),
        };
        let link = match kind {
            Kind::Link => entry.link_name_bytes().ok_or_else(invalid)?.into_owned(),
            _ => Vec::new(),
        };
        if name == TRAILER {
            if kind != Kind::File || size > SMALL_ENTRY {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            entry.take(SMALL_ENTRY).read_to_end(&mut bytes)?;
            let trailer: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            let digest = hex(&self.hash.clone().finalize());
            if trailer["entries"] != self.count || trailer["sha256"] != digest.as_str() {
                return Err(invalid());
            }
            if self.entries.next().is_some() {
                return Err(invalid());
            }
            return Ok(None);
        }
        self.count += 1;
        self.hash.update(name.as_bytes());
        self.hash.update([0, kind.tag()]);
        self.hash.update(size.to_be_bytes());
        self.hash.update((link.len() as u64).to_be_bytes());
        self.hash.update(&link);
        Ok(Some(Entry {
            name,
            kind,
            mode,
            size,
            link,
            content: entry,
            hash: &mut self.hash,
        }))
    }
}
