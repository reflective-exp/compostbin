//! Progress in a terminal's tab, title bar or dock icon, via OSC 9;4.

use super::stdio::is_tty;

const CLEAR: &str = "\x1b]9;4;0\x1b\\";
const INDETERMINATE: &str = "\x1b]9;4;3\x1b\\";

const TERMINATION_SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGTERM];

/// Clears the terminal's progress on drop, SIGINT or SIGTERM.
pub struct Indicator {
  previous: [libc::sighandler_t; 2],
}

impl Indicator {
  /// Indeterminate until a percentage is set. `None` unless stderr is a terminal that can show progress.
  pub fn new() -> Option<Self> {
    let variable = |name| std::env::var(name).unwrap_or_default();

    if !is_tty(libc::STDERR_FILENO) || !supported(&variable("TERM_PROGRAM"), &variable("TERM_FEATURES")) {
      return None;
    }

    let previous = TERMINATION_SIGNALS.map(catch);
    eprint!("{INDETERMINATE}");

    Some(Self { previous })
  }

  pub fn set(&self, percent: i64) {
    eprint!("\x1b]9;4;1;{percent}\x1b\\");
  }
}

impl Drop for Indicator {
  fn drop(&mut self) {
    eprint!("{CLEAR}");

    for (signal, previous) in TERMINATION_SIGNALS.into_iter().zip(self.previous) {
      // SAFETY: `previous` is what `signal` returned for this same signal.
      unsafe {
        libc::signal(signal, previous);
      }
    }
  }
}

/// Progress through a known number of phases.
pub struct Phases {
  indicator: Option<Indicator>,
  completed: usize,
  total: usize,
}

impl Phases {
  pub fn new(total: usize) -> Self {
    let phases = Self {
      indicator: Indicator::new(),
      completed: 0,
      total,
    };
    phases.show();

    phases
  }

  pub fn complete(&mut self, count: usize) {
    self.completed += count;
    self.show();
  }

  pub fn show(&self) {
    if let Some(indicator) = &self.indicator {
      indicator.set((self.completed * 100 / self.total) as i64);
    }
  }
}

/// iTerm2 also uses OSC 9 for notifications, so it must report the progress feature, `P` in `TERM_FEATURES`.
fn supported(program: &str, features: &str) -> bool {
  program != "iTerm.app"
    || features
      .split('P')
      .skip(1)
      .any(|rest| !rest.starts_with(|next: char| next.is_ascii_lowercase()))
}

/// Returns the previous handler. A signal already ignored, as under nohup, stays ignored.
fn catch(signal: libc::c_int) -> libc::sighandler_t {
  // SAFETY: `clear_and_reraise` makes only async-signal-safe calls.
  unsafe {
    let previous = libc::signal(signal, clear_and_reraise as *const () as libc::sighandler_t);

    if previous == libc::SIG_IGN {
      libc::signal(signal, libc::SIG_IGN);
    }

    previous
  }
}

extern "C" fn clear_and_reraise(signal: libc::c_int) {
  // SAFETY: write, signal and raise are async-signal-safe, and `CLEAR` is static.
  unsafe {
    libc::write(libc::STDERR_FILENO, CLEAR.as_ptr().cast(), CLEAR.len());
    libc::signal(signal, libc::SIG_DFL);
    libc::raise(signal);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn asks_only_iterm_to_report_the_feature() {
    assert!(supported("ghostty", ""));
    assert!(supported("", ""));
    assert!(!supported("iTerm.app", ""));
    assert!(!supported("iTerm.app", "T3CwLrMSc7UUw9Ts3BFGsSyHNoSxF"));
    assert!(supported("iTerm.app", "T3CwLrMSc7UUw9Ts3BFGsSyHNoSxFP"));
    assert!(supported("iTerm.app", "T3PSx"));
    assert!(!supported("iTerm.app", "T3PxF"), "Px is another feature");
  }
}
