//! Open-file limit.
//!
//! Every waiting connection, and every Redis, MySQL or Memcached socket a PHP
//! thread opens, holds a file descriptor. Docker 27 gives containers a large
//! soft limit, but from Docker 29 a container inherits containerd's systemd
//! limit: soft 1024, hard 524288. On 2026-11-30 a scraper burst queued enough
//! connections on prod-he-10 to reach 1024, and then nothing could open a
//! file: includes failed ("No file descriptors available", so classes were
//! "not found"), getaddrinfo failed, and every request returned 500.
//!
//! So, as nginx (`worker_rlimit_nofile`) and Go programs do, raise the soft
//! limit to the hard limit at startup. The hard limit is the operator's
//! choice (`docker run --ulimit nofile=S:H`) and is never exceeded.
//!
//! PHP code that calls `stream_select()` on a descriptor numbered 1024 or
//! higher gets a warning, because select() cannot see past FD_SETSIZE. The
//! containers on the Docker 27 hosts have always run with a high limit, so
//! nothing in our applications depends on it.

/// The kernel's ceiling for RLIMIT_NOFILE. A hard limit of "unlimited"
/// cannot be used as a soft limit; setrlimit() refuses anything above this.
fn nr_open() -> u64 {
    std::fs::read_to_string("/proc/sys/fs/nr_open")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(1 << 20)
}

/// What the soft limit should become, or None when it is already there.
fn target(soft: u64, hard: u64, ceiling: u64) -> Option<u64> {
    let want = if hard == libc::RLIM_INFINITY as u64 { ceiling } else { hard.min(ceiling) };
    (soft < want).then_some(want)
}

/// Raises the soft RLIMIT_NOFILE to the hard one. Returns the old and new
/// soft limits when it changed something, an error when setrlimit failed.
pub fn raise_nofile() -> Result<Option<(u64, u64)>, std::io::Error> {
    unsafe {
        let mut lim: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let soft = lim.rlim_cur as u64;
        let Some(want) = target(soft, lim.rlim_max as u64, nr_open()) else {
            return Ok(None);
        };
        lim.rlim_cur = want as libc::rlim_t;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some((soft, want)))
    }
}

#[cfg(test)]
mod tests {
    use super::target;

    const INF: u64 = libc::RLIM_INFINITY as u64;

    #[test]
    fn docker_29_default_is_raised_to_hard() {
        assert_eq!(target(1024, 524288, 1 << 20), Some(524288));
    }

    #[test]
    fn already_at_hard_is_left_alone() {
        assert_eq!(target(1048576, 1048576, 1 << 20), None);
        assert_eq!(target(524288, 524288, 1 << 20), None);
    }

    #[test]
    fn unlimited_hard_stops_at_nr_open() {
        assert_eq!(target(1024, INF, 1 << 20), Some(1 << 20));
    }

    #[test]
    fn hard_above_nr_open_stops_at_nr_open() {
        assert_eq!(target(1024, 1 << 30, 1 << 20), Some(1 << 20));
    }
}
