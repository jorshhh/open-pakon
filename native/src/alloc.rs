//! The library's allocator: blocks of [`BIG`] or more (the pictures, their planes and rows of them) are
//! mapped from the system and unmapped when freed; the rest go to the system allocator.
//!
//! macOS's allocator keeps what it frees for reuse and does not hand it back, not even to
//! `malloc_zone_pressure_relief`: large blocks, and the emptied regions of its small-block zone (a frame's
//! rows, tens of KB each). The app stayed at its highest use for as long as it ran: 4 GB after exporting a roll
//! of 24 MP frames two at a time, ~1 GB of empty small regions after 24 frames once large blocks were mapped.
//! Mapped blocks go back as they are freed, at the cost of the kernel zeroing fresh pages (~60 ms a GB, against
//! seconds of rendering). Mapping from 64 KB kept the row regions; from 16 KB, exporting 24 frames left
//! 0.12 GB instead of 1.33 GB, in the same time.

use std::alloc::{GlobalAlloc, Layout, System};

/// Blocks this size or larger are mapped (a page on Apple silicon).
const BIG: usize = 16 << 10;
/// What a mapping is aligned to at least (a page; 16 KB on Apple silicon).
const PAGE: usize = 4096;

const PROT_READ_WRITE: i32 = 0x1 | 0x2;
const MAP_PRIVATE_ANON: i32 = 0x0002 | 0x1000;

extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
}

pub struct Allocator;

fn mapped(l: &Layout) -> bool {
    l.size() >= BIG && l.align() <= PAGE
}

// SAFETY: mapped blocks are page aligned (at least `l.align()`), zeroed, `l.size()` long, and unmapped with
// the same length; the rest is the system allocator's.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !mapped(&l) {
            return System.alloc(l);
        }
        let p = mmap(std::ptr::null_mut(), l.size(), PROT_READ_WRITE, MAP_PRIVATE_ANON, -1, 0);
        if p as isize == -1 {
            std::ptr::null_mut()
        } else {
            p
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // fresh mappings are zeroed already
        if mapped(&l) {
            self.alloc(l)
        } else {
            System.alloc_zeroed(l)
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if mapped(&l) {
            munmap(p, l.size());
        } else {
            System.dealloc(p, l)
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let to = Layout::from_size_align_unchecked(size, l.align());
        if !mapped(&l) && !mapped(&to) {
            return System.realloc(p, l, size);
        }
        let q = self.alloc(to);
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(size));
            self.dealloc(p, l);
        }
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_keep_their_bytes_across_the_threshold() {
        for size in [16, BIG - 1, BIG, 3 * BIG + 5] {
            unsafe {
                let l = Layout::from_size_align(size, 8).unwrap();
                let p = Allocator.alloc_zeroed(l);
                assert!(std::slice::from_raw_parts(p, size).iter().all(|&b| b == 0), "{size} zeroed");
                p.write_bytes(7, size);
                // grown (big), then shrunk (small for the smaller sizes)
                let (up, down) = (size * 2, size / 2 + 1);
                let q = Allocator.realloc(p, l, up);
                assert!(std::slice::from_raw_parts(q, size).iter().all(|&b| b == 7), "{size} -> {up}");
                let r = Allocator.realloc(q, Layout::from_size_align(up, 8).unwrap(), down);
                assert!(std::slice::from_raw_parts(r, down).iter().all(|&b| b == 7), "{up} -> {down}");
                Allocator.dealloc(r, Layout::from_size_align(down, 8).unwrap());
            }
        }
    }
}
