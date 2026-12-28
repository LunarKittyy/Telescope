//! The macOS reader: the kernel's host statistics for processor and memory, libproc for the user's own processes. The graphics card
//! and Low Power Mode aren't read. Nothing here needs root.

use super::{CpuTimes, RawProcess, Sample};
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::sync::Arc;

pub(super) struct Reader {
    uid: u32,
    me: u32,
    /// Each process's name, kept while the same process (pid and start) lives to make it only once.
    names: HashMap<u32, (u64, Arc<str>)>,
    /// Nanoseconds per unit of a process's time counters (Apple Silicon counts them in its own unit, Intel in nanoseconds).
    time_unit: (u64, u64),
}

impl Reader {
    pub fn new() -> Reader {
        // SAFETY: getuid can't fail. timebase is the struct the call fills
        #[allow(deprecated)]
        let (uid, time_unit) = unsafe {
            let mut timebase: libc::mach_timebase_info = zeroed();
            let known = libc::mach_timebase_info(&mut timebase) == 0 && timebase.denom != 0;
            (libc::getuid(), if known { (u64::from(timebase.numer), u64::from(timebase.denom)) } else { (1, 1) })
        };
        Reader { uid, me: std::process::id(), names: HashMap::new(), time_unit }
    }

    pub fn sample(&mut self) -> Sample {
        let mut sample = Sample {
            cpu: cpu_times(),
            own_ticks: self.task(self.me).map(|(_, micros)| micros),
            on_battery: crate::machine::on_battery(),
            power_saver: power_saver(),
            procs: self.processes(),
            ..Sample::default()
        };
        if let Some((total, available)) = memory_mb() {
            sample.memory_total_mb = total;
            sample.memory_available_mb = available;
        }
        sample
    }

    /// A process's details and its processor time so far in microseconds; None for another user's or one that's gone.
    fn task(&self, pid: u32) -> Option<(libc::proc_bsdinfo, u64)> {
        // SAFETY: the buffer is the struct this flavor fills, with its size; a short answer is turned down
        let info = unsafe {
            let mut info: libc::proc_taskallinfo = zeroed();
            let size = size_of::<libc::proc_taskallinfo>() as libc::c_int;
            let got = libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTASKALLINFO, 0, (&raw mut info).cast(), size);
            (got == size).then_some(info)?
        };
        let time = info.ptinfo.pti_total_user.saturating_add(info.ptinfo.pti_total_system);
        let micros = u128::from(time) * u128::from(self.time_unit.0) / u128::from(self.time_unit.1) / 1000;
        Some((info.pbsd, micros as u64))
    }

    /// The user's other processes with their time so far.
    fn processes(&mut self) -> Vec<RawProcess> {
        let mut procs = Vec::with_capacity(self.names.len());
        for pid in all_pids() {
            if pid == self.me {
                continue;
            }
            let Some((info, ticks)) = self.task(pid).filter(|(info, _)| info.pbi_uid == self.uid) else { continue };
            let start = info.pbi_start_tvsec.saturating_mul(1_000_000).saturating_add(info.pbi_start_tvusec);
            let name = match self.names.get(&pid) {
                Some((known, name)) if *known == start => name.clone(),
                _ => {
                    // pbi_name is the longer one and empty for some processes
                    let long = c_text(&info.pbi_name);
                    let name = if long.is_empty() { c_text(&info.pbi_comm) } else { long };
                    let name: Arc<str> = name.rsplit('/').next().unwrap_or("").into();
                    if name.is_empty() {
                        continue;
                    }
                    self.names.insert(pid, (start, name.clone()));
                    name
                }
            };
            procs.push(RawProcess { pid, start, name, ticks });
        }
        // Forget the names of processes that ended
        if self.names.len() > procs.len() + 64 {
            let live: std::collections::HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            self.names.retain(|pid, _| live.contains(pid));
        }
        procs
    }
}

/// A fixed C text field up to its NUL, or all of it where there is none.
fn c_text(field: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = field.iter().map(|c| *c as u8).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn all_pids() -> Vec<u32> {
    // SAFETY: with no buffer this only says how many there are
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Room for the ones started since
    let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: the buffer holds size bytes
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(got).unwrap_or(0));
    pids.into_iter().filter_map(|pid| u32::try_from(pid).ok().filter(|p| *p != 0)).collect()
}

/// The processor's time since start-up over all cores, in microseconds.
fn cpu_times() -> Option<CpuTimes> {
    // SAFETY: the struct is the one this flavor fills and count is its length in integers
    #[allow(deprecated)]
    let (load, per_second) = unsafe {
        let mut load: libc::host_cpu_load_info = zeroed();
        let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
        let got = libc::host_statistics(libc::mach_host_self(), libc::HOST_CPU_LOAD_INFO, (&raw mut load).cast(), &mut count);
        (got == libc::KERN_SUCCESS).then_some((load, libc::sysconf(libc::_SC_CLK_TCK)))?
    };
    let per_second = u64::try_from(per_second).ok().filter(|t| *t > 0)?;
    let micros = |state: libc::c_int| u64::from(load.cpu_ticks[state as usize]) * 1_000_000 / per_second;
    let busy = micros(libc::CPU_STATE_USER) + micros(libc::CPU_STATE_SYSTEM) + micros(libc::CPU_STATE_NICE);
    Some(CpuTimes { busy, total: busy + micros(libc::CPU_STATE_IDLE) })
}

/// All the memory there is and what a program could still get.
pub(super) fn memory_mb() -> Option<(u64, Option<u64>)> {
    let total = crate::machine::total_memory_bytes().unwrap_or(0) >> 20;
    Some((total, available_memory().map(|bytes| (bytes >> 20).min(total))))
}

/// Memory a program could get without the system pushing something else out: what's free and what's kept but not in use.
fn available_memory() -> Option<u64> {
    // SAFETY: the struct is the one this flavor fills and count is its length in integers
    #[allow(deprecated)]
    let (memory, page) = unsafe {
        let mut memory: libc::vm_statistics64 = zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        let got = libc::host_statistics64(libc::mach_host_self(), libc::HOST_VM_INFO64, (&raw mut memory).cast(), &mut count);
        (got == libc::KERN_SUCCESS).then_some((memory, libc::sysconf(libc::_SC_PAGESIZE)))?
    };
    Some((u64::from(memory.free_count) + u64::from(memory.inactive_count)) * u64::try_from(page).ok()?)
}

pub(super) fn power_saver() -> Option<bool> {
    None
}

pub fn process_started(_pid: u32) -> Option<u64> {
    None
}
