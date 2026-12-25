//! Where the watchdog's figures come from, and who carries out its recovery
//! actions.

use super::RecoveryAction;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::{Mutex, PoisonError};

/// One reading of the host.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SystemMetrics {
    /// CPU usage of the host, 0-100; `None` when it cannot be measured (the
    /// first reading is never a measurement: usage is a difference of two).
    pub cpu_usage: Option<f64>,
    /// Memory in use on the host, in bytes.
    pub memory_usage_bytes: Option<usize>,
    /// Fill level of the disk, 0-100.
    pub disk_usage: Option<f64>,
}

/// Reads the host.
pub trait SystemMetricsSource: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Takes one reading; a figure it cannot measure is `None`.
    fn sample(&self) -> SystemMetrics;
}

/// Carries out recovery actions.
pub trait RecoveryHandler: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Performs one action.
    ///
    /// # Errors
    ///
    /// The reason when it did not happen.
    fn recover(&self, action: &RecoveryAction) -> Result<(), String>;
}

/// The built-in source: CPU and memory from `/proc` on Linux. Other systems
/// offer no such interface to safe Rust, and disk usage needs the `statvfs`
/// system call; those figures are `None`. Give the watchdog your own source
/// with [`super::Watchdog::with_metrics_source`] to fill them.
#[derive(Debug, Default)]
pub struct ProcMetrics {
    /// Busy and total CPU ticks of the previous reading.
    previous: Mutex<Option<(u64, u64)>>,
}

impl ProcMetrics {
    /// A new source.
    pub fn new() -> Self {
        Self::default()
    }

    /// One reading from the texts of `/proc/stat` and `/proc/meminfo`.
    fn read(&self, stat: Option<&str>, meminfo: Option<&str>) -> SystemMetrics {
        let ticks = stat.and_then(parse_stat);
        let mut previous = self.previous.lock().unwrap_or_else(PoisonError::into_inner);
        let cpu_usage = match (*previous, ticks) {
            (Some((busy0, total0)), Some((busy, total))) if total > total0 && busy >= busy0 => {
                Some((busy - busy0) as f64 / (total - total0) as f64 * 100.0)
            }
            _ => None,
        };
        if ticks.is_some() {
            *previous = ticks;
        }
        SystemMetrics {
            cpu_usage,
            memory_usage_bytes: meminfo.and_then(parse_meminfo),
            disk_usage: None,
        }
    }
}

impl SystemMetricsSource for ProcMetrics {
    fn sample(&self) -> SystemMetrics {
        if cfg!(target_os = "linux") {
            let stat = std::fs::read_to_string("/proc/stat").ok();
            let meminfo = std::fs::read_to_string("/proc/meminfo").ok();
            self.read(stat.as_deref(), meminfo.as_deref())
        } else {
            SystemMetrics::default()
        }
    }
}

/// Busy and total ticks of the first (`cpu `) line of `/proc/stat`: user,
/// nice, system, idle, iowait, irq, softirq, steal. Idle time is idle plus
/// iowait.
fn parse_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let ticks: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(|v| v.parse().ok())
        .collect::<Option<_>>()?;
    if ticks.len() < 4 {
        return None;
    }
    let total = ticks.iter().try_fold(0u64, |sum, &t| sum.checked_add(t))?;
    let idle = ticks[3].checked_add(ticks.get(4).copied().unwrap_or(0))?;
    Some((total - idle.min(total), total))
}

/// `MemTotal - MemAvailable` of `/proc/meminfo`, in bytes.
fn parse_meminfo(text: &str) -> Option<usize> {
    let field = |name: &str| -> Option<usize> {
        let line = text.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    field("MemTotal:")?
        .checked_sub(field("MemAvailable:")?)?
        .checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_texts_are_read() {
        let source = ProcMetrics::new();
        // user nice system idle iowait irq softirq steal
        let first = "cpu  100 0 100 700 100 0 0 0\ncpu0 1 2 3 4\n";
        let second = "cpu  400 0 100 800 100 0 0 0\n";
        let memory = "MemTotal:  1000 kB\nMemFree: 1 kB\nMemAvailable: 400 kB\n";
        let reading = source.read(Some(first), Some(memory));
        assert_eq!(reading.cpu_usage, None, "one reading is no measurement");
        assert_eq!(reading.memory_usage_bytes, Some(600 * 1024));
        assert_eq!(reading.disk_usage, None);
        // 300 busy of 400 new ticks.
        assert_eq!(source.read(Some(second), None).cpu_usage, Some(75.0));
        for bad in ["", "cpu a b c d", "cpu 1 2"] {
            assert_eq!(source.read(Some(bad), Some("MemTotal: x")).cpu_usage, None);
        }
    }
}
