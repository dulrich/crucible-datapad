//! Owned read-only zip reader: EOCD scan, central directory, stored and deflate members
//! (inflate via `miniz_oxide`). Zip64 and encrypted members are refused; CRCs are not checked.
//! Members are read on demand through the file handle opened with the directory, so one [`Zip`]
//! never mixes two files that shared a path (the archive is never held in memory).

use crate::util::{fnv1a, FNV_OFFSET};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Largest inflated member accepted (an XHTML document or one image).
pub const MAX_MEMBER: usize = 16 * 1024 * 1024;
/// Largest central directory read.
const MAX_CD: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
struct Entry {
    method: u16,
    flags: u16,
    csize: u64,
    usize: u64,
    offset: u64,
}

#[derive(Debug)]
pub struct Zip {
    file: File,
    entries: HashMap<String, Entry>,
    digest: u64,
}

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Zip {
    pub fn open(path: &Path) -> Result<Zip, String> {
        let mut f = File::open(path).map_err(|e| format!("open: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let tail_len = len.min(65_557);
        f.seek(SeekFrom::Start(len - tail_len))
            .map_err(|e| e.to_string())?;
        let mut tail = vec![0; tail_len as usize];
        f.read_exact(&mut tail).map_err(|e| e.to_string())?;
        let eocd = (0..tail.len().saturating_sub(21))
            .rev()
            .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
            .ok_or("no end of central directory")?;
        let e = &tail[eocd..];
        let (count, cd_size, cd_off) = (u16le(e, 10), u32le(e, 12), u32le(e, 16));
        if count == 0xffff || cd_size == 0xffff_ffff || cd_off == 0xffff_ffff {
            return Err("zip64 archives are not supported".into());
        }
        if cd_size as usize > MAX_CD || u64::from(cd_off) + u64::from(cd_size) > len {
            return Err("bad central directory".into());
        }
        f.seek(SeekFrom::Start(u64::from(cd_off)))
            .map_err(|e| e.to_string())?;
        let mut cd = vec![0; cd_size as usize];
        f.read_exact(&mut cd).map_err(|e| e.to_string())?;
        let mut entries = HashMap::new();
        let mut digest = FNV_OFFSET;
        let mut i = 0;
        for _ in 0..count {
            if i + 46 > cd.len() || u32le(&cd, i) != 0x0201_4b50 {
                return Err("bad central directory entry".into());
            }
            let (nlen, elen, clen) = (
                usize::from(u16le(&cd, i + 28)),
                usize::from(u16le(&cd, i + 30)),
                usize::from(u16le(&cd, i + 32)),
            );
            let name = cd
                .get(i + 46..i + 46 + nlen)
                .ok_or("bad central directory name")?;
            let ent = Entry {
                flags: u16le(&cd, i + 8),
                method: u16le(&cd, i + 10),
                csize: u64::from(u32le(&cd, i + 20)),
                usize: u64::from(u32le(&cd, i + 24)),
                offset: u64::from(u32le(&cd, i + 42)),
            };
            if ent.csize == 0xffff_ffff || ent.usize == 0xffff_ffff || ent.offset == 0xffff_ffff {
                return Err("zip64 archives are not supported".into());
            }
            digest = fnv1a(digest, &(nlen as u64).to_le_bytes());
            digest = fnv1a(digest, name);
            digest = fnv1a(digest, &cd[i + 16..i + 20]); // CRC-32
            digest = fnv1a(digest, &cd[i + 24..i + 28]); // inflated size
            entries.insert(String::from_utf8_lossy(name).into_owned(), ent);
            i += 46 + nlen + elen + clen;
        }
        Ok(Zip {
            file: f,
            entries,
            digest,
        })
    }

    /// FNV-1a 64 over each member's name (length first), CRC-32 and inflated size, in directory
    /// order: the archive's content without its timestamps.
    pub fn digest(&self) -> u64 {
        self.digest
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// The inflated bytes of member `name` (at most [`MAX_MEMBER`]).
    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let e = self
            .entries
            .get(name)
            .ok_or_else(|| format!("missing member {name}"))?;
        if e.flags & 1 != 0 {
            return Err(format!("encrypted member {name}"));
        }
        if e.usize > MAX_MEMBER as u64 || e.csize > MAX_MEMBER as u64 {
            return Err(format!("member {name} too large"));
        }
        let mut f = &self.file;
        f.seek(SeekFrom::Start(e.offset))
            .map_err(|e| e.to_string())?;
        let mut lh = [0u8; 30];
        f.read_exact(&mut lh).map_err(|e| e.to_string())?;
        if u32le(&lh, 0) != 0x0403_4b50 {
            return Err(format!("bad local header for {name}"));
        }
        let skip = i64::from(u16le(&lh, 26)) + i64::from(u16le(&lh, 28));
        f.seek(SeekFrom::Current(skip)).map_err(|e| e.to_string())?;
        let mut data = vec![0; e.csize as usize];
        f.read_exact(&mut data).map_err(|e| e.to_string())?;
        match e.method {
            0 => Ok(data),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, MAX_MEMBER)
                .map_err(|err| format!("inflate {name}: {err:?}")),
            m => Err(format!("member {name}: unsupported method {m}")),
        }
    }

    /// Member `name` as text (lossy UTF-8, BOM stripped).
    pub fn text(&self, name: &str) -> Result<String, String> {
        let b = self.read(name)?;
        let s = String::from_utf8_lossy(&b);
        Ok(s.strip_prefix('\u{feff}').unwrap_or(&s).to_string())
    }
}
