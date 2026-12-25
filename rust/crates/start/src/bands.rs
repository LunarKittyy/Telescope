//! A picture's rows, spread over whatever threads the app has for that.

use std::sync::OnceLock;

/// Runs work(0) to work(count - 1), on several threads at once where there are some, and returns when all of it is done.
pub type Spread = fn(usize, &(dyn Fn(usize) + Sync));

static SPREAD: OnceLock<Spread> = OnceLock::new();

/// The threads to use from now on. Without them everything runs on the caller's.
pub fn spread_with(spread: Spread) {
    let _ = SPREAD.set(spread);
}

/// More bands than threads: one that the system holds back only delays a little of the frame.
const BANDS: usize = 8;
/// Less than this isn't worth waking a thread for.
const SMALL: usize = 512 * 1024;

/// work(part) for every part.
pub fn each<T: Send>(parts: Vec<T>, work: impl Fn(T) + Sync) {
    let parts: Vec<_> = parts.into_iter().map(|p| std::sync::Mutex::new(Some(p))).collect();
    let one = |i: usize| parts[i].lock().unwrap_or_else(|e| e.into_inner()).take().into_iter().for_each(&work);
    match SPREAD.get() {
        Some(spread) => spread(parts.len(), &one),
        None => (0..parts.len()).for_each(one),
    }
}

/// How many rows go into one band.
pub fn rows_each(rows: usize, bytes: usize) -> usize {
    if bytes < SMALL { rows.max(1) } else { rows.div_ceil(BANDS).max(1) }
}

/// band(its first row's index, its rows) over all of data.
pub fn over_bands<T: Send>(data: &mut [T], row: usize, band: impl Fn(usize, &mut [T]) + Sync) {
    let per = rows_each(data.len() / row, size_of_val(data));
    each(data.chunks_mut(per * row).enumerate().collect(), |(n, rows)| band(n * per, rows));
}
