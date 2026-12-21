//! How much memory the Mac has to spare right now.
//!
//! The texture model needs many gigabytes. Starting it when other apps already fill the memory
//! pushes the whole system into swap, and once swap runs out macOS stops responding. Everything
//! here exists so that never happens: Verite asks before it starts the model, and keeps asking while
//! the model runs.

/// The kernel's own verdict on memory pressure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

#[derive(Clone, Copy, Debug)]
pub struct MemInfo {
    /// Installed memory, bytes.
    pub total: u64,
    /// Memory that can be handed out without swapping, bytes.
    pub available: u64,
    /// Swap in use, bytes.
    pub swap_used: u64,
    pub pressure: Pressure,
}

const GIB: u64 = 1 << 30;

impl MemInfo {
    pub fn available_gb(&self) -> f32 {
        self.available as f32 / GIB as f32
    }
}

/// What a memory check says about starting the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Enough room.
    Ok,
    /// Not enough room. Starting anyway would lean on swap.
    Low { need_gb: f32, free_gb: f32 },
}

/// Free memory the model wants before it starts.
/// `weights_gb` is the size of the model on disk; `loaded` is true when it is already in memory.
pub fn model_need_gb(weights_gb: f32, loaded: bool) -> f32 {
    if loaded {
        3.0
    } else {
        weights_gb + 4.0
    }
}

pub fn check(info: Option<MemInfo>, need_gb: f32) -> Verdict {
    let Some(m) = info else { return Verdict::Ok };
    let free_gb = m.available_gb();
    if m.pressure == Pressure::Critical || free_gb < need_gb {
        Verdict::Low { need_gb, free_gb }
    } else {
        Verdict::Ok
    }
}

/// True when a running job must be stopped now to keep the Mac responsive.
/// `start` is the reading taken when the job began.
pub fn must_stop(start: Option<MemInfo>, now: Option<MemInfo>) -> bool {
    let Some(now) = now else { return false };
    if now.pressure == Pressure::Critical {
        return true;
    }
    let grown = start.map(|s| now.swap_used.saturating_sub(s.swap_used)).unwrap_or(0);
    // The job is being paid for with swap: a little is normal, a lot ends in a frozen Mac.
    (now.pressure >= Pressure::Warn && grown > 3 * GIB) || grown > 6 * GIB
}

/// Current reading, or `None` when the system does not answer.
pub fn read() -> Option<MemInfo> {
    if let Some(m) = fake() {
        return Some(m);
    }
    read_os()
}

/// Test hook: `VERITE_FAKE_MEM="total_gb,available_gb,swap_gb,pressure"` (pressure 1, 2 or 4), or a
/// path to a file holding that line so a test can change it while the app runs.
fn fake() -> Option<MemInfo> {
    let v = std::env::var("VERITE_FAKE_MEM").ok()?;
    let line = if v.contains(',') { v } else { std::fs::read_to_string(&v).ok()? };
    let f: Vec<f64> = line.trim().split(',').filter_map(|s| s.trim().parse().ok()).collect();
    if f.len() != 4 {
        return None;
    }
    Some(MemInfo { total: (f[0] * GIB as f64) as u64, available: (f[1] * GIB as f64) as u64, swap_used: (f[2] * GIB as f64) as u64, pressure: pressure_from(f[3] as i64) })
}

fn pressure_from(level: i64) -> Pressure {
    match level {
        4 => Pressure::Critical,
        2 => Pressure::Warn,
        _ => Pressure::Normal,
    }
}

#[cfg(target_os = "macos")]
fn read_os() -> Option<MemInfo> {
    use std::ffi::CString;

    fn sysctl<T: Copy>(name: &str, zero: T) -> Option<T> {
        let c = CString::new(name).ok()?;
        let mut v = zero;
        let mut len = std::mem::size_of::<T>();
        // SAFETY: `v` is a plain value of `len` bytes; the kernel writes at most `len` bytes.
        let r = unsafe { libc::sysctlbyname(c.as_ptr(), &mut v as *mut T as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0) };
        (r == 0 && len == std::mem::size_of::<T>()).then_some(v)
    }

    let total: u64 = sysctl("hw.memsize", 0u64)?;
    let pressure = sysctl("kern.memorystatus_vm_pressure_level", 0i32).map(|p| pressure_from(p as i64)).unwrap_or(Pressure::Normal);
    // SAFETY: an all-zero `xsw_usage` is a valid value.
    let swap = sysctl("vm.swapusage", unsafe { std::mem::zeroed::<libc::xsw_usage>() }).map(|s| s.xsu_used).unwrap_or(0);
    // Percentage of memory the kernel counts as available (what `memory_pressure` prints).
    // Without it the amount is unknown; pressure and swap still guard a running job.
    let available = match sysctl("kern.memorystatus_level", 0i32) {
        Some(level) => (total as f64 * (level.clamp(0, 100) as f64 / 100.0)) as u64,
        None => total,
    };
    Some(MemInfo { total, available, swap_used: swap, pressure })
}

#[cfg(target_os = "linux")]
fn read_os() -> Option<MemInfo> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_os() -> Option<MemInfo> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(text: &str) -> Option<MemInfo> {
    let kb = |key: &str| -> Option<u64> {
        text.lines().find(|l| l.starts_with(key))?.split_whitespace().nth(1)?.parse::<u64>().ok()
    };
    let total = kb("MemTotal:")? * 1024;
    let available = kb("MemAvailable:")? * 1024;
    let swap_used = kb("SwapTotal:").unwrap_or(0).saturating_sub(kb("SwapFree:").unwrap_or(0)) * 1024;
    let pressure = if available < total / 50 { Pressure::Critical } else { Pressure::Normal };
    Some(MemInfo { total, available, swap_used, pressure })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(total: f64, avail: f64, swap: f64, p: Pressure) -> MemInfo {
        MemInfo { total: (total * GIB as f64) as u64, available: (avail * GIB as f64) as u64, swap_used: (swap * GIB as f64) as u64, pressure: p }
    }

    #[test]
    fn a_busy_mac_is_asked_before_the_model_starts() {
        // The reported crash: 48 GB Mac, other apps holding most of it, 11 GB model.
        let need = model_need_gb(11.0, false);
        assert_eq!(need, 15.0);
        assert!(matches!(check(Some(info(48.0, 6.0, 2.0, Pressure::Normal)), need), Verdict::Low { .. }));
        assert_eq!(check(Some(info(48.0, 30.0, 0.0, Pressure::Normal)), need), Verdict::Ok);
        // With the model already in memory only working room is needed.
        assert_eq!(check(Some(info(48.0, 6.0, 2.0, Pressure::Normal)), model_need_gb(11.0, true)), Verdict::Ok);
        // Critical pressure is never fine, whatever the numbers say.
        assert!(matches!(check(Some(info(48.0, 30.0, 0.0, Pressure::Critical)), need), Verdict::Low { .. }));
        // No reading: do not block.
        assert_eq!(check(None, need), Verdict::Ok);
    }

    #[test]
    fn a_running_job_stops_before_swap_runs_out() {
        let start = Some(info(48.0, 16.0, 1.0, Pressure::Normal));
        assert!(!must_stop(start, Some(info(48.0, 4.0, 2.0, Pressure::Normal))));
        assert!(!must_stop(start, Some(info(48.0, 2.0, 3.0, Pressure::Warn))));
        assert!(must_stop(start, Some(info(48.0, 1.0, 4.5, Pressure::Warn))), "swap grew 3.5 GB under pressure");
        assert!(must_stop(start, Some(info(48.0, 3.0, 7.5, Pressure::Normal))), "swap grew 6.5 GB");
        assert!(must_stop(start, Some(info(48.0, 8.0, 1.0, Pressure::Critical))));
        assert!(!must_stop(start, None));
    }

    #[test]
    fn linux_meminfo_is_parsed() {
        let t = "MemTotal:       16000000 kB\nMemFree:          500000 kB\nMemAvailable:    8000000 kB\nSwapTotal:       4000000 kB\nSwapFree:        3000000 kB\n";
        let m = parse_meminfo(t).unwrap();
        assert_eq!(m.total, 16_000_000 * 1024);
        assert_eq!(m.available, 8_000_000 * 1024);
        assert_eq!(m.swap_used, 1_000_000 * 1024);
        assert_eq!(m.pressure, Pressure::Normal);
    }
}
