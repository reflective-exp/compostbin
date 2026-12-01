use compostbin_test::{Project, Terminal, poll_until, signed_binary};
use std::process::Command;
use std::time::Duration;

/// Exiting as the terminal's session leader hangs up its foreground group, which compostbin shares.
const HANG_UP: &str =
  r#"exec 3<&0; "$0" exec -t compostbin-host hold <&3 & until [ -s held.pid ]; do sleep 0.1; done; exit 0"#;

fn hang_up_during(name: &str, tty: bool) {
  let project = Project::new(name);
  project.manifest(&format!(
    r#"
[host.commands.hold]
argv = ["sh", "-c", "echo $$ > held.pid; exec sleep 60"]
tty = {tty}
"#
  ));

  let mut command = Command::new("sh");
  command
    .args(["-c", HANG_UP])
    .arg(signed_binary())
    .current_dir(project.dir())
    .env("HOME", project.home());
  let (shown, _) = Terminal::attach(command).finish();

  let held: i32 = project
    .read("held.pid")
    .trim()
    .parse()
    .unwrap_or_else(|_| panic!("the host command did not start: {shown}"));

  poll_until(Duration::from_secs(10), "the host command to be hung up", || {
    // SAFETY: signal 0 only asks whether the process exists.
    (unsafe { libc::kill(held, 0) } < 0).then_some(())
  });
}

#[test]
fn closing_the_terminal_ends_a_piped_host_command() {
  hang_up_during("cbt-hangup-pipes", false);
}

#[test]
fn closing_the_terminal_ends_a_tty_host_command() {
  hang_up_during("cbt-hangup-tty", true);
}
