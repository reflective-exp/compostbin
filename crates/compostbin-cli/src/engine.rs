use compostbin_containerization::{FrameworkBuilder, FrameworkMachine, Store, StoreError, describe, sweep};
use compostbin_core::image;
use compostbin_core::session::Session;
use std::error::Error;
use std::fmt;
use std::io::IsTerminal;
use std::time::{Duration, Instant};

const NOTIFY_AFTER: Duration = Duration::from_secs(30);

pub fn build_base_image(session: &Session, cache: bool) -> Result<i32, Box<dyn Error>> {
  let store = image::store(session.resolver());

  println!("building {} into {}", session.manifest.project.image, store.display());

  if !session.manifest.image.is_empty() {
    println!("then {}", session.image());
  }

  let started = Instant::now();
  let built = image::build(session, &FrameworkBuilder::new(Store::at(store)), cache);

  if std::io::stderr().is_terminal()
    && let Some(notification) = notification(built.is_ok(), started.elapsed())
  {
    eprint!("{notification}");
  }

  built?;

  Ok(0)
}

/// An OSC 9 desktop notification, or `None` for a build shorter than [`NOTIFY_AFTER`].
fn notification(succeeded: bool, elapsed: Duration) -> Option<String> {
  let outcome = if succeeded { "finished" } else { "failed" };

  (elapsed >= NOTIFY_AFTER).then(|| format!("\x1b]9;compostbin build {outcome}\x1b\\"))
}

pub fn clean(session: &Session, all: bool) -> Result<i32, Box<dyn Error>> {
  let swept = sweep(&Store::at(image::store(session.resolver())), &session.sessions_dir());

  for path in swept.removed {
    println!("removed {}", path.display());
  }

  if let Some(blobs) = &swept.blobs
    && let Some(description) = describe(blobs)
  {
    if blobs.is_err() {
      eprintln!("compostbin: {description}");
    } else {
      println!("{description}");
    }
  }

  let verb = if all { "removed" } else { "cleared" };

  for path in session.clean(all)? {
    println!("{verb} {}", path.display());
  }

  Ok(0)
}

#[derive(Debug)]
pub struct Unready(StoreError);

impl fmt::Display for Unready {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(formatter, "{}; run `compostbin build`", self.0)
  }
}

impl Error for Unready {
  fn source(&self) -> Option<&(dyn Error + 'static)> {
    Some(&self.0)
  }
}

pub fn select(session: &Session) -> Result<(Store, FrameworkMachine), Unready> {
  let store = Store::at(image::store(session.resolver()));

  store.ready().map_err(Unready)?;

  let machine = FrameworkMachine::new(session.sessions_dir(), store.clone())
    .reporting(|error| eprintln!("compostbin: a session client went away: {error}"));

  Ok((store, machine))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn notifies_only_after_a_long_build() {
    assert_eq!(notification(true, NOTIFY_AFTER - Duration::from_millis(1)), None);
    assert_eq!(
      notification(true, NOTIFY_AFTER).as_deref(),
      Some("\x1b]9;compostbin build finished\x1b\\")
    );
    assert_eq!(
      notification(false, NOTIFY_AFTER).as_deref(),
      Some("\x1b]9;compostbin build failed\x1b\\")
    );
  }
}
