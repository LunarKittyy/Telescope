//! Systems this isn't read on yet: every field is unknown.

use super::Sample;

pub(super) struct Reader;

impl Reader {
    pub fn new() -> Reader {
        Reader
    }

    pub fn sample(&mut self) -> Sample {
        Sample::default()
    }
}

pub(super) fn power_saver() -> Option<bool> {
    None
}

pub(super) fn memory_mb() -> Option<(u64, Option<u64>)> {
    None
}

pub fn process_started(_pid: u32) -> Option<u64> {
    None
}
