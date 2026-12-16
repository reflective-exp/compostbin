pub mod config;
mod engine;
mod host;
mod mounts;

use crate::session::Session;
use crate::session::credentials::CredentialStore;
use compostbin_engine::images::Images;
use compostbin_engine::machine::Machine;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
  Fail,
  Ok,
  Warn,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Check {
  pub detail: String,
  /// Printed one per line under `detail`, which must not repeat them.
  pub items: Vec<String>,
  pub name: &'static str,
  pub status: Status,
}

pub fn diagnose(
  session: &Session,
  images: &impl Images,
  machine: &impl Machine,
  credentials: &impl CredentialStore,
  api_key_present: bool,
) -> Vec<Check> {
  let references = images.references();
  let running = session.is_running(machine);

  vec![
    engine::version(machine),
    engine::store(references.as_deref()),
    engine::base_image(session, images, references.as_deref()),
    mounts::mounted_paths(session),
    mounts::dangling_symlinks(session),
    mounts::live_mounts(session, running),
    mounts::root_breadth(session),
    host::credentials(session, credentials, api_key_present),
    host::allowlist(session),
    host::ports(session),
    host::sockets(session),
  ]
}

fn check(name: &'static str, status: Status, detail: impl Into<String>) -> Check {
  Check {
    detail: detail.into(),
    items: Vec::new(),
    name,
    status,
  }
}

/// `detail` heads the list, so it must not name any item.
fn listed(name: &'static str, status: Status, detail: impl Into<String>, items: Vec<String>) -> Check {
  Check {
    items,
    ..check(name, status, detail)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::manifest::TomlFile;
  use crate::session::credentials::{CREDENTIALS_FILE_NAME, FakeStore};
  use crate::session::fixtures;
  use crate::session::record::Record;
  use compostbin_engine::fake::RecordingEngine;
  use std::path::Path;
  use tempfile::TempDir;

  fn diagnose(
    session: &Session,
    engine: &RecordingEngine,
    credentials: &impl CredentialStore,
    api_key_present: bool,
  ) -> Vec<Check> {
    super::diagnose(session, engine, engine, credentials, api_key_present)
  }

  const LOGIN: &str = r#"{"claudeAiOauth":{"expiresAt":1000}}"#;

  fn in_keychain() -> FakeStore {
    FakeStore::from(LOGIN)
  }

  fn session(home: &TempDir, roots: &str) -> Session {
    let base = home.path().canonicalize().expect("canonical temp");
    std::fs::create_dir_all(base.join("workspace")).expect("create root");

    let mut session = fixtures::session_at(
      &base,
      &format!(
        "[claude]\nhome = \"{}\"\n\n[project]\nname = \"cb\"\n\n[workspace]\nroots = [{roots}]\n",
        base.join("claude-home").display()
      ),
      "project",
    );
    session.user.claude.keychain = true;
    session
  }

  fn check<'a>(checks: &'a [Check], name: &str) -> &'a Check {
    checks
      .iter()
      .find(|check| check.name == name)
      .unwrap_or_else(|| panic!("no {name:?} check in {checks:?}"))
  }

  fn quoted(path: &Path, suffix: &str) -> String {
    format!("\"{}\"", path.join(suffix).display())
  }

  fn findings(check: &Check) -> String {
    check.items.join("\n")
  }

  #[test]
  fn reports_a_store_it_cannot_read() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::new(),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "image store").status, Status::Fail);
    assert!(
      check(&checks, "image store")
        .detail
        .contains("compostbin build"),
      "detail should name the fix: {:?}",
      check(&checks, "image store")
    );
    assert_eq!(
      check(&checks, "base image").status,
      Status::Fail,
      "an unreadable store cannot confirm the image"
    );
  }

  #[test]
  fn reports_a_missing_base_image() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["debian:stable-slim"]),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "image store").status, Status::Ok);
    assert_eq!(check(&checks, "base image").status, Status::Fail);
    assert!(
      check(&checks, "base image")
        .detail
        .contains("compostbin build"),
      "detail should name the fix: {:?}",
      check(&checks, "base image")
    );
  }

  #[test]
  fn reports_a_base_image_missing_a_blob() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let session = session(&home, &quoted(&base, "workspace"));
    let image = session.manifest.project.image.clone();

    let checks = diagnose(
      &session,
      &RecordingEngine::missing(&[&image], "blob sha256:abc"),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "base image").status, Status::Fail);
    assert_eq!(
      check(&checks, "base image").detail,
      format!("{image} is missing blob sha256:abc; run `compostbin build`")
    );
  }

  #[test]
  fn passes_a_healthy_host() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    assert_eq!(
      checks
        .iter()
        .filter(|check| check.status != Status::Ok)
        .collect::<Vec<_>>(),
      Vec::<&Check>::new()
    );
    assert_eq!(check(&checks, "engine").detail, compostbin_engine::fake::VERSION);
  }

  #[test]
  fn names_a_mounted_path_that_does_not_exist() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "not-there")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let mounts = check(&checks, "mounted paths");
    assert_eq!(mounts.status, Status::Fail);
    assert!(
      findings(mounts).contains(&base.join("not-there").display().to_string()),
      "detail should name the missing path: {mounts:?}"
    );
  }

  #[test]
  fn warns_about_a_symlink_that_will_dangle_in_the_container() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    std::fs::create_dir_all(base.join("workspace/project")).expect("create project");
    std::fs::create_dir_all(base.join("elsewhere")).expect("create elsewhere");
    std::os::unix::fs::symlink(base.join("elsewhere"), base.join("workspace/project/vendor")).expect("create symlink");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let dangling = check(&checks, "dangling symlinks");
    assert_eq!(dangling.status, Status::Warn);
    assert!(
      findings(dangling).contains("vendor") && findings(dangling).contains("elsewhere"),
      "detail should name the link and where it points: {dangling:?}"
    );
  }

  #[test]
  fn warns_about_a_root_covering_the_whole_home_directory() {
    let home = TempDir::new().expect("temp dir");

    let checks = diagnose(
      &session(&home, "\"~\""),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let breadth = check(&checks, "mount breadth");
    assert_eq!(breadth.status, Status::Warn);
    assert!(
      findings(breadth).contains(
        &home
          .path()
          .canonicalize()
          .expect("canonical temp")
          .display()
          .to_string()
      ),
      "detail should name the broad root: {breadth:?}"
    );
  }

  #[test]
  fn accepts_an_api_key_when_the_keychain_is_empty() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &FakeStore::default(),
      true,
    );

    assert_eq!(check(&checks, "credentials").status, Status::Ok);
    assert_eq!(check(&checks, "credentials").detail, "ANTHROPIC_API_KEY is set");
  }

  #[test]
  fn fails_when_there_is_no_way_to_authenticate() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &FakeStore::default(),
      false,
    );

    assert_eq!(check(&checks, "credentials").status, Status::Fail);
  }

  #[test]
  fn ignores_keychain_when_not_seeding() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    session.user.claude.keychain = false;

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "credentials").status, Status::Fail);
    assert!(
      check(&checks, "credentials")
        .detail
        .contains("keychain is off"),
      "detail should name the setting: {:?}",
      check(&checks, "credentials")
    );
  }

  #[test]
  fn accepts_a_token_already_seeded_into_claude_home() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    std::fs::create_dir_all(base.join("claude-home")).expect("create claude home");
    std::fs::write(base.join("claude-home").join(CREDENTIALS_FILE_NAME), LOGIN).expect("write token");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &FakeStore::default(),
      false,
    );

    assert_eq!(check(&checks, "credentials").status, Status::Ok);
  }

  #[test]
  fn fails_when_claude_home_and_the_keychain_are_logged_out() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    std::fs::create_dir_all(base.join("claude-home")).expect("create claude home");
    std::fs::write(
      base.join("claude-home").join(CREDENTIALS_FILE_NAME),
      r#"{"mcpOAuth":{}}"#,
    )
    .expect("write credentials");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &FakeStore::from(r#"{"mcpOAuth":{}}"#),
      false,
    );

    assert_eq!(check(&checks, "credentials").status, Status::Fail);
  }

  #[test]
  fn warns_about_a_mounted_path_holding_credentials() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    session.manifest.paths.push(crate::manifest::PathEntry {
      local: false,
      readonly: true,
      source: base.join(".ssh").display().to_string(),
      target: None,
    });

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let breadth = check(&checks, "mount breadth");
    assert_eq!(breadth.status, Status::Warn);
    assert!(
      findings(breadth).contains(".ssh"),
      "detail should name the secret: {breadth:?}"
    );
  }

  #[test]
  fn warns_about_an_indirect_credential_path() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    std::fs::create_dir_all(base.join("workspace")).expect("create workspace");
    std::fs::create_dir_all(base.join(".ssh")).expect("create .ssh");
    std::os::unix::fs::symlink(base.join(".ssh"), base.join("keys")).expect("create symlink");
    let mut session = session(&home, &quoted(&base, "workspace"));
    for source in [base.join("workspace/../.ssh"), base.join("keys")] {
      session.manifest.paths.push(crate::manifest::PathEntry {
        local: false,
        readonly: true,
        source: source.display().to_string(),
        target: None,
      });
    }

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let breadth = check(&checks, "mount breadth");
    assert_eq!(breadth.status, Status::Warn);
    assert!(
      findings(breadth).contains("workspace/../.ssh") && findings(breadth).contains("keys"),
      "both routes to .ssh should be named: {breadth:?}"
    );
  }

  #[test]
  fn lists_each_socket_and_whether_anything_listens_behind_it() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    let live = base.join("live.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&live).expect("bind a host socket");
    let dead = base.join("dead.sock");
    session.manifest.host.sockets = [
      (
        "dead".to_string(),
        crate::manifest::HostSocket::new(dead.display().to_string()),
      ),
      (
        "live".to_string(),
        crate::manifest::HostSocket::new(live.display().to_string()),
      ),
    ]
    .into();

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let sockets = check(&checks, "host sockets");
    assert_eq!(sockets.status, Status::Warn, "{sockets:?}");
    assert_eq!(
      sockets.items,
      [
        format!(
          "/run/compostbin/sockets/dead → {} — nothing is listening on the host, so it would only refuse",
          dead.display()
        ),
        format!("/run/compostbin/sockets/live → {}", live.display()),
      ]
    );
    assert_eq!(check(&checks, "host ports").status, Status::Ok, "sockets are not ports");
  }

  #[test]
  fn fails_a_socket_whose_source_names_an_unset_variable() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    session.manifest.host.ports = vec![7001];
    session.manifest.host.sockets = [(
      "mcp".to_string(),
      crate::manifest::HostSocket::new("${COMPOSTBIN_TEST_UNSET}"),
    )]
    .into();

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let sockets = check(&checks, "host sockets");
    assert_eq!(sockets.status, Status::Fail, "{sockets:?}");
    assert_eq!(
      sockets.detail,
      "socket `mcp`'s source: `$COMPOSTBIN_TEST_UNSET` is unset or empty"
    );
    assert_eq!(
      check(&checks, "host ports").items.len(),
      1,
      "a socket's source does not stop the ports from being listed"
    );
  }

  #[test]
  fn lists_every_command_the_guest_can_run_on_the_host() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    session.manifest.host = toml::from_str(
      "[commands.test]\nargv = [\"cargo\", \"nextest\", \"run\"]\n\n[commands.test-one]\narguments = true\nargv = [\"cargo\", \"nextest\", \"run\"]\n",
    )
    .expect("host config should parse");

    let checks = diagnose(
      &session,
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let allowlist = check(&checks, "host commands");
    assert_eq!(
      allowlist.status,
      Status::Warn,
      "a command the guest may append arguments to deserves a warning: {allowlist:?}"
    );
    assert_eq!(
      allowlist.items,
      [
        "test = cargo nextest run",
        "test-one = cargo nextest run (+ guest arguments)"
      ],
      "one command per line, the widened one marked: {allowlist:?}"
    );
  }

  #[test]
  fn warns_when_the_running_container_predates_a_manifest_change() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let mut session = session(&home, &quoted(&base, "workspace"));
    Record::of(&session.mounts(), &session.manifest.host)
      .save(&session.mount_record())
      .expect("recording the started container should succeed");

    std::fs::create_dir_all(base.join("vendor")).expect("create vendor");
    session.manifest.paths.push(crate::manifest::PathEntry {
      local: false,
      readonly: false,
      source: base.join("vendor").display().to_string(),
      target: None,
    });

    let checks = diagnose(
      &session,
      &RecordingEngine::with_running(&["compostbin-cb"]),
      &in_keychain(),
      false,
    );

    let mounts = check(&checks, "container mounts");
    assert_eq!(mounts.status, Status::Warn);
    assert!(
      findings(mounts).contains("vendor"),
      "detail should name the path that is not really mounted: {mounts:?}"
    );
    assert!(
      mounts.detail.contains("`compostbin run` again"),
      "the fix is not guessable, so it has to be printed: {mounts:?}"
    );
  }

  #[test]
  fn accepts_a_running_container_that_matches_the_manifest() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");
    let session = session(&home, &quoted(&base, "workspace"));
    Record::of(&session.mounts(), &session.manifest.host)
      .save(&session.mount_record())
      .expect("recording the started container should succeed");

    let checks = diagnose(
      &session,
      &RecordingEngine::with_running(&["compostbin-cb"]),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "container mounts").status, Status::Ok);
  }

  #[test]
  fn says_nothing_is_running_rather_than_warning() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    let mounts = check(&checks, "container mounts");
    assert_eq!(mounts.status, Status::Ok);
    assert!(mounts.detail.contains("not running"), "{mounts:?}");
  }

  #[test]
  fn warns_about_a_running_container_that_was_never_recorded() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_running(&["compostbin-cb"]),
      &in_keychain(),
      false,
    );

    let mounts = check(&checks, "container mounts");
    assert_eq!(
      mounts.status,
      Status::Warn,
      "an unrecorded container is one we can say nothing about: {mounts:?}"
    );
  }

  #[test]
  fn reports_no_host_channel_when_none_is_declared() {
    let home = TempDir::new().expect("temp dir");
    let base = home.path().canonicalize().expect("canonical temp");

    let checks = diagnose(
      &session(&home, &quoted(&base, "workspace")),
      &RecordingEngine::with_images(&["compostbin/base:latest"]),
      &in_keychain(),
      false,
    );

    assert_eq!(check(&checks, "host commands").status, Status::Ok);
  }
}
