//! Virtualization.framework keeps a host file open for each shared file or directory the guest kernel has cached,
//! so a guest that reads a large tree can exhaust the host's open-file limit.

use crate::manifest::Percent;
use compostbin_engine::error::EngineError;
use compostbin_engine::machine::GuestCache;
use std::ffi::CStr;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const CHECK_INTERVAL: Duration = Duration::from_secs(5);
const STOP_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub struct OpenFiles {
  pub used: u64,
  pub limit: u64,
}

impl OpenFiles {
  pub fn host() -> io::Result<Self> {
    Ok(Self {
      used: sysctl(c"kern.num_files")?,
      limit: sysctl(c"kern.maxfiles")?,
    })
  }
}

fn sysctl(name: &CStr) -> io::Result<u64> {
  let mut value: libc::c_int = 0;
  let mut size = size_of::<libc::c_int>();

  // SAFETY: `value` is a `c_int` and `size` says so, which bounds what sysctlbyname writes.
  let read = unsafe {
    libc::sysctlbyname(
      name.as_ptr(),
      (&raw mut value).cast(),
      &mut size,
      std::ptr::null_mut(),
      0,
    )
  };

  let name = name.to_string_lossy();
  if read < 0 {
    let error = io::Error::last_os_error();
    return Err(io::Error::new(error.kind(), format!("{name}: {error}")));
  }

  u64::try_from(value).map_err(|_| io::Error::other(format!("{name} is negative: {value}")))
}

#[derive(Debug)]
pub enum WatchdogError {
  Count(io::Error),
  Engine(EngineError),
}

impl fmt::Display for WatchdogError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Count(error) => write!(formatter, "counting the host's open files: {error}"),
      Self::Engine(error) => error.fmt(formatter),
    }
  }
}

impl std::error::Error for WatchdogError {}

/// Checks at once, then every `interval` until `stop`, evicting the guest's cache whenever the open files exceed
/// `threshold`.
pub(super) fn watch(
  cache: &dyn GuestCache,
  threshold: Percent,
  open_files: impl Fn() -> io::Result<OpenFiles>,
  interval: Duration,
  stop: &AtomicBool,
) -> Result<(), WatchdogError> {
  let check = || {
    let files = open_files().map_err(WatchdogError::Count)?;

    if threshold.exceeded_by(files.used, files.limit) {
      cache.evict().map_err(WatchdogError::Engine)?;
    }
    Ok(())
  };

  check()?;
  let mut checked = Instant::now();

  while !stop.load(Ordering::Relaxed) {
    std::thread::sleep(STOP_INTERVAL);

    if checked.elapsed() >= interval {
      check()?;
      checked = Instant::now();
    }
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::AtomicUsize;

  #[derive(Default)]
  struct Counting {
    evictions: AtomicUsize,
    fails: bool,
  }

  impl GuestCache for Counting {
    fn evict(&self) -> Result<(), EngineError> {
      self.evictions.fetch_add(1, Ordering::Relaxed);

      if self.fails {
        return Err(EngineError::unavailable("evict the cache", "the agent is gone"));
      }
      Ok(())
    }
  }

  fn percent(number: i64) -> Percent {
    Percent::try_from(number).expect("a percentage")
  }

  /// Checks `checks` times, then stops.
  fn watch_for(checks: usize, cache: &Counting, threshold: i64, used: u64, limit: u64) -> Result<(), WatchdogError> {
    let stop = AtomicBool::new(false);
    let checked = AtomicUsize::new(0);

    watch(
      cache,
      percent(threshold),
      || {
        if checked.fetch_add(1, Ordering::Relaxed) + 1 >= checks {
          stop.store(true, Ordering::Relaxed);
        }
        Ok(OpenFiles { used, limit })
      },
      Duration::ZERO,
      &stop,
    )
  }

  #[test]
  fn evicts_at_every_check_while_the_host_is_past_the_threshold() {
    let cache = Counting::default();

    watch_for(3, &cache, 75, 800, 1000).expect("watch should succeed");

    assert_eq!(cache.evictions.load(Ordering::Relaxed), 3);
  }

  #[test]
  fn leaves_the_cache_alone_below_the_threshold() {
    let cache = Counting::default();

    watch_for(3, &cache, 75, 750, 1000).expect("watch should succeed");

    assert_eq!(cache.evictions.load(Ordering::Relaxed), 0);
  }

  #[test]
  fn stops_at_the_first_failed_eviction() {
    let cache = Counting {
      fails: true,
      ..Counting::default()
    };

    let error = watch_for(3, &cache, 0, 1, 1000).expect_err("the eviction failed");

    assert!(matches!(error, WatchdogError::Engine(_)), "{error}");
    assert_eq!(cache.evictions.load(Ordering::Relaxed), 1);
  }

  #[test]
  fn stops_when_the_host_cannot_be_counted() {
    let cache = Counting::default();

    let error = watch(
      &cache,
      percent(0),
      || Err(io::Error::other("no such sysctl")),
      Duration::ZERO,
      &AtomicBool::new(false),
    )
    .expect_err("counting failed");

    assert!(error.to_string().contains("counting the host's open files"), "{error}");
    assert_eq!(cache.evictions.load(Ordering::Relaxed), 0);
  }

  #[test]
  fn reads_the_hosts_open_files() {
    let files = OpenFiles::host().expect("the host should report its open files");

    assert!(
      files.used > 0 && files.used <= files.limit,
      "{files:?} should be some files, within the limit"
    );
  }
}
