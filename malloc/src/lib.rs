//! mimalloc as the global allocator, through `mi_malloc` / `mi_free`.
//!
//! The `mimalloc` crate (0.1.52) sends every request to `mi_malloc_aligned`. In mimalloc v3
//! that entry point only has a fast path while the size class has a page with a free block
//! at hand; otherwise a size class that is not a power of two over-allocates
//! (`size + align - 1`), which for a size at the top of its class (48, 80, 96, 112, 160 ..
//! bytes) lands in the next class, so the class itself never gets a page and every request of
//! that size takes the slow path again: 305 000 of 1.96 million allocations at 2.5 MB, about
//! 165 instructions each instead of about 20.
//!
//! `mi_malloc` returns blocks aligned to `MI_MAX_ALIGN_SIZE` (16; 8 for a block of 8 bytes),
//! which covers every layout whose alignment is at most 16 and no larger than its size. The
//! rest (over-aligned, or smaller than its alignment) still goes to the aligned entry points.
//! This is the only crate of the port with `unsafe`: the allocator interface requires it.

use libmimalloc_sys as mi;
use std::alloc::{GlobalAlloc, Layout};
use std::ffi::c_void;

/// `MI_MAX_ALIGN_SIZE` (`mimalloc/types.h`).
const MAX_ALIGN: usize = 16;

pub struct Mimalloc;

#[inline(always)]
fn plain(size: usize, align: usize) -> bool {
    align <= MAX_ALIGN && size >= align
}

// SAFETY: every pointer comes from mimalloc with the size asked for and an alignment of at
// least `layout.align()` (see the module comment), and is freed or resized by mimalloc.
unsafe impl GlobalAlloc for Mimalloc {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if plain(layout.size(), layout.align()) {
            mi::mi_malloc(layout.size()) as *mut u8
        } else {
            mi::mi_malloc_aligned(layout.size(), layout.align()) as *mut u8
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if plain(layout.size(), layout.align()) {
            mi::mi_zalloc(layout.size()) as *mut u8
        } else {
            mi::mi_zalloc_aligned(layout.size(), layout.align()) as *mut u8
        }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        mi::mi_free(ptr as *mut c_void);
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if plain(new_size, layout.align()) {
            mi::mi_realloc(ptr as *mut c_void, new_size) as *mut u8
        } else {
            mi::mi_realloc_aligned(ptr as *mut c_void, new_size, layout.align()) as *mut u8
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_of_small_and_large_layouts() {
        for align in [1usize, 2, 4, 8, 16, 32, 64] {
            for size in (1..600).chain([1000, 4096, 70_000]) {
                let layout = Layout::from_size_align(size, align).unwrap();
                let grown = size * 2 + 3;
                unsafe {
                    let p = Mimalloc.alloc(layout);
                    assert_eq!(p as usize % align, 0, "alloc {size} / {align}");
                    p.write_bytes(0xAB, size);
                    let q = Mimalloc.realloc(p, layout, grown);
                    assert_eq!(q as usize % align, 0, "realloc {size} / {align}");
                    assert_eq!(*q, 0xAB);
                    assert_eq!(*q.add(size - 1), 0xAB);
                    Mimalloc.dealloc(q, Layout::from_size_align(grown, align).unwrap());
                    let z = Mimalloc.alloc_zeroed(layout);
                    assert_eq!(z as usize % align, 0, "zeroed {size} / {align}");
                    assert!(std::slice::from_raw_parts(z, size).iter().all(|b| *b == 0));
                    Mimalloc.dealloc(z, layout);
                }
            }
        }
    }
}
