use compostbin_core::image;
use compostbin_test::{Project, stderr, stdout};

#[test]
fn built_base_is_not_rebuilt() {
  let project = Project::new("cbt-build");

  let output = project.compostbin(&["build"]);

  assert!(output.status.success(), "build failed: {}", stderr(&output));
  assert!(
    stderr(&output).contains("is already built"),
    "a second build should be a no-op, not another Debian: {}",
    stderr(&output)
  );
}

#[test]
fn reports_each_completed_phase_to_the_terminal() {
  let project = Project::new("cbt-build-progress");
  project.manifest("[image]\nrun = [\"echo one\", \"echo two\"]\n");

  let (shown, status) = project.on_a_terminal(&["build"]).finish();

  assert!(status.success(), "build failed: {shown}");
  let reported: Vec<&str> = shown
    .split("\x1b]9;4;")
    .skip(1)
    .filter_map(|rest| rest.split_once("\x1b\\"))
    .map(|(progress, _)| progress)
    .collect();
  assert_eq!(
    reported,
    ["3", "1;0", "1;58", "1;66", "1;75", "1;83", "1;91", "1;100", "0"],
    "one bar: the built base, then the project's rootfs, two steps, layer and image: {shown:?}"
  );
}

#[test]
fn names_the_store_it_provisions() {
  let project = Project::new("cbt-build-store");

  let output = project.compostbin(&["build"]);
  let store = image::store(project.session().resolver());

  assert!(
    stdout(&output).contains(&format!("building compostbin/base:latest into {}", store.display())),
    "stdout: {}",
    stdout(&output)
  );
  for provisioned in ["state.json", "kernels", "initfs", "content"] {
    assert!(
      store.join(provisioned).exists(),
      "a provisioned store holds {provisioned}"
    );
  }
}

#[test]
fn build_removes_kernels_and_init_images_older_than_its_own() {
  let project = Project::new("cbt-build-retire");
  let store = image::store(project.session().resolver());
  let old_kernel = store.join("kernels/vmlinux-0.0.1");
  let old_initfs = store.join("initfs/vminit-0.0.1.ext4");
  let new_kernel = store.join("kernels/vmlinux-999.0.0");
  let new_initfs = store.join("initfs/vminit-999.0.0.ext4");
  for planted in [&old_kernel, &old_initfs, &new_kernel, &new_initfs] {
    std::fs::write(planted, "").expect("a planted file");
  }

  let output = project.compostbin(&["build"]);

  assert!(output.status.success(), "build failed: {}", stderr(&output));
  for newer in [&new_kernel, &new_initfs] {
    assert!(newer.exists(), "{} should be kept", newer.display());
  }
  for old in [&old_kernel, &old_initfs] {
    assert!(!old.exists(), "{} should be removed", old.display());
    assert!(
      stderr(&output).contains(&format!("removed {}", old.display())),
      "stderr: {}",
      stderr(&output)
    );
  }
}

#[test]
fn unbuilt_image_stops_the_session() {
  let project = Project::new("cbt-build-missing");
  project.manifest(
    r#"
[project]
image = "compostbin/never-built:latest"
"#,
  );

  let output = project.guest("echo unreachable");

  assert!(!output.status.success(), "there is no image to start");
  assert!(
    stderr(&output).contains("compostbin/never-built:latest"),
    "the error should name the image it could not find: {}",
    stderr(&output)
  );
}
