//! The kernel heap: memory for things whose size is only known while the
//! kernel runs, like `String`, `Vec`, `Box` and `BTreeMap` from Rust's
//! `alloc` library.
//!
//! The heap is a fixed 8 MiB array in `.bss`. A *free list* keeps track of
//! which parts are free: a linked list of free blocks, sorted by address.
//! Each free block stores its size and a pointer to the next free block
//! inside itself, so the list needs no extra memory:
//!
//!   heap: [used][FREE size,next ──┐][used][used][FREE size,next=null]
//!                                 └──────────────►
//!
//! alloc:   walk the list and take the first block that is big enough
//!          ("first fit"); leftover space goes back into the list.
//! dealloc: put the block back in the list at the right spot, merged with
//!          its neighbours if they are free too, so the heap doesn't
//!          crumble into small useless pieces.

use crate::spinlock::SpinLock;
use core::alloc::{GlobalAlloc, Layout};
use core::mem::{align_of, size_of};
use core::ptr;

pub const HEAP_SIZE: usize = 8 * 1024 * 1024;

#[repr(C, align(4096))]
struct HeapSpace([u8; HEAP_SIZE]);

/// The heap memory itself. All zeros, so it lives in .bss and costs nothing
/// in the kernel file.
static mut HEAP_SPACE: HeapSpace = HeapSpace([0; HEAP_SIZE]);

/// Header of a free block, stored at the start of the free memory itself.
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

/// Every block is a multiple of 8 bytes and at least 16 bytes, so a
/// FreeBlock header always fits when the block is given back.
const BLOCK_ALIGN: usize = align_of::<FreeBlock>();
const MIN_BLOCK: usize = size_of::<FreeBlock>();

pub struct FreeList {
    head: *mut FreeBlock,
}

// SAFETY: the list is only ever touched while holding the allocator's lock.
unsafe impl Send for FreeList {}

impl FreeList {
    pub const fn empty() -> Self {
        FreeList {
            head: ptr::null_mut(),
        }
    }

    /// Hand the memory [start, start + size) to the allocator.
    ///
    /// # Safety
    /// The memory must be unused, `start` 8-byte aligned, `size` a multiple of 8.
    pub unsafe fn add_memory(&mut self, start: usize, size: usize) {
        unsafe { self.insert_free(start, size) }
    }

    /// How many bytes a block for `layout` really takes.
    fn block_size(layout: &Layout) -> usize {
        layout.size().max(MIN_BLOCK).next_multiple_of(BLOCK_ALIGN)
    }

    /// Find room for `layout`. Returns null when the heap is full.
    ///
    /// # Safety
    /// The list must only contain memory given with `add_memory`/`dealloc`.
    pub unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let size = Self::block_size(&layout);
        let align = layout.align().max(BLOCK_ALIGN);
        let mut prev: *mut FreeBlock = ptr::null_mut();
        let mut current = self.head;

        unsafe {
            while !current.is_null() {
                let block_start = current as usize;
                let block_end = block_start + (*current).size;
                let next = (*current).next;

                // Where the allocation would start. Any space left in front of
                // it has to be big enough to stay a free block of its own.
                let mut start = block_start.next_multiple_of(align);
                if start != block_start && start - block_start < MIN_BLOCK {
                    start = (block_start + MIN_BLOCK).next_multiple_of(align);
                }
                let end = start + size;
                let left_after = block_end.saturating_sub(end);

                if end <= block_end && (left_after == 0 || left_after >= MIN_BLOCK) {
                    // It fits. Replace this free block by whatever is left
                    // before and after the allocation (the list stays sorted).
                    let mut link = next;
                    if left_after != 0 {
                        link = Self::write_block(end, left_after, link);
                    }
                    if start != block_start {
                        link = Self::write_block(block_start, start - block_start, link);
                    }
                    if prev.is_null() {
                        self.head = link;
                    } else {
                        (*prev).next = link;
                    }
                    return start as *mut u8;
                }

                prev = current;
                current = next;
            }
        }
        ptr::null_mut()
    }

    /// Give a block back.
    ///
    /// # Safety
    /// `ptr` and `layout` must come from an earlier `alloc` call.
    pub unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        unsafe { self.insert_free(ptr as usize, Self::block_size(&layout)) }
    }

    /// Put [addr, addr + size) into the list, sorted by address, merged
    /// with the free blocks right before and after it.
    unsafe fn insert_free(&mut self, addr: usize, size: usize) {
        unsafe {
            let mut prev: *mut FreeBlock = ptr::null_mut();
            let mut current = self.head;
            while !current.is_null() && (current as usize) < addr {
                prev = current;
                current = (*current).next;
            }

            let mut size = size;
            let mut next = current;
            // Is the next free block directly after us? Swallow it.
            if !current.is_null() && addr + size == current as usize {
                size += (*current).size;
                next = (*current).next;
            }
            // Is the previous free block directly before us? Grow it instead.
            if !prev.is_null() && prev as usize + (*prev).size == addr {
                (*prev).size += size;
                (*prev).next = next;
            } else {
                let block = Self::write_block(addr, size, next);
                if prev.is_null() {
                    self.head = block;
                } else {
                    (*prev).next = block;
                }
            }
        }
    }

    unsafe fn write_block(addr: usize, size: usize, next: *mut FreeBlock) -> *mut FreeBlock {
        let block = addr as *mut FreeBlock;
        unsafe { block.write(FreeBlock { size, next }) };
        block
    }

    /// Total free bytes (for statistics).
    pub fn free_bytes(&self) -> usize {
        let mut total = 0;
        let mut current = self.head;
        while !current.is_null() {
            // SAFETY: every pointer in the list points to a valid FreeBlock.
            unsafe {
                total += (*current).size;
                current = (*current).next;
            }
        }
        total
    }
}

/// Connects the free list to Rust: every `Box::new`, `Vec::push`,
/// `String::from` ... in the kernel ends up in `alloc`/`dealloc` below.
pub struct KernelAllocator(SpinLock<FreeList>);

#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator(SpinLock::new(FreeList::empty()));

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.lock().alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { self.0.lock().dealloc(ptr, layout) }
    }
}

/// Give the heap memory to the allocator. Call once, before anything
/// allocates.
pub fn init() {
    let start = &raw mut HEAP_SPACE as usize;
    // SAFETY: HEAP_SPACE is used for nothing else, is 4096-aligned, and
    // HEAP_SIZE is a multiple of 8.
    unsafe { ALLOCATOR.0.lock().add_memory(start, HEAP_SIZE) };
}

/// Free bytes left on the heap.
#[allow(dead_code)]
pub fn free_bytes() -> usize {
    ALLOCATOR.0.lock().free_bytes()
}
