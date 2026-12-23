use super::nat;
use compostbin_engine::model::{EnvVar, Resources, RunSpec};
use containerization_framework::containerization::container::mount::MountOptions;
use containerization_framework::containerization::container::{Mount, linux_container};
use containerization_framework::containerization::vm::VMResources;
use std::path::Path;

pub fn environment(env: &[EnvVar]) -> Vec<String> {
  env
    .iter()
    .filter_map(|variable| match variable {
      EnvVar::Inherit(name) => std::env::var(name)
        .ok()
        .map(|value| format!("{name}={value}")),
      EnvVar::Set { name, value } => Some(format!("{name}={value}")),
    })
    .collect()
}

pub fn working_directory(workdir: Option<&Path>) -> String {
  workdir.map_or_else(|| "/".to_string(), |path| path.display().to_string())
}

pub fn share(source: &Path, destination: impl Into<String>, readonly: bool) -> Mount {
  let options: &[&str] = if readonly { &["ro"] } else { &[] };

  Mount::share(
    source.display().to_string(),
    destination,
    MountOptions {
      options,
      ..Default::default()
    },
  )
}

/// Adds a core and the guest kernel's memory so the container gets its full allocation.
pub fn vm(resources: Resources) -> VMResources {
  VMResources {
    cpus: resources.cpus + 1,
    memory_in_bytes: resources.memory_in_bytes + VMResources::GUEST_MEMORY_OVERHEAD,
  }
}

fn sysctl() -> [(String, String); 4] {
  [
    ("fs.inotify.max_user_instances".to_string(), "8192".to_string()),
    ("fs.inotify.max_user_watches".to_string(), "1048576".to_string()),
    ("fs.inotify.max_queued_events".to_string(), "65536".to_string()),
    ("vm.max_map_count".to_string(), "1048576".to_string()),
  ]
}

/// `excluded` are the mounts `scratch::mounts` returns for the spec's exclusions.
pub fn configure(
  spec: &RunSpec,
  excluded: Vec<Mount>,
) -> impl FnOnce(&mut linux_container::Configuration) -> Result<(), containerization_framework::Error> + Send + 'static
{
  let name = spec.name.clone();
  let resources = spec.resources;
  let arguments = spec.arguments.clone();
  let environment = environment(&spec.env);
  let working_directory = working_directory(spec.workdir.as_deref());
  let user = spec.user.clone();
  let mounts: Vec<Mount> = spec
    .mounts
    .iter()
    .map(|mount| share(&mount.source, mount.target.display().to_string(), mount.readonly))
    .chain(excluded)
    .collect();

  move |configuration: &mut linux_container::Configuration| {
    configuration.cpus = resources.cpus;
    configuration.memory_in_bytes = resources.memory_in_bytes;
    configuration.process.arguments = arguments;
    // Appended so the session's variables override the image's.
    configuration
      .process
      .environment_variables
      .extend(environment);
    configuration.process.working_directory = working_directory;
    if let Some(user) = user {
      configuration.process.user = super::build::user(Some(&user));
    }
    configuration.interfaces = vec![nat::interface(&name)?];
    configuration.dns = Some(nat::dns());
    configuration.sysctl.extend(sysctl());
    configuration.mounts.extend(mounts);
    Ok(())
  }
}

/// Random so concurrent builds never share a rootfs; Containerization caps ids at 64 characters.
pub fn builder_name() -> Result<String, getrandom::Error> {
  let mut bytes = [0u8; 4];
  getrandom::fill(&mut bytes)?;

  Ok(format!("cb-builder-{:08x}", u32::from_be_bytes(bytes)))
}

#[cfg(test)]
mod tests {
  use super::*;
  use compostbin_engine::model::Mount as SessionMount;
  use containerization_framework::containerization::container::LinuxContainer;
  use std::path::PathBuf;

  #[test]
  fn sets_a_variable_and_drops_an_unset_inherited_one() {
    // SAFETY: single-threaded test, and the name is this test's own.
    unsafe { std::env::set_var("BRIDGE_SPEC_TEST", "present") };

    let declared = [
      EnvVar::Inherit("BRIDGE_SPEC_TEST".to_string()),
      EnvVar::Inherit("BRIDGE_SPEC_TEST_UNSET".to_string()),
      EnvVar::Set {
        name: "IS_SANDBOX".to_string(),
        value: "1".to_string(),
      },
    ];

    assert_eq!(environment(&declared), ["BRIDGE_SPEC_TEST=present", "IS_SANDBOX=1"]);
  }

  #[test]
  fn names_a_builder() {
    let name = builder_name().expect("the OS should supply randomness");
    let digits = name
      .strip_prefix("cb-builder-")
      .expect("a cb-builder prefix");

    assert_eq!(digits.len(), 8);
    assert!(digits.chars().all(|digit| digit.is_ascii_hexdigit()));
  }

  fn run_spec() -> RunSpec {
    RunSpec {
      arguments: vec!["/bin/sleep".to_string(), "infinity".to_string()],
      env: vec![EnvVar::Set {
        name: "IS_SANDBOX".to_string(),
        value: "1".to_string(),
      }],
      exclusions: vec![],
      image: "compostbin/base:latest".to_string(),
      mounts: vec![SessionMount {
        readonly: true,
        source: PathBuf::from("/Users/user/workspace"),
        target: PathBuf::from("/workspace"),
      }],
      name: "session-one".to_string(),
      resources: Resources {
        cpus: 4,
        disk_in_bytes: 8 << 30,
        memory_in_bytes: 8 << 30,
      },
      user: None,
      workdir: Some(PathBuf::from("/workspace")),
    }
  }

  fn configured(spec: &RunSpec) -> linux_container::Configuration {
    let mut configuration = linux_container::Configuration::default();
    configuration.process.environment_variables = vec!["PATH=/usr/bin".to_string()];
    configuration.process.user = super::super::build::user(Some("claude"));

    configure(spec, Vec::new())(&mut configuration).unwrap();

    configuration
  }

  #[test]
  fn runs_the_main_process_as_the_images_user_unless_the_spec_names_one() {
    assert_eq!(configured(&run_spec()).process.user.username, "claude");

    let as_root = RunSpec {
      user: Some("root".to_string()),
      ..run_spec()
    };
    assert_eq!(configured(&as_root).process.user.username, "root");
  }

  #[test]
  fn boots_a_session_onto_its_own_nat_address() {
    let configuration = configured(&run_spec());

    assert_eq!(configuration.interfaces, [nat::interface("session-one").unwrap()]);
    assert_eq!(configuration.dns, Some(nat::dns()));
    assert_eq!(configuration.process.working_directory, "/workspace");
  }

  #[test]
  fn raises_the_inotify_and_map_limits() {
    let sysctl = configured(&run_spec()).sysctl;

    assert_eq!(sysctl["fs.inotify.max_user_instances"], "8192");
    assert_eq!(sysctl["fs.inotify.max_user_watches"], "1048576");
    assert_eq!(sysctl["fs.inotify.max_queued_events"], "65536");
    assert_eq!(sysctl["vm.max_map_count"], "1048576");
  }

  #[test]
  fn adds_the_sessions_variables_after_the_images() {
    assert_eq!(
      configured(&run_spec()).process.environment_variables,
      ["PATH=/usr/bin", "IS_SANDBOX=1"]
    );
  }

  #[test]
  fn adds_declared_mounts_after_the_standard_ones() {
    let configuration = configured(&run_spec());
    let standard = LinuxContainer::default_mounts().unwrap();
    let (defaults, declared) = configuration.mounts.split_at(standard.len());

    assert_eq!(defaults, standard);
    assert_eq!(
      declared,
      [Mount::share(
        "/Users/user/workspace",
        "/workspace",
        MountOptions {
          options: &["ro"],
          ..Default::default()
        }
      )]
    );
  }

  #[test]
  fn sizes_the_vm_to_hold_the_whole_container() {
    let resources = run_spec().resources;

    assert_eq!(configured(&run_spec()).cpus, 4);
    assert_eq!(vm(resources).cpus, 5);
    assert_eq!(
      vm(resources).memory_in_bytes,
      (8 << 30) + VMResources::GUEST_MEMORY_OVERHEAD
    );
  }
}
