pub mod danger;
pub mod exclude;
pub mod paths;

use crate::workspace::exclude::{Base, ExcludePattern};
use std::borrow::Cow;
use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};

pub const WORKSPACE_TARGET: &str = "/workspace";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Origin {
  Explicit,
  Local,
  Project,
  Root,
}

impl fmt::Display for Origin {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str(match self {
      Self::Explicit => "explicit",
      Self::Local => "local",
      Self::Project => "project",
      Self::Root => "in-root",
    })
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
  pub guest: PathBuf,
  pub host: PathBuf,
  pub origin: Origin,
  pub readonly: bool,
}

/// A symlink in a mounted tree whose target is outside every mounted tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Escape {
  pub link: PathBuf,
  pub target: PathBuf,
}

impl fmt::Display for Escape {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(formatter, "{} -> {}", self.link.display(), self.target.display())
  }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Escapes {
  pub escapes: Vec<Escape>,
  /// The walk hit its limit before finishing.
  pub exhausted: bool,
}

/// A path inside a mounted tree that is hidden from the guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Excluded {
  pub directory: bool,
  pub guest: PathBuf,
  pub host: PathBuf,
  /// Inherited from the entry that contains it.
  pub readonly: bool,
}

/// The `[workspace] exclude` patterns and the directories they are relative to, besides the entries.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Exclude {
  home: PathBuf,
  patterns: Vec<ExcludePattern>,
  /// Not an entry when a root contains it.
  project_dir: PathBuf,
}

/// Each entry is a separate bind mount, because a symlink out of a mounted tree dangles in the container.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Workspace {
  entries: Vec<Entry>,
  exclude: Exclude,
}

impl Workspace {
  pub fn exclude(&mut self, patterns: &[ExcludePattern], project_dir: &Path, home: &Path) {
    self.exclude = Exclude {
      home: home.to_path_buf(),
      patterns: patterns.to_vec(),
      project_dir: project_dir.to_path_buf(),
    };
  }

  /// Sorted by guest path. Does not descend into excluded directories, and skips symlinks.
  pub fn excluded(&self) -> Vec<Excluded> {
    let mut found = Vec::new();

    for entry in &self.entries {
      let mut pending = vec![entry.host.clone()];

      while let Some(directory) = pending.pop() {
        if !self.may_exclude_under(&directory) {
          continue;
        }
        let Ok(children) = std::fs::read_dir(&directory) else {
          continue;
        };

        for child in children.flatten() {
          let host = child.path();
          let Ok(kind) = child.file_type() else { continue };

          if kind.is_symlink() {
            continue;
          }

          if self.excludes(&host) {
            let relative = host
              .strip_prefix(&entry.host)
              .expect("the walk stays under the entry");
            found.push(Excluded {
              directory: kind.is_dir(),
              guest: entry.guest.join(relative),
              host,
              readonly: entry.readonly,
            });
          } else if kind.is_dir() {
            pending.push(host);
          }
        }
      }
    }

    found.sort_by(|left, right| left.guest.cmp(&right.guest));
    found.dedup_by(|left, right| left.guest == right.guest);
    found
  }

  fn excludes(&self, host: &Path) -> bool {
    self
      .exclude
      .patterns
      .iter()
      .rev()
      .find(|pattern| {
        self
          .names_from(pattern.base, host)
          .iter()
          .any(|names| exclude::matches(&pattern.segments, names))
      })
      .is_some_and(|pattern| !pattern.negated)
  }

  fn may_exclude_under(&self, directory: &Path) -> bool {
    self
      .exclude
      .patterns
      .iter()
      .filter(|pattern| !pattern.negated)
      .any(|pattern| {
        self
          .names_from(pattern.base, directory)
          .iter()
          .any(|names| exclude::may_match_under(&pattern.segments, names))
      })
  }

  /// The components of `host` relative to each `base` directory that contains it.
  fn names_from<'a>(&self, base: Base, host: &'a Path) -> Vec<Vec<Cow<'a, str>>> {
    let bases: Vec<&Path> = match base {
      Base::Home => vec![&self.exclude.home],
      Base::Root => vec![Path::new("/")],
      Base::Tree => self
        .entries
        .iter()
        .map(|entry| entry.host.as_path())
        .chain([self.exclude.project_dir.as_path()])
        .collect(),
    };

    bases
      .into_iter()
      .filter_map(|base| host.strip_prefix(base).ok())
      .map(|relative| relative.iter().map(|name| name.to_string_lossy()).collect())
      .collect()
  }

  pub fn push(&mut self, host: impl Into<PathBuf>, target: Option<PathBuf>, origin: Origin, readonly: bool) {
    let host = host.into();
    let guest = match target {
      Some(target) => target,
      None => Path::new(WORKSPACE_TARGET).join(self.unique_name(&host)),
    };

    self.entries.push(Entry {
      guest,
      host,
      origin,
      readonly,
    });
  }

  pub fn entries(&self) -> &[Entry] {
    &self.entries
  }

  pub fn guest_path(&self, host: &Path) -> Option<PathBuf> {
    self.entries.iter().find_map(|entry| {
      host
        .strip_prefix(&entry.host)
        .ok()
        .map(|relative| entry.guest.join(relative))
    })
  }

  pub fn escaping_symlinks(&self, limit: usize) -> Escapes {
    let mut found = Escapes::default();
    let mut budget = limit;
    let mut pending: VecDeque<PathBuf> = self.outermost().into_iter().collect();

    while let Some(directory) = pending.pop_front() {
      let Ok(children) = std::fs::read_dir(&directory) else {
        continue;
      };

      for child in children.flatten() {
        if budget == 0 {
          found.exhausted = true;
          return found;
        }
        budget -= 1;

        let path = child.path();
        let Ok(kind) = child.file_type() else { continue };

        if kind.is_symlink() {
          if let Ok(target) = path.canonicalize()
            && self.guest_path(&target).is_none()
          {
            found.escapes.push(Escape { link: path, target });
          }
          continue;
        }

        if kind.is_dir() && !self.excludes(&path) {
          pending.push_back(path);
        }
      }
    }

    found
  }

  fn outermost(&self) -> BTreeSet<PathBuf> {
    self
      .entries
      .iter()
      .map(|entry| &entry.host)
      .filter(|host| {
        !self
          .entries
          .iter()
          .any(|other| other.host != **host && host.starts_with(&other.host))
      })
      .cloned()
      .collect()
  }

  fn unique_name(&self, host: &Path) -> String {
    let base = host
      .file_name()
      .map(|name| name.to_string_lossy().into_owned())
      .unwrap_or_else(|| "root".to_string());

    let taken: BTreeSet<&Path> = self
      .entries
      .iter()
      .map(|entry| entry.guest.as_path())
      .collect();
    let workspace = Path::new(WORKSPACE_TARGET);

    if !taken.contains(workspace.join(&base).as_path()) {
      return base;
    }

    (2..)
      .map(|suffix| format!("{base}-{suffix}"))
      .find(|name| !taken.contains(workspace.join(name).as_path()))
      .expect("an unbounded sequence always yields a free name")
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::TempDir;

  /// Canonical, because macOS's `/var` is a symlink to `/private/var`.
  fn temp_root() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().canonicalize().expect("canonical temp root");
    (temp, root)
  }

  #[test]
  fn finds_a_symlink_escaping_every_mounted_tree() {
    let (_temp, root) = temp_root();
    std::fs::create_dir_all(root.join("project/src")).expect("create project");
    std::fs::create_dir(root.join("elsewhere")).expect("create elsewhere");
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("project/src/vendor")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);

    assert_eq!(
      workspace.escaping_symlinks(usize::MAX),
      Escapes {
        escapes: vec![Escape {
          link: root.join("project/src/vendor"),
          target: root.join("elsewhere"),
        }],
        exhausted: false,
      }
    );
  }

  #[test]
  fn accepts_a_symlink_landing_in_another_mounted_tree() {
    let (_temp, root) = temp_root();
    std::fs::create_dir(root.join("project")).expect("create project");
    std::fs::create_dir(root.join("libfoo")).expect("create libfoo");
    std::os::unix::fs::symlink(root.join("libfoo"), root.join("project/vendor")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);
    workspace.push(root.join("libfoo"), None, Origin::Explicit, true);

    assert_eq!(
      workspace.escaping_symlinks(usize::MAX),
      Escapes::default(),
      "the target is mounted too, so the link is live in the container"
    );
  }

  #[test]
  fn ignores_a_link_that_is_broken_on_the_host_as_well() {
    let (_temp, root) = temp_root();
    std::fs::create_dir(root.join("project")).expect("create project");
    std::os::unix::fs::symlink(root.join("gone"), root.join("project/dead")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);

    assert_eq!(
      workspace.escaping_symlinks(usize::MAX),
      Escapes::default(),
      "equally broken in both places is not a divergence"
    );
  }

  #[test]
  fn never_follows_a_symlinked_directory() {
    let (_temp, root) = temp_root();
    std::fs::create_dir(root.join("project")).expect("create project");
    std::os::unix::fs::symlink(root.join("project"), root.join("project/loop")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);

    assert_eq!(
      workspace.escaping_symlinks(usize::MAX),
      Escapes::default(),
      "a link back into the tree is fine, and descending it would never terminate"
    );
  }

  #[test]
  fn walks_a_nested_entry_once() {
    let (_temp, root) = temp_root();
    std::fs::create_dir_all(root.join("workspace/project")).expect("create project");
    std::fs::create_dir(root.join("elsewhere")).expect("create elsewhere");
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("workspace/project/vendor")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(root.join("workspace/project"), None, Origin::Project, false);
    workspace.push(root.join("workspace"), None, Origin::Root, false);
    workspace.push(root.join("workspace/project"), None, Origin::Explicit, true);

    assert_eq!(
      workspace.escaping_symlinks(usize::MAX).escapes,
      [Escape {
        link: root.join("workspace/project/vendor"),
        target: root.join("elsewhere"),
      }]
    );
  }

  fn patterns(raw: &[&str]) -> Vec<ExcludePattern> {
    raw
      .iter()
      .map(|raw| ExcludePattern::try_from(raw.to_string()).expect("the pattern should parse"))
      .collect()
  }

  fn excluded_guests(workspace: &Workspace) -> Vec<String> {
    workspace
      .excluded()
      .iter()
      .map(|excluded| excluded.guest.display().to_string())
      .collect()
  }

  #[test]
  fn excludes_files_and_directories_without_descending_into_them() {
    let (_temp, root) = temp_root();
    let project = root.join("project");
    std::fs::create_dir_all(project.join("node_modules/a/node_modules")).expect("create node_modules");
    std::fs::create_dir_all(project.join("packages/b/node_modules")).expect("create a nested one");
    std::fs::write(project.join(".env"), "SECRET=1").expect("write .env");

    let mut workspace = Workspace::default();
    workspace.push(&project, None, Origin::Project, false);
    workspace.exclude(&patterns(&["**/node_modules", ".env"]), &project, &root);

    let excluded = |directory, path: &str| Excluded {
      directory,
      guest: Path::new("/workspace/project").join(path),
      host: project.join(path),
      readonly: false,
    };
    assert_eq!(
      workspace.excluded(),
      [
        excluded(false, ".env"),
        excluded(true, "node_modules"),
        excluded(true, "packages/b/node_modules"),
      ]
    );
  }

  #[test]
  fn the_last_matching_pattern_takes_precedence() {
    let (_temp, root) = temp_root();
    let project = root.join("project");
    for name in ["dist-a", "dist-b"] {
      std::fs::create_dir_all(project.join(name)).expect("create dist");
    }

    let mut workspace = Workspace::default();
    workspace.push(&project, None, Origin::Project, false);
    workspace.exclude(&patterns(&["dist-*", "!dist-b"]), &project, &root);
    assert_eq!(excluded_guests(&workspace), ["/workspace/project/dist-a"]);

    workspace.exclude(&patterns(&["!dist-b", "dist-*"]), &project, &root);
    assert_eq!(
      excluded_guests(&workspace),
      ["/workspace/project/dist-a", "/workspace/project/dist-b"]
    );
  }

  #[test]
  fn patterns_are_relative_to_each_mount_the_project_or_the_home() {
    let (_temp, root) = temp_root();
    for path in ["work/api/target", "work/web/target", "work/client", "libfoo/target"] {
      std::fs::create_dir_all(root.join(path)).expect("create directory");
    }

    let mut workspace = Workspace::default();
    workspace.push(root.join("work"), None, Origin::Root, false);
    workspace.push(root.join("libfoo"), None, Origin::Explicit, true);
    workspace.exclude(&patterns(&["target", "~/work/client"]), &root.join("work/api"), &root);

    assert_eq!(
      excluded_guests(&workspace),
      [
        "/workspace/libfoo/target",
        "/workspace/work/api/target",
        "/workspace/work/client",
      ],
      "`work/web` is neither a mount nor the project directory"
    );
  }

  #[test]
  fn an_excluded_path_inherits_readonly_from_its_mount() {
    let (_temp, root) = temp_root();
    for path in ["project/target", "libfoo/target"] {
      std::fs::create_dir_all(root.join(path)).expect("create directory");
    }

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);
    workspace.push(root.join("libfoo"), None, Origin::Explicit, true);
    workspace.exclude(&patterns(&["target"]), &root.join("project"), &root);

    let modes: Vec<(String, bool)> = workspace
      .excluded()
      .iter()
      .map(|excluded| (excluded.guest.display().to_string(), excluded.readonly))
      .collect();
    assert_eq!(
      modes,
      [
        ("/workspace/libfoo/target".to_string(), true),
        ("/workspace/project/target".to_string(), false),
      ]
    );
  }

  #[test]
  fn does_not_exclude_a_matching_symlink() {
    let (_temp, root) = temp_root();
    let project = root.join("project");
    std::fs::create_dir_all(project.join("real")).expect("create real");
    std::os::unix::fs::symlink("real", project.join("node_modules")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(&project, None, Origin::Project, false);
    workspace.exclude(&patterns(&["node_modules"]), &project, &root);

    assert_eq!(workspace.excluded(), [], "a mount over the link would hide its target");
  }

  #[test]
  fn an_excluded_directory_has_no_escaping_symlinks() {
    let (_temp, root) = temp_root();
    let project = root.join("project");
    std::fs::create_dir_all(project.join("node_modules")).expect("create node_modules");
    std::fs::create_dir(root.join("elsewhere")).expect("create elsewhere");
    std::os::unix::fs::symlink(root.join("elsewhere"), project.join("node_modules/linked")).expect("create symlink");

    let mut workspace = Workspace::default();
    workspace.push(&project, None, Origin::Project, false);
    workspace.exclude(&patterns(&["node_modules"]), &project, &root);

    assert_eq!(workspace.escaping_symlinks(usize::MAX), Escapes::default());
  }

  #[test]
  fn stops_walking_at_the_limit_and_says_so() {
    let (_temp, root) = temp_root();
    std::fs::create_dir(root.join("project")).expect("create project");
    for index in 0..8 {
      std::fs::write(root.join("project").join(format!("file-{index}")), "").expect("write file");
    }

    let mut workspace = Workspace::default();
    workspace.push(root.join("project"), None, Origin::Project, false);

    let found = workspace.escaping_symlinks(4);
    assert!(
      found.exhausted,
      "a partial answer must not be reported as a clean tree: {found:?}"
    );
  }

  #[test]
  fn mounts_by_basename_under_workspace() {
    let mut workspace = Workspace::default();

    workspace.push("/Users/user/workspace/compostbin", None, Origin::Project, false);

    assert_eq!(
      workspace.entries(),
      [Entry {
        guest: "/workspace/compostbin".into(),
        host: "/Users/user/workspace/compostbin".into(),
        origin: Origin::Project,
        readonly: false,
      }]
    );
  }

  #[test]
  fn keeps_the_host_layout_out_of_the_guest_path() {
    let mut workspace = Workspace::default();

    workspace.push("/Users/user/code/libfoo", None, Origin::Explicit, true);

    let guest = &workspace.entries()[0].guest;
    assert!(
      !guest.display().to_string().contains("/Users"),
      "the guest path must not leak the host account: {}",
      guest.display()
    );
  }

  #[test]
  fn disambiguates_a_repeated_basename() {
    let mut workspace = Workspace::default();

    workspace.push("/Users/user/work/libfoo", None, Origin::Root, false);
    workspace.push("/Users/user/vendor/libfoo", None, Origin::Explicit, true);
    workspace.push("/opt/libfoo", None, Origin::Explicit, true);

    let guests: Vec<String> = workspace
      .entries()
      .iter()
      .map(|entry| entry.guest.display().to_string())
      .collect();
    assert_eq!(
      guests,
      ["/workspace/libfoo", "/workspace/libfoo-2", "/workspace/libfoo-3"]
    );
  }

  #[test]
  fn honours_a_declared_target() {
    let mut workspace = Workspace::default();

    workspace.push(
      "/Users/user/code/libfoo",
      Some("/opt/libfoo".into()),
      Origin::Explicit,
      false,
    );

    assert_eq!(workspace.entries()[0].guest, Path::new("/opt/libfoo"));
  }

  #[test]
  fn translates_a_path_under_an_entry() {
    let mut workspace = Workspace::default();
    workspace.push("/Users/user/workspace", None, Origin::Root, false);

    assert_eq!(
      workspace.guest_path(Path::new("/Users/user/workspace/compostbin/src")),
      Some(PathBuf::from("/workspace/workspace/compostbin/src"))
    );
    assert_eq!(
      workspace.guest_path(Path::new("/Users/user/workspace")),
      Some(PathBuf::from("/workspace/workspace"))
    );
  }

  #[test]
  fn translates_nothing_outside_every_entry() {
    let mut workspace = Workspace::default();
    workspace.push("/Users/user/workspace", None, Origin::Root, false);

    assert_eq!(workspace.guest_path(Path::new("/Users/user/other")), None);
    assert_eq!(workspace.guest_path(Path::new("/Users/user/workspace-old")), None);
  }
}
