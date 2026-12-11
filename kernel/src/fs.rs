//! The filesystem: a tree of directories and files kept in memory,
//! organised the Unix way with an *inode table*.
//!
//! Every file and every directory is an inode, known by its number (its
//! position in `FileSystem::inodes`). A directory doesn't contain its
//! children; it only maps names to inode numbers. Each directory also has
//! the entries "." (itself) and ".." (its parent), which is what makes
//! `cd ..` work.
//!
//!   inode 0  Dir { ".": 0, "..": 0, "home": 1, "tmp": 2 }   ← /
//!   inode 1  Dir { ".": 1, "..": 0, "jack": 3 }             ← /home
//!   inode 2  Dir { ".": 2, "..": 0 }                        ← /tmp
//!   inode 3  Dir { ".": 3, "..": 1, "notes.txt": 4 }        ← /home/jack
//!   inode 4  File { data: "hello" }                         ← /home/jack/notes.txt
//!
//! Everything lives in RAM (on the heap), so it is gone after a reboot.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// An inode's number: its index in the inode table.
pub type InodeId = usize;

/// The root directory "/" is always inode 0.
pub const ROOT: InodeId = 0;

pub const MAX_NAME_LEN: usize = 255;

pub enum Inode {
    File { data: Vec<u8> },
    /// name -> inode number, sorted by name (that's what BTreeMap does)
    Dir { entries: BTreeMap<String, InodeId> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    NotADirectory,
    IsADirectory,
    AlreadyExists,
    InvalidName,
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            FsError::NotFound => "No such file or directory",
            FsError::NotADirectory => "Not a directory",
            FsError::IsADirectory => "Is a directory",
            FsError::AlreadyExists => "Already exists",
            FsError::InvalidName => "Invalid name",
        })
    }
}

pub struct FileSystem {
    inodes: Vec<Inode>,
}

impl FileSystem {
    /// A filesystem containing only the root directory.
    pub fn new() -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(".".to_string(), ROOT);
        entries.insert("..".to_string(), ROOT); // the root is its own parent
        FileSystem {
            inodes: vec![Inode::Dir { entries }],
        }
    }

    pub fn inode(&self, id: InodeId) -> &Inode {
        &self.inodes[id]
    }

    pub fn is_dir(&self, id: InodeId) -> bool {
        matches!(self.inodes[id], Inode::Dir { .. })
    }

    fn entries(&self, dir: InodeId) -> Result<&BTreeMap<String, InodeId>, FsError> {
        match &self.inodes[dir] {
            Inode::Dir { entries } => Ok(entries),
            Inode::File { .. } => Err(FsError::NotADirectory),
        }
    }

    fn entries_mut(&mut self, dir: InodeId) -> Result<&mut BTreeMap<String, InodeId>, FsError> {
        match &mut self.inodes[dir] {
            Inode::Dir { entries } => Ok(entries),
            Inode::File { .. } => Err(FsError::NotADirectory),
        }
    }

    /// Find one name inside a directory.
    pub fn lookup(&self, dir: InodeId, name: &str) -> Result<InodeId, FsError> {
        self.entries(dir)?.get(name).copied().ok_or(FsError::NotFound)
    }

    /// Turn a path into an inode number. Paths starting with "/" start at
    /// the root, all others at `cwd` (the current directory). "." and ".."
    /// need no special code: they are ordinary directory entries.
    pub fn resolve(&self, cwd: InodeId, path: &str) -> Result<InodeId, FsError> {
        let mut current = if path.starts_with('/') { ROOT } else { cwd };
        for name in path.split('/').filter(|name| !name.is_empty()) {
            current = self.lookup(current, name)?;
        }
        Ok(current)
    }

    /// Make a new directory. `path` may include parent directories
    /// ("docs/old"), but those must exist already.
    pub fn create_dir(&mut self, cwd: InodeId, path: &str) -> Result<InodeId, FsError> {
        let (parent, name) = self.prepare_new(cwd, path)?;
        let id = self.inodes.len();
        let mut entries = BTreeMap::new();
        entries.insert(".".to_string(), id);
        entries.insert("..".to_string(), parent);
        self.inodes.push(Inode::Dir { entries });
        self.entries_mut(parent)?.insert(name, id);
        Ok(id)
    }

    /// Make a new file containing `data`.
    pub fn create_file(&mut self, cwd: InodeId, path: &str, data: Vec<u8>) -> Result<InodeId, FsError> {
        let (parent, name) = self.prepare_new(cwd, path)?;
        let id = self.inodes.len();
        self.inodes.push(Inode::File { data });
        self.entries_mut(parent)?.insert(name, id);
        Ok(id)
    }

    /// Like `mkdir -p`: make the directory and any missing parents.
    /// Directories that already exist are fine.
    pub fn create_dir_all(&mut self, cwd: InodeId, path: &str) -> Result<InodeId, FsError> {
        let mut current = if path.starts_with('/') { ROOT } else { cwd };
        for name in path.split('/').filter(|name| !name.is_empty()) {
            current = match self.lookup(current, name) {
                Ok(id) if self.is_dir(id) => id,
                Ok(_) => return Err(FsError::NotADirectory),
                Err(FsError::NotFound) => self.create_dir(current, name)?,
                Err(error) => return Err(error),
            };
        }
        Ok(current)
    }

    // ---- Reading and changing files ------------------------------------
    // These are the building blocks for a text editor (or anything else
    // that changes files): read the contents, then write them back.

    /// The contents of a file.
    pub fn read_file(&self, cwd: InodeId, path: &str) -> Result<&[u8], FsError> {
        match self.inode(self.resolve(cwd, path)?) {
            Inode::File { data } => Ok(data),
            Inode::Dir { .. } => Err(FsError::IsADirectory),
        }
    }

    /// Replace a file's contents, or create the file if it doesn't exist
    /// yet. An editor's "save" is exactly this.
    pub fn write_file(&mut self, cwd: InodeId, path: &str, data: Vec<u8>) -> Result<InodeId, FsError> {
        match self.resolve(cwd, path) {
            Ok(id) => match &mut self.inodes[id] {
                Inode::File { data: old } => {
                    *old = data;
                    Ok(id)
                }
                Inode::Dir { .. } => Err(FsError::IsADirectory),
            },
            Err(FsError::NotFound) => self.create_file(cwd, path, data),
            Err(error) => Err(error),
        }
    }

    /// Add bytes to the end of a file, or create it if it doesn't exist yet.
    #[allow(dead_code)]
    pub fn append_file(&mut self, cwd: InodeId, path: &str, more: &[u8]) -> Result<InodeId, FsError> {
        match self.resolve(cwd, path) {
            Ok(id) => match &mut self.inodes[id] {
                Inode::File { data } => {
                    data.extend_from_slice(more);
                    Ok(id)
                }
                Inode::Dir { .. } => Err(FsError::IsADirectory),
            },
            Err(FsError::NotFound) => self.create_file(cwd, path, more.to_vec()),
            Err(error) => Err(error),
        }
    }

    /// Checks shared by create_dir and create_file. Returns the parent
    /// directory and the new name.
    fn prepare_new(&self, cwd: InodeId, path: &str) -> Result<(InodeId, String), FsError> {
        let (parent_path, name) = split_path(path);
        check_name(name)?;
        let parent = self.resolve(cwd, parent_path)?;
        if self.entries(parent)?.contains_key(name) {
            return Err(FsError::AlreadyExists);
        }
        Ok((parent, name.to_string()))
    }

    /// The entries of a directory, sorted by name, without "." and "..".
    pub fn list(&self, dir: InodeId) -> Result<impl Iterator<Item = (&str, InodeId)>, FsError> {
        Ok(self
            .entries(dir)?
            .iter()
            .filter(|(name, _)| *name != "." && *name != "..")
            .map(|(name, id)| (name.as_str(), *id)))
    }

    /// The full path of a directory, found by following ".." up to the root
    /// and looking up each directory's name in its parent.
    pub fn path_of(&self, dir: InodeId) -> String {
        let mut names = Vec::new();
        let mut current = dir;
        while current != ROOT {
            let Ok(parent) = self.lookup(current, "..") else { break };
            let Some(name) = self.list(parent).ok().and_then(|mut entries| {
                entries.find(|(_, id)| *id == current).map(|(name, _)| name)
            }) else {
                break;
            };
            names.push(name);
            current = parent;
        }

        if names.is_empty() {
            return "/".to_string();
        }
        let mut path = String::new();
        for name in names.iter().rev() {
            path.push('/');
            path.push_str(name);
        }
        path
    }
}

/// Split a path into the directory part and the last name:
/// "a/b/c" -> ("a/b", "c"), "/c" -> ("/", "c"), "c" -> (".", "c").
fn split_path(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    match path.rfind('/') {
        Some(0) => ("/", &path[1..]),
        Some(i) => (&path[..i], &path[i + 1..]),
        None => (".", path),
    }
}

/// A name may not be empty, "." or "..", contain "/", or be very long.
/// For now we also only allow printable ASCII.
fn check_name(name: &str) -> Result<(), FsError> {
    let ok = !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= MAX_NAME_LEN
        && name.bytes().all(|b| b.is_ascii_graphic() && b != b'/');
    if ok { Ok(()) } else { Err(FsError::InvalidName) }
}
