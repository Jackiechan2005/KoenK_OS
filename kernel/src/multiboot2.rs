//! Reading the boot information that GRUB passes to the kernel (Multiboot2).
//!
//! Layout in memory:
//!
//!   [total_size: u32][reserved: u32]
//!   [tag][tag][tag]...[end tag]
//!
//! Every tag starts with [type: u32][size: u32] and begins on an 8-byte
//! boundary. A tag with type 0 marks the end of the list.
//!
//! Note: this memory belongs to GRUB's data. Once the kernel starts handing
//! out memory itself, it must not hand out the pages this sits in.

use core::ffi::{CStr, c_char};

const TAG_END: u32 = 0;
const TAG_COMMAND_LINE: u32 = 1;
const TAG_MODULE: u32 = 3;
const TAG_MEMORY_MAP: u32 = 6;

pub struct BootInfo {
    start: usize,
    end: usize,
}

struct Tag {
    kind: u32,
    size: usize,
    addr: usize,
}

impl BootInfo {
    /// # Safety
    /// `addr` must point to a valid Multiboot2 information structure.
    pub unsafe fn new(addr: usize) -> Self {
        let total_size = unsafe { (addr as *const u32).read() } as usize;
        BootInfo {
            start: addr,
            end: addr + total_size,
        }
    }

    fn tags(&self) -> TagIter {
        TagIter {
            current: self.start + 8, // skip total_size and reserved
            end: self.end,
        }
    }

    fn find(&self, kind: u32) -> Option<Tag> {
        self.tags().find(|tag| tag.kind == kind)
    }

    /// Text tags hold a C string (bytes ending in 0) right after the 8-byte tag header.
    fn string_tag(&self, kind: u32) -> Option<&'static str> {
        let tag = self.find(kind)?;
        // SAFETY: the Multiboot2 spec says these tags hold a 0-terminated string.
        let cstr = unsafe { CStr::from_ptr((tag.addr + 8) as *const c_char) };
        cstr.to_str().ok()
    }

    pub fn command_line(&self) -> Option<&'static str> {
        self.string_tag(TAG_COMMAND_LINE)
    }

    /// Find a file that GRUB loaded into memory for us with a
    /// `module2 <path> <name>` line in grub.cfg, by its <name>.
    pub fn module(&self, name: &str) -> Option<Module> {
        // module tag: [type][size][mod_start: u32][mod_end: u32][name, 0-terminated]
        self.tags().filter(|tag| tag.kind == TAG_MODULE).find_map(|tag| {
            // SAFETY: the Multiboot2 spec defines this layout for module tags.
            let (start, end, tag_name) = unsafe {
                let fields = (tag.addr + 8) as *const u32;
                let tag_name = CStr::from_ptr((tag.addr + 16) as *const c_char);
                (fields.read() as usize, fields.add(1).read() as usize, tag_name.to_str().ok()?)
            };
            (tag_name == name).then_some(Module { start, end })
        })
    }

    /// The physical memory map: which address ranges are RAM we may use.
    pub fn memory_map(&self) -> Option<MemoryMapIter> {
        let tag = self.find(TAG_MEMORY_MAP)?;
        // memory map tag: [type][size][entry_size: u32][entry_version: u32][entries...]
        let entry_size = unsafe { ((tag.addr + 8) as *const u32).read() } as usize;
        Some(MemoryMapIter {
            current: tag.addr + 16,
            end: tag.addr + tag.size,
            entry_size,
        })
    }
}

struct TagIter {
    current: usize,
    end: usize,
}

impl Iterator for TagIter {
    type Item = Tag;

    fn next(&mut self) -> Option<Tag> {
        if self.current + 8 > self.end {
            return None;
        }
        // SAFETY: we are still inside the structure GRUB gave us.
        let (kind, size) = unsafe {
            let header = self.current as *const u32;
            (header.read(), header.add(1).read() as usize)
        };
        if kind == TAG_END || size < 8 {
            return None;
        }
        let tag = Tag {
            kind,
            size,
            addr: self.current,
        };
        self.current = (self.current + size + 7) & !7; // next tag starts 8-byte aligned
        Some(tag)
    }
}

/// A file GRUB loaded into memory (see `BootInfo::module`).
#[derive(Clone, Copy)]
pub struct Module {
    /// physical address of the first byte
    pub start: usize,
    /// physical address just after the last byte
    pub end: usize,
}

impl Module {
    /// The file's contents.
    ///
    /// Only safe to use while that memory is identity-mapped (boot.s maps the
    /// first 1 GiB) and nothing else has been written over it.
    pub fn bytes(&self) -> &'static [u8] {
        // SAFETY: GRUB loaded the module at [start, end); see the note above.
        unsafe { core::slice::from_raw_parts(self.start as *const u8, self.end - self.start) }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct MemoryRegion {
    pub base: u64,
    pub length: u64,
    pub kind: u32,
    _reserved: u32,
}

impl MemoryRegion {
    pub fn is_usable(&self) -> bool {
        self.kind == 1
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            1 => "usable",
            2 => "reserved",
            3 => "ACPI reclaimable",
            4 => "ACPI NVS",
            5 => "bad RAM",
            _ => "unknown",
        }
    }
}

pub struct MemoryMapIter {
    current: usize,
    end: usize,
    entry_size: usize,
}

impl Iterator for MemoryMapIter {
    type Item = MemoryRegion;

    fn next(&mut self) -> Option<MemoryRegion> {
        if self.entry_size == 0 || self.current + self.entry_size > self.end {
            return None;
        }
        let region = unsafe { (self.current as *const MemoryRegion).read_unaligned() };
        self.current += self.entry_size;
        Some(region)
    }
}
