
use crate::fs::{FileSystem, ROOT};
use alloc::string::String;

const BLOCK: usize = 512;

#[derive(Default)]
pub struct Summary {
    pub files: usize,
    pub dirs: usize,
    pub bytes: usize,
    /// entries that couldn't be added (e.g. names with spaces)
    pub skipped: usize,
}

/// Copy every directory and file in the tar `archive` into `fs`.
pub fn unpack(fs: &mut FileSystem, archive: &[u8]) -> Result<Summary, &'static str> {
    let mut summary = Summary::default();
    let mut offset = 0;
    let mut reached_end = false;

    while offset + BLOCK <= archive.len() {
        let header = &archive[offset..offset + BLOCK];
        if header.iter().all(|&b| b == 0) {
            reached_end = true; // an empty block marks the end of the archive
            break;
        }
        if &header[257..262] != b"ustar" {
            return Err("the initrd is not a tar (ustar) archive");
        }
        let size = parse_octal(&header[124..136]).ok_or("bad size in a tar header")?;
        let data_start = offset + BLOCK;
        let data_end = data_start + size;
        if data_end > archive.len() {
            return Err("the initrd is cut off");
        }

        let path = full_path(header).ok_or("bad file name in a tar header")?;
        // tar stores "./sysapps/hostname" and "sysapps/" -> "sysapps/hostname" and "etc"
        let path = path.trim_start_matches("./").trim_matches('/');

        if !path.is_empty() {
            let added = match header[156] {
                b'5' => fs.create_dir_all(ROOT, path).map(|_| summary.dirs += 1),
                b'0' | 0 => {
                    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                    fs.create_dir_all(ROOT, parent)
                        .and_then(|_| fs.write_file(ROOT, path, archive[data_start..data_end].to_vec()))
                        .map(|_| {
                            summary.files += 1;
                            summary.bytes += size;
                        })
                }
                _ => Ok(()), // links, devices ...: not supported yet, ignore
            };
            if added.is_err() {
                summary.skipped += 1;
            }
        }

        // next header: after the data, rounded up to a whole block
        offset = data_start + size.next_multiple_of(BLOCK);
    }
    if !reached_end {
        return Err("the initrd is cut off (no end marker)");
    }
    Ok(summary)
}

/// "prefix/name", or just "name" when there is no prefix.
fn full_path(header: &[u8]) -> Option<String> {
    let name = c_string(&header[0..100])?;
    let prefix = c_string(&header[345..500])?;
    let mut path = String::new();
    if !prefix.is_empty() {
        path.push_str(prefix);
        path.push('/');
    }
    path.push_str(name);
    Some(path)
}

/// A text field that ends at the first 0 byte.
fn c_string(field: &[u8]) -> Option<&str> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).ok()
}

/// Tar writes numbers in octal ASCII, e.g. "00000001750\0" = 1000.
fn parse_octal(field: &[u8]) -> Option<usize> {
    let mut value: usize = 0;
    for &b in field.iter().skip_while(|&&b| b == b' ') {
        match b {
            b'0'..=b'7' => value = value.checked_mul(8)?.checked_add((b - b'0') as usize)?,
            0 | b' ' => break,
            _ => return None,
        }
    }
    Some(value)
}
