//! What one Computer in development mode may take from the host. The ordinary Computer has no
//! limits; a build would otherwise be able to starve everything else here.

use tokio::process::Command;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Limits {
    pub memory: u64,
    pub cpus: usize,
}

fn total_memory() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(8 * GIB, |kib| kib * 1024)
}

impl Limits {
    /// Shares of the host for `max` Computers, unless the owner set them.
    pub fn new(max: usize, memory_mb: Option<u64>, cpus: Option<usize>) -> Self {
        let host = std::thread::available_parallelism().map_or(4, usize::from);
        let shared = Self::share(total_memory(), host, max.max(1));
        Self {
            memory: memory_mb.map_or(shared.memory, |mb| mb * 1024 * 1024),
            cpus: cpus.unwrap_or(shared.cpus),
        }
    }

    fn share(memory: u64, cpus: usize, max: usize) -> Self {
        Self {
            memory: (memory / 4 * 3 / max as u64)
                .clamp(4 * GIB, 8 * GIB)
                .min(memory / 2),
            cpus: (cpus * 2 / max).clamp(2, (cpus / 2).max(2)).min(cpus),
        }
    }

    pub fn apply(self, command: &mut Command) {
        command.args([
            format!("--memory={}", self.memory),
            // No swap on top: a runaway build ends instead of slowing the host.
            format!("--memory-swap={}", self.memory),
            format!("--cpus={}", self.cpus),
            "--pids-limit=4096".into(),
            // When the host itself runs out, builds go before Minarbot does.
            "--oom-score-adj=500".into(),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_shrink_with_more_computers_and_stay_usable() {
        let share = |memory, cpus, max| {
            let limits = Limits::share(memory * GIB, cpus, max);
            (limits.memory / GIB, limits.cpus)
        };
        assert_eq!(share(32, 16, 2), (8, 8));
        assert_eq!(share(32, 16, 10), (4, 3));
        assert_eq!(share(4, 2, 1), (2, 2));
        let set = Limits::new(2, Some(1024), Some(1));
        assert_eq!((set.memory, set.cpus), (GIB, 1));
    }
}
