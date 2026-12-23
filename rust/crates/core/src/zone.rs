//! A place of its own for the window's memory, so that all of it goes back to the system when a hidden window is put away.
//! Mixed in with everything else, the holes it leaves would keep most of it.
//!
//! What a thread allocates inside `with` comes from 64 KB slabs in one reserved range, everything else from the system's allocator.
//! An address says which of the two it belongs to, so it can be freed or grown anywhere.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

const SLAB: usize = 64 << 10;
const SLABS: usize = 8192;
const REGION: usize = SLAB * SLABS;
/// Bigger blocks take whole slabs.
const LARGEST: usize = 8 << 10;
/// 32 steps of 16 bytes, then four sizes to each doubling.
const SIZES: usize = 32 + 16;
const HEADER: usize = 64;
const PAGE: usize = 4096;

thread_local!(static INSIDE: Cell<bool> = const { Cell::new(false) });

/// The allocator of the program: `#[global_allocator] static ALLOCATOR: Zoned = Zoned;`
pub struct Zoned;

/// Runs `f` with this thread's memory coming from the zone.
pub fn with<R>(f: impl FnOnce() -> R) -> R {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            INSIDE.set(self.0);
        }
    }
    let _back = Back(INSIDE.replace(true));
    f()
}

/// Bytes of the zone that are backed by memory.
pub fn held() -> usize {
    HELD.load(Relaxed) * SLAB
}

/// Gives back the pages nothing lies on in slabs a few small blocks keep alive, for after most of the zone was freed.
pub fn trim() {
    locked(|s| {
        for i in 0..SLABS {
            if s.taken[i] == 1 {
                // SAFETY: the lock is held, and only free slots are touched
                unsafe { s.trim(i) };
            }
        }
    });
}

/// At the start of a slab.
struct Head {
    size: usize,
    used: usize,
    /// Slots given out at least once, the rest was never touched.
    begun: usize,
    free: *mut Slot,
    next: *mut Head,
    before: *mut Head,
}

struct Slot(*mut Slot);

struct State {
    /// Slabs with room, by size.
    open: [*mut Head; SIZES],
    /// Slabs in use: 0 none, 1 slots, more for a block of that many minus one, `INNER` for the rest of it.
    taken: [u16; SLABS],
    /// No free slab below this one.
    lowest: usize,
    /// Which slabs begin a block of their own and have no head.
    blocks: [u64; SLABS / 64],
}

const INNER: u16 = u16::MAX;

static BASE: AtomicUsize = AtomicUsize::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static mut STATE: State = State { open: [null_mut(); SIZES], taken: [0; SLABS], lowest: 0, blocks: [0; SLABS / 64] };

/// Runs `f` with the zone to itself. A lock of the standard library's could allocate.
fn locked<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut tries = 0u32;
    while BUSY.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
        tries += 1;
        if tries.is_multiple_of(64) { std::thread::yield_now() } else { std::hint::spin_loop() }
    }
    // SAFETY: BUSY lets one thread in at a time, and nothing inside allocates or panics
    let r = f(unsafe { &mut *std::ptr::addr_of_mut!(STATE) });
    BUSY.store(false, Release);
    r
}

fn step(size: usize) -> usize {
    if size <= 512 {
        return size.div_ceil(16).max(1) - 1;
    }
    let doubling = (size - 1).ilog2() as usize;
    32 + (doubling - 9) * 4 + ((size - 1) >> (doubling - 2)) % 4
}

fn size_of_step(step: usize) -> usize {
    if step < 32 { (step + 1) * 16 } else { (5 + (step - 32) % 4) << (7 + (step - 32) / 4) }
}

fn slab_of(at: *const u8) -> Option<usize> {
    let base = BASE.load(Acquire);
    let i = (at as usize).wrapping_sub(base) / SLAB;
    (base != 0 && i < SLABS).then_some(i)
}

impl State {
    /// `n` slabs next to each other, backed by memory.
    fn take(&mut self, n: usize) -> Option<usize> {
        if BASE.load(Relaxed) == 0 {
            BASE.store(os::reserve(REGION)?, Release);
        }
        let mut run = 0;
        for i in self.lowest..SLABS {
            run = if self.taken[i] == 0 { run + 1 } else { 0 };
            if run == n {
                let first = i + 1 - n;
                if !os::back(BASE.load(Relaxed) + first * SLAB, n * SLAB) {
                    return None;
                }
                self.taken[first] = n as u16;
                self.taken[first + 1..=i].fill(INNER);
                if n == 1 {
                    self.lowest = i + 1;
                }
                HELD.fetch_add(n, Relaxed);
                return Some(first);
            }
        }
        None
    }

    fn give(&mut self, first: usize) {
        let n = self.taken[first] as usize;
        self.taken[first..first + n].fill(0);
        self.lowest = self.lowest.min(first);
        self.blocks[first / 64] &= !(1 << (first % 64));
        os::let_go(BASE.load(Relaxed) + first * SLAB, n * SLAB);
        HELD.fetch_sub(n, Relaxed);
    }

    unsafe fn alloc(&mut self, size: usize) -> *mut u8 {
        if size > LARGEST {
            // A block of slabs starts with no head: `taken` tells it from slots by the address, which is the slab's own
            let Some(i) = self.take(size.div_ceil(SLAB)) else { return null_mut() };
            self.blocks[i / 64] |= 1 << (i % 64);
            return (BASE.load(Relaxed) + i * SLAB) as *mut u8;
        }
        let step = step(size);
        if self.open[step].is_null() {
            let Some(i) = self.take(1) else { return null_mut() };
            let head = (BASE.load(Relaxed) + i * SLAB) as *mut Head;
            head.write(Head { size: size_of_step(step), used: 0, begun: 0, free: null_mut(), next: null_mut(), before: null_mut() });
            self.open[step] = head;
        }
        let head = &mut *self.open[step];
        head.used += 1;
        let at = if head.free.is_null() {
            head.begun += 1;
            (head as *mut Head as *mut u8).add(HEADER + (head.begun - 1) * head.size)
        } else {
            let slot = head.free;
            head.free = (*slot).0;
            slot as *mut u8
        };
        if head.full() {
            self.unlist(head);
        }
        at
    }

    unsafe fn free(&mut self, at: *mut u8, i: usize) {
        let start = BASE.load(Relaxed) + i * SLAB;
        if at as usize == start {
            return self.give(i);
        }
        let head = &mut *(start as *mut Head);
        let was_full = head.full();
        (at as *mut Slot).write(Slot(head.free));
        head.free = at as *mut Slot;
        head.used -= 1;
        if head.used == 0 {
            if !was_full {
                self.unlist(head);
            }
            self.give(i);
        } else if was_full {
            let step = step(head.size);
            head.before = null_mut();
            head.next = self.open[step];
            if !head.next.is_null() {
                (*head.next).before = head;
            }
            self.open[step] = head;
        }
    }

    /// The slots on pages that go are lost until the whole slab does, which costs addresses and no memory.
    unsafe fn trim(&mut self, i: usize) {
        let start = BASE.load(Relaxed) + i * SLAB;
        if self.blocks[i / 64] >> (i % 64) & 1 == 1 {
            return;
        }
        let head = &mut *(start as *mut Head);
        let mut free = [0u64; SLAB / 16 / 64];
        let mut at = head.free;
        while !at.is_null() {
            let slot = (at as usize - start - HEADER) / head.size;
            free[slot / 64] |= 1 << (slot % 64);
            at = (*at).0;
        }
        let is_free = |slot: usize| slot >= head.begun || free[slot / 64] >> (slot % 64) & 1 == 1;
        let was_full = head.full();
        // The first page has the head
        let mut empty = 0u32;
        for page in 1..SLAB / PAGE {
            let (first, last) = ((page * PAGE - HEADER) / head.size, ((page + 1) * PAGE - 1 - HEADER) / head.size);
            if (first..=last).all(is_free) {
                empty |= 1 << page;
            }
        }
        let gone = |slot: usize| {
            let (from, to) = (HEADER + slot * head.size, HEADER + (slot + 1) * head.size - 1);
            (from / PAGE..=to / PAGE).any(|page| empty >> page & 1 == 1)
        };
        head.free = null_mut();
        for slot in (0..head.begun).rev().filter(|&slot| is_free(slot) && !gone(slot)) {
            let at = (start + HEADER + slot * head.size) as *mut Slot;
            at.write(Slot(head.free));
            head.free = at;
        }
        // A slot not begun yet may lie on a page that stays and one that goes, so none of them is used either
        head.begun = (SLAB - HEADER) / head.size;
        for page in (1..SLAB / PAGE).filter(|page| empty >> page & 1 == 1) {
            os::forget(start + page * PAGE, PAGE);
        }
        if head.full() && !was_full {
            self.unlist(head);
        }
    }

    unsafe fn unlist(&mut self, head: &mut Head) {
        if head.before.is_null() { self.open[step(head.size)] = head.next } else { (*head.before).next = head.next }
        if !head.next.is_null() {
            (*head.next).before = head.before;
        }
        (head.next, head.before) = (null_mut(), null_mut());
    }
}

impl Head {
    fn full(&self) -> bool {
        self.free.is_null() && HEADER + (self.begun + 1) * self.size > SLAB
    }
}

/// How much fits at an address of the zone.
fn room(at: *mut u8, i: usize) -> usize {
    let start = BASE.load(Relaxed) + i * SLAB;
    if at as usize == start {
        return locked(|s| s.taken[i] as usize * SLAB);
    }
    // SAFETY: the block is live, so its slab is, and a slab's size never changes while it lives
    unsafe { (*(start as *const Head)).size }
}

// SAFETY: every block comes from one of the two allocators and goes back to the same one, told apart by its address
unsafe impl GlobalAlloc for Zoned {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if INSIDE.try_with(Cell::get).unwrap_or(false) && layout.align() <= 16 && layout.size() < REGION / 2 {
            let at = locked(|s| s.alloc(layout.size()));
            if !at.is_null() {
                return at;
            }
        }
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !INSIDE.try_with(Cell::get).unwrap_or(false) {
            return System.alloc_zeroed(layout);
        }
        let at = self.alloc(layout);
        if !at.is_null() {
            at.write_bytes(0, layout.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        match slab_of(at) {
            Some(i) => locked(|s| s.free(at, i)),
            None => System.dealloc(at, layout),
        }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let Some(i) = slab_of(at) else { return System.realloc(at, layout, size) };
        let room = room(at, i);
        if size <= room && size * 2 > room {
            return at;
        }
        let to = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
        if !to.is_null() {
            to.copy_from_nonoverlapping(at, layout.size().min(size));
            self.dealloc(at, layout);
        }
        to
    }
}

#[cfg(unix)]
mod os {
    /// Address space only, no memory yet; None when the system gives none.
    pub fn reserve(size: usize) -> Option<usize> {
        // SAFETY: a new private mapping, aligned by hand inside it
        let at = unsafe { libc::mmap(std::ptr::null_mut(), size + super::SLAB, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE, -1, 0) };
        (at != libc::MAP_FAILED).then(|| (at as usize).next_multiple_of(super::SLAB))
    }

    pub fn back(_at: usize, _size: usize) -> bool {
        true
    }

    /// The memory goes, the addresses stay usable.
    pub fn forget(at: usize, size: usize) {
        #[cfg(target_os = "linux")]
        if super::PAGE == 4096 && page_size() == super::PAGE {
            let_go(at, size);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (at, size);
    }

    #[cfg(target_os = "linux")]
    fn page_size() -> usize {
        // SAFETY: a plain question
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
    }

    pub fn let_go(at: usize, size: usize) {
        // SAFETY: whole slabs of the zone nothing uses any more
        #[cfg(target_os = "linux")]
        unsafe { libc::madvise(at as *mut _, size, libc::MADV_DONTNEED) };
        #[cfg(not(target_os = "linux"))]
        unsafe { libc::mmap(at as *mut _, size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE, -1, 0) };
    }
}

#[cfg(windows)]
mod os {
    use windows::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_READWRITE};

    // Windows gives addresses in steps of 64 KB, the size of a slab
    pub fn reserve(size: usize) -> Option<usize> {
        // SAFETY: a new range of its own
        let at = unsafe { VirtualAlloc(None, size, MEM_RESERVE, PAGE_READWRITE) };
        (!at.is_null()).then_some(at as usize)
    }

    pub fn back(at: usize, size: usize) -> bool {
        // SAFETY: inside the reserved range
        !unsafe { VirtualAlloc(Some(at as *const _), size, MEM_COMMIT, PAGE_READWRITE) }.is_null()
    }

    pub fn forget(at: usize, size: usize) {
        let_go(at, size);
    }

    pub fn let_go(at: usize, size: usize) {
        // SAFETY: whole slabs of the zone nothing uses any more
        let _ = unsafe { VirtualFree(at as *mut _, size, MEM_DECOMMIT) };
    }
}

#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)] // Blocks these tests made themselves, each with the size it was given
mod tests {
    use super::*;

    /// The zone is one for the whole test program, so its tests take turns.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn block(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    #[test]
    fn every_size_fits_its_step_with_little_to_spare() {
        for size in 1..=LARGEST {
            let given = size_of_step(step(size));
            assert!(given >= size && step(size) < SIZES, "{size} got {given}");
            assert!(given - size < 16.max(size / 4 + 1), "{size} got {given}");
        }
    }

    #[test]
    fn what_goes_in_comes_back_and_leaves_nothing() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let before = held();
        let mut random = 7u64;
        let mut next = move |n: usize| {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (random >> 33) as usize % n
        };
        let mut live: Vec<(*mut u8, usize, u8)> = Vec::new();
        for turn in 0..60_000usize {
            // SAFETY: each block is written within its size and freed once with the size it was last given
            unsafe {
                if live.len() < 500 || next(5) < 2 {
                    let size = if next(50) == 0 { 1 + next(300_000) } else { 1 + next(3000) };
                    let at = with(|| Zoned.alloc(block(size)));
                    assert!(slab_of(at).is_some() && (at as usize).is_multiple_of(16));
                    at.write_bytes(turn as u8, size);
                    live.push((at, size, turn as u8));
                } else {
                    let i = next(live.len());
                    let (at, size, fill) = live.swap_remove(i);
                    assert!((0..size).all(|k| *at.add(k) == fill), "a block of {size} was written over");
                    if next(4) == 0 {
                        let grown = 1 + next(6000);
                        let to = with(|| Zoned.realloc(at, block(size), grown));
                        assert!((0..size.min(grown)).all(|k| *to.add(k) == fill));
                        to.write_bytes(fill, grown);
                        live.push((to, grown, fill));
                    } else {
                        Zoned.dealloc(at, block(size));
                    }
                }
            }
        }
        for (at, size, _) in live {
            unsafe { Zoned.dealloc(at, block(size)) };
        }
        assert_eq!(held(), before, "every slab went back");
    }

    #[test]
    fn threads_share_it_and_free_each_others() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let before = held();
        std::thread::scope(|scope| {
            for t in 0..4u8 {
                scope.spawn(move || {
                    let mine: Vec<usize> = (0..5000).map(|i| unsafe {
                        let at = with(|| Zoned.alloc(block(16 + i % 900)));
                        at.write_bytes(t, 16 + i % 900);
                        at as usize
                    }).collect();
                    std::thread::scope(|other| {
                        other.spawn(|| for (i, at) in mine.iter().enumerate() {
                            unsafe {
                                assert_eq!(*(*at as *mut u8), t);
                                Zoned.dealloc(*at as *mut u8, block(16 + i % 900));
                            }
                        });
                    });
                });
            }
        });
        assert_eq!(held(), before);
    }

    #[test]
    fn trimming_leaves_what_lives_alone_and_the_rest_usable() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let before = held();
        for size in [16, 48, 700, 3000, 8192] {
            unsafe {
                let all: Vec<*mut u8> = (0..3000).map(|i| {
                    let at = with(|| Zoned.alloc(block(size)));
                    at.write_bytes(i as u8, size);
                    at
                }).collect();
                let kept = |i: usize| i.is_multiple_of(97);
                (0..3000).filter(|&i| !kept(i)).for_each(|i| Zoned.dealloc(all[i], block(size)));
                trim();
                trim();
                let more: Vec<*mut u8> = (0..3000).map(|_| {
                    let at = with(|| Zoned.alloc(block(size)));
                    at.write_bytes(0xee, size);
                    at
                }).collect();
                for i in (0..3000).filter(|&i| kept(i)) {
                    assert!((0..size).all(|k| *all[i].add(k) == i as u8), "{size}");
                    Zoned.dealloc(all[i], block(size));
                }
                more.iter().for_each(|at| Zoned.dealloc(*at, block(size)));
            }
        }
        assert_eq!(held(), before);
    }

    #[test]
    fn outside_it_the_system_gives_the_memory() {
        unsafe {
            let at = Zoned.alloc(block(100));
            assert!(slab_of(at).is_none());
            Zoned.dealloc(at, block(100));
        }
    }
}
