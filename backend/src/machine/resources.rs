//! Host-wide counters only. Do not enumerate processes, other mounts or users.
use super::*;
use std::time::Instant;
use sysinfo::System;

// statvfs uses different integer widths across Unix targets.
fn widen(value: impl Into<u64>) -> u64 {
    value.into()
}

#[derive(Default)]
pub(super) struct Sampler {
    system: System,
    last: Option<Instant>,
    sample: V,
}

impl Sampler {
    pub fn snapshot(&mut self) -> V {
        if self.last.is_some_and(|t| t.elapsed() < Wait::from_secs(30)) {
            return self.sample.clone();
        }
        self.system.refresh_memory();
        self.system.refresh_cpu_usage();
        // A utilization measurement needs two samples. Never report zero for warmup.
        let cpu = self
            .last
            .filter(|_| !self.system.cpus().is_empty())
            .map(|_| self.system.global_cpu_usage());
        let disk = nix::sys::statvfs::statvfs("/").ok().and_then(|stats| {
            let size = widen(stats.fragment_size());
            let total = widen(stats.blocks()).checked_mul(size)?;
            let available = widen(stats.blocks_available()).checked_mul(size)?;
            (total > 0 && available <= total).then_some((total, available))
        });
        self.sample = json!({
            "sampled_at": Utc::now(),
            "cpu_count": std::thread::available_parallelism().ok().map(usize::from),
            "cpu_percent": cpu,
            "load_1m": System::load_average().one,
            "uptime_seconds": System::uptime(),
            "memory_total_bytes": self.system.total_memory(),
            "memory_available_bytes": self.system.available_memory(),
            "disk_total_bytes": disk.map(|d| d.0),
            "disk_available_bytes": disk.map(|d| d.1)
        });
        self.last = Some(Instant::now());
        self.sample.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_cached_and_cpu_needs_a_baseline() {
        let mut sampler = Sampler::default();
        let initial = sampler.snapshot();
        assert!(initial["cpu_percent"].is_null());
        assert!(date(&initial["sampled_at"]).is_ok());
        assert_eq!(initial, sampler.snapshot());
        assert_eq!(initial.as_object().unwrap().len(), 9);
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        sampler.last = Some(Instant::now() - Wait::from_secs(31));
        let next = sampler.snapshot();
        assert_ne!(initial["sampled_at"], next["sampled_at"]);
        if !sampler.system.cpus().is_empty() {
            assert!(
                next["cpu_percent"]
                    .as_f64()
                    .is_some_and(|x| (0.0..=100.0).contains(&x))
            );
        }
    }
}
