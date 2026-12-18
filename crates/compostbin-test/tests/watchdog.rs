use compostbin_test::{Project, Running, poll_until, stdout};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const FILES: usize = 1000;
const EVICTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Virtualization.framework holds a host descriptor for every shared file the
/// guest kernel has cached, and only evicting them from the guest releases them.
#[test]
fn the_host_lets_go_of_files_the_guest_read_once_its_open_files_pass_the_threshold() {
  let (evicting, _evicting_guest) = walked("cbt-watchdog-always", 0);
  let (keeping, _keeping_guest) = walked("cbt-watchdog-never", 100);

  poll_until(
    EVICTION_TIMEOUT,
    "the host to let go of the files the evicting guest read",
    || (held(&evicting.dir().join("tree")) < FILES / 10).then_some(()),
  );

  let kept = held(&keeping.dir().join("tree"));
  assert!(
    kept >= FILES / 2,
    "a guest that never evicts should leave the host holding the files it read, but it held {kept} of {FILES}: \
     without that, the other guest letting go proves nothing"
  );
}

/// The guest stays up, holding its cache, until the returned process is dropped.
fn walked(name: &str, threshold: u8) -> (Project, Running) {
  let project = Project::new(name);
  project.manifest(&format!(
    r#"
[watchdog]
host_open_files_percent = {threshold}
"#
  ));

  for index in 0..FILES {
    project.write(&format!("tree/{}/{index}", index % 10), "contents\n");
  }

  let guest = project.guest_in_background("cat tree/*/* > /dev/null && echo done > walked && read _");
  project.wait_for("walked");

  (project, guest)
}

/// Every process's open files under `directory`, as the host counts them.
fn held(directory: &Path) -> usize {
  let output = Command::new("lsof")
    .args(["-F", "n", "+D"])
    .arg(directory)
    .output()
    .expect("run lsof");

  stdout(&output)
    .lines()
    .filter(|line| line.starts_with('n'))
    .count()
}
