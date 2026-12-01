//! Each host command has its own session, so the terminal's signals reach it only by being passed on.

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::os::fd::IntoRawFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

const FORWARDED: [libc::c_int; 2] = [libc::SIGHUP, libc::SIGINT];

static CAUGHT: AtomicI32 = AtomicI32::new(-1);
static GROUPS: Mutex<BTreeSet<libc::pid_t>> = Mutex::new(BTreeSet::new());

fn groups() -> MutexGuard<'static, BTreeSet<libc::pid_t>> {
  GROUPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets the command's group when dropped.
pub struct Registered(libc::pid_t);

impl Drop for Registered {
  fn drop(&mut self) {
    groups().remove(&self.0);
  }
}

/// `command` must call setsid, so that its pid names its group. Holds the lock across the spawn, so a signal
/// cannot arrive between a command starting and being registered.
pub fn spawn(command: &mut Command) -> io::Result<(Child, Registered)> {
  let mut groups = groups();
  let child = command.spawn()?;
  let group = child.id() as libc::pid_t;
  groups.insert(group);

  Ok((child, Registered(group)))
}

/// Process-wide. A signal already ignored, as under nohup, stays ignored.
pub fn forward() -> io::Result<()> {
  static INSTALLED: Once = Once::new();
  let mut installed = Ok(());

  INSTALLED.call_once(|| installed = install());

  installed
}

fn install() -> io::Result<()> {
  let (mut caught, sender) = UnixStream::pair()?;
  CAUGHT.store(sender.into_raw_fd(), Ordering::Relaxed);

  std::thread::Builder::new().spawn(move || {
    let mut signal = [0];

    if caught.read_exact(&mut signal).is_ok() {
      pass_on(signal[0].into());
    }
  })?;

  for signal in FORWARDED {
    // SAFETY: `note` only writes to a descriptor, which is async-signal-safe.
    unsafe {
      if libc::signal(signal, note as *const () as libc::sighandler_t) == libc::SIG_IGN {
        libc::signal(signal, libc::SIG_IGN);
      }
    }
  }

  Ok(())
}

extern "C" fn note(signal: libc::c_int) {
  let byte = signal as u8;

  // SAFETY: write is async-signal-safe, and `byte` outlives the call.
  unsafe {
    libc::write(CAUGHT.load(Ordering::Relaxed), (&raw const byte).cast(), 1);
  }
}

/// Keeps the lock, so no command starts before the process ends.
fn pass_on(signal: libc::c_int) {
  let groups = groups();

  // SAFETY: none of these touch memory.
  unsafe {
    for group in groups.iter() {
      libc::killpg(*group, signal);
    }

    libc::signal(signal, libc::SIG_DFL);
    libc::kill(libc::getpid(), signal);
  }

  // The kill may be delivered on another thread, after this one returns.
  loop {
    std::thread::park();
  }
}
