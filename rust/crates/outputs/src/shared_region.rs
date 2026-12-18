//! Memory another process maps too. It's only reached by copies and atomics, never borrowed, as the other side may write it at any moment.

use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

/// A writable stretch of shared memory. Every access is bounds checked and panics outside it, as a slice would.
pub struct Region<'a> {
    at: NonNull<u8>,
    len: usize,
    _memory: PhantomData<&'a mut [u8]>,
}

impl<'a> Region<'a> {
    /// # Safety
    /// `at` must be valid for reads and writes of `len` bytes for `'a`. Nothing may hold a reference to those bytes meanwhile.
    pub unsafe fn new(at: NonNull<u8>, len: usize) -> Region<'a> {
        Region { at, len, _memory: PhantomData }
    }

    /// Private bytes seen as a region.
    pub fn of(bytes: &'a mut [u8]) -> Region<'a> {
        let len = bytes.len();
        // SAFETY: the exclusive borrow covers all of it for 'a
        unsafe { Region::new(NonNull::from(bytes).cast(), len) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where `len` bytes at `at` start.
    fn span(&self, at: usize, len: usize) -> *mut u8 {
        assert!(at <= self.len && len <= self.len - at, "{len} bytes at {at} of a region of {}", self.len);
        // SAFETY: at is inside the region or one past its end
        unsafe { self.at.as_ptr().add(at) }
    }

    pub fn read(&self, at: usize, into: &mut [u8]) {
        let from = self.span(at, into.len());
        // SAFETY: span checked the range and `into` is private memory
        unsafe { std::ptr::copy_nonoverlapping(from, into.as_mut_ptr(), into.len()) };
    }

    /// A private copy of `len` bytes at `at`.
    pub fn to_vec(&self, at: usize, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        self.read(at, &mut out);
        out
    }

    pub fn write(&mut self, at: usize, from: &[u8]) {
        let into = self.span(at, from.len());
        // SAFETY: span checked the range. `from` can't point into shared memory, which is never borrowed
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), into, from.len()) };
    }

    pub fn fill(&mut self, at: usize, len: usize, value: u8) {
        let into = self.span(at, len);
        // SAFETY: span checked the range
        unsafe { std::ptr::write_bytes(into, value, len) };
    }

    /// A field that can change while it's read, taken whole when it's aligned.
    pub fn u32_le(&self, at: usize) -> u32 {
        let from = self.span(at, 4).cast::<u32>();
        if from.is_aligned() {
            // SAFETY: in range and aligned
            u32::from_le(unsafe { AtomicU32::from_ptr(from) }.load(Ordering::Relaxed))
        } else {
            let mut b = [0; 4];
            self.read(at, &mut b);
            u32::from_le_bytes(b)
        }
    }

    /// Stores a field that others can be reading, ordered only by the stores around it (see store_u64).
    pub fn store_u32(&mut self, at: usize, value: u32) {
        let into = self.span(at, 4).cast::<u32>();
        if into.is_aligned() {
            // SAFETY: in range and aligned
            unsafe { AtomicU32::from_ptr(into) }.store(value.to_le(), Ordering::Relaxed);
        } else {
            self.write(at, &value.to_le_bytes());
        }
    }

    /// A field the other side changes while it's read, taken whole when it's aligned.
    pub fn u64_le(&self, at: usize) -> u64 {
        let from = self.span(at, 8).cast::<u64>();
        if from.is_aligned() {
            // SAFETY: in range and aligned
            u64::from_le(unsafe { AtomicU64::from_ptr(from) }.load(Ordering::Acquire))
        } else {
            let mut b = [0; 8];
            self.read(at, &mut b);
            u64::from_le_bytes(b)
        }
    }

    /// Stores a field the other side polls: writes before this land before it, writes after it land after.
    pub fn store_u64(&mut self, at: usize, value: u64) {
        let into = self.span(at, 8).cast::<u64>();
        fence(Ordering::Release);
        if into.is_aligned() {
            // SAFETY: in range and aligned
            unsafe { AtomicU64::from_ptr(into) }.store(value.to_le(), Ordering::Relaxed);
        } else {
            self.write(at, &value.to_le_bytes());
        }
        fence(Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_reads_back_and_stays_inside() {
        let mut bytes = [0u8; 32];
        let mut region = Region::of(&mut bytes);
        region.write(4, &[1, 2, 3, 4]);
        region.store_u64(8, 0x0102);
        region.fill(16, 2, 9);
        region.store_u32(20, 7);
        assert_eq!(region.u32_le(20), 7);
        assert_eq!((region.len(), region.u32_le(4), region.u64_le(8)), (32, 0x0403_0201, 0x0102));
        assert_eq!(region.to_vec(15, 4), [0, 9, 9, 0]);
    }

    #[test]
    #[should_panic(expected = "of a region of 8")]
    fn a_write_past_the_end_panics() {
        Region::of(&mut [0; 8]).write(5, &[0; 4]);
    }

    #[test]
    #[should_panic(expected = "of a region of 8")]
    fn an_offset_that_would_overflow_panics() {
        Region::of(&mut [0; 8]).u32_le(usize::MAX - 1);
    }
}
