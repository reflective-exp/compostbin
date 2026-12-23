use compostbin_core::session::CLAUDE_HOME_TARGET;
use compostbin_test::{Project, stderr};

#[test]
fn project_is_the_workdir_and_writes_reach_the_host() {
  let project = Project::new("cbt-project-dir");
  project.write("from-the-host.txt", "written on the host\n");

  let seen = project.guest_output(
    "pwd \
     && cat from-the-host.txt \
     && echo 'written in the guest' > from-the-guest.txt",
  );

  assert_eq!(
    seen, "/workspace/cbt-project-dir\nwritten on the host",
    "the session starts in the project, which is mounted under its own name"
  );
  assert_eq!(
    project.read("from-the-guest.txt"),
    "written in the guest\n",
    "an edit in the guest lands directly on the host, with nothing to sync"
  );
}

#[test]
fn extra_path_mounts_under_its_basename() {
  let project = Project::new("cbt-extra-path");
  let libfoo = project.sibling("libfoo", &[("marker", "a sibling checkout\n")]);
  project.mount(&libfoo, false);

  assert_eq!(
    project.guest_output("cat /workspace/libfoo/marker && echo written > /workspace/libfoo/new && echo ok"),
    "a sibling checkout\nok",
    "a declared path is mounted, and writable unless it says otherwise"
  );
  assert_eq!(std::fs::read_to_string(libfoo.join("new")).expect("read"), "written\n");
}

#[test]
fn readonly_path_refuses_writes() {
  let project = Project::new("cbt-readonly");
  let notes = project.sibling("notes", &[("kept", "read me\n")]);
  project.mount(&notes, true);

  assert_eq!(
    project.guest_output("cat /workspace/notes/kept"),
    "read me",
    "read-only is still readable"
  );

  let refused = project.guest("echo scribble > /workspace/notes/kept");

  assert!(!refused.status.success(), "a read-only mount must refuse a write");
  assert!(
    stderr(&refused).contains("Read-only file system"),
    "the guest should be told why: {}",
    stderr(&refused)
  );
  assert_eq!(
    std::fs::read_to_string(notes.join("kept")).expect("read"),
    "read me\n",
    "and the host file is untouched"
  );
}

#[test]
fn a_declared_target_is_where_the_path_lands() {
  let project = Project::new("cbt-target");
  let vendor = project.sibling("vendor", &[("marker", "at a fixed path\n")]);

  project.manifest(&format!(
    r#"
[[paths]]
source = "{}"
target = "/opt/vendor"
"#,
    vendor.display()
  ));

  assert_eq!(
    project.guest_output("cat /opt/vendor/marker"),
    "at a fixed path",
    "a declared target is an absolute guest path, not a name under /workspace"
  );
  assert_eq!(
    project.guest_output("ls /workspace"),
    "cbt-target",
    "and a path that named one is not also mounted under its basename"
  );
}

#[test]
fn the_local_manifest_mounts_too() {
  let project = Project::new("cbt-local");
  let shared = project.sibling("shared", &[]);
  let scratch = project.sibling("scratch", &[("marker", "mine alone\n")]);

  project.mount(&shared, false);
  project.write(
    ".config/compostbin.local.toml",
    &format!(
      r#"
[[paths]]
readonly = true
source = "{}"
"#,
      scratch.display()
    ),
  );

  assert_eq!(
    project.guest_output("cat /workspace/scratch/marker"),
    "mine alone",
    "a path only the overlay names is mounted all the same"
  );
  assert!(
    !project
      .guest("echo scribble > /workspace/scratch/marker")
      .status
      .success(),
    "with the flags the overlay gave it"
  );
  assert_eq!(
    project.guest_output("ls /workspace | tr '\\n' ' '"),
    "cbt-local scratch shared",
    "the overlay adds to the committed manifest rather than replacing it"
  );
}

#[test]
fn project_inside_a_root_mounts_once() {
  let project = Project::new("cbt-in-root");
  let root = project.home();
  project.manifest(&format!(
    r#"
[workspace]
roots = ["{}"]
"#,
    root.display()
  ));

  let basename = root
    .file_name()
    .expect("the home has a basename")
    .to_string_lossy()
    .into_owned();

  assert_eq!(
    project.guest_output("pwd"),
    format!("/workspace/{basename}/cbt-in-root"),
    "the root is the mount; the project is a directory inside it"
  );
}

#[test]
fn an_excluded_path_is_private_to_the_guest() {
  let project = Project::new("cbt-exclude");
  project.write("node_modules/host-package/index.js", "from the host\n");
  project.write("packages/a/node_modules/nested/index.js", "from the host\n");
  project.write(".env", "SECRET=1\n");
  project.manifest("[workspace]\nexclude = [\"**/node_modules\", \".env\"]\n");

  assert_eq!(
    project.guest_output("ls -A node_modules packages/a/node_modules && wc -c < .env"),
    "node_modules:\n\npackages/a/node_modules:\n0",
    "excluded files and directories are initially empty"
  );
  assert_eq!(
    project.guest_output(
      "mkdir node_modules/guest-package \
       && echo guest | tee node_modules/guest-package/index.js .env \
       && stat -f -c %T node_modules",
    ),
    "guest\next2/ext3",
    "they are writable by the session's user and backed by ext4, not tmpfs"
  );
  assert_eq!(project.read(".env"), "SECRET=1\n");
  assert!(!project.dir().join("node_modules/guest-package").exists());
  assert_eq!(project.read("node_modules/host-package/index.js"), "from the host\n");
}

#[test]
fn an_excluded_path_in_a_readonly_mount_is_readonly() {
  let project = Project::new("cbt-exclude-readonly");
  let library = project.sibling("library", &[("kept", "read me\n")]);
  std::fs::create_dir(library.join("target")).expect("create target");
  std::fs::write(library.join("target/built"), "on the host\n").expect("write into target");
  project.manifest(&format!(
    r#"
[workspace]
exclude = ["target"]

[[paths]]
readonly = true
source = "{}"
"#,
    library.display()
  ));

  assert_eq!(
    project.guest_output("cat /workspace/library/kept && ls -A /workspace/library/target"),
    "read me",
    "the excluded directory is empty"
  );

  let refused = project.guest("touch /workspace/library/target/new");

  assert!(!refused.status.success(), "an excluded path must refuse a write");
  assert!(
    stderr(&refused).contains("Read-only file system"),
    "the guest should be told why: {}",
    stderr(&refused)
  );
}

#[test]
fn claude_home_outlives_the_container() {
  let project = Project::new("cbt-claude-home");

  project.guest_output(&format!("echo remembered > {CLAUDE_HOME_TARGET}/marker"));

  assert_eq!(
    std::fs::read_to_string(project.session().claude_home().join("marker")).expect("read the marker"),
    "remembered\n",
    "the guest's Claude home is a directory on the host that the container only borrows"
  );
  // A second `exec` creates a second container.
  assert_eq!(
    project.guest_output(&format!("cat {CLAUDE_HOME_TARGET}/marker")),
    "remembered",
    "the next container starts with the last one's home"
  );
}

#[test]
fn nothing_undeclared_is_mounted() {
  let project = Project::new("cbt-undeclared");
  let elsewhere = project.sibling("elsewhere", &[("secret", "not for the guest\n")]);

  assert_eq!(
    project.guest_output("ls /workspace"),
    "cbt-undeclared",
    "only what the manifest declares is under /workspace"
  );
  assert!(
    !project
      .guest(&format!("cat {}/secret", elsewhere.display()))
      .status
      .success(),
    "a host path outside every mount is not reachable by its host path either"
  );
}
