//! An ext4 disk holding an empty file or directory to bind-mount over each of `RunSpec::exclusions`.
//! Not a tmpfs, which would consume guest memory.

use compostbin_engine::error::EngineError;
use compostbin_engine::model::Exclusion;
use containerization_framework::containerization::container::Mount;
use containerization_framework::containerization::container::mount::MountOptions;
use containerization_framework::containerization_ext4::ext4::formatter::{CreateOptions, FormatterOptions};
use containerization_framework::containerization_ext4::ext4::{EXT4Reader, FileModeFlag, Formatter, Inode};
use std::path::Path;

/// Containerization mounts in order of path depth, so a top-level path is mounted before the binds that use it.
const TARGET: &str = "/.compostbin-excluded";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Owner {
  uid: u32,
  gid: u32,
}

impl Owner {
  /// Looks up `user` in the image's `/etc/passwd`. An empty name means root.
  pub fn find(rootfs: &Path, user: &str) -> Result<Self, EngineError> {
    let passwd = EXT4Reader::new(rootfs)?.read_file(Path::new("/etc/passwd"), Default::default())?;

    Self::parse(&String::from_utf8_lossy(&passwd), user)
      .ok_or_else(|| EngineError::unavailable(format!("find the user {user}"), "the image's /etc/passwd has none"))
  }

  fn parse(passwd: &str, user: &str) -> Option<Self> {
    let user = if user.is_empty() { "root" } else { user };

    passwd.lines().find_map(|line| {
      let mut fields = line.split(':');
      if fields.next() != Some(user) {
        return None;
      }

      Some(Self {
        uid: fields.nth(1)?.parse().ok()?,
        gid: fields.next()?.parse().ok()?,
      })
    })
  }
}

/// The image is sparse; `size_in_bytes` is its capacity.
pub fn format(disk: &Path, exclusions: &[Exclusion], owner: Owner, size_in_bytes: u64) -> Result<(), EngineError> {
  let formatter = Formatter::new(
    disk,
    FormatterOptions {
      min_disk_size: size_in_bytes,
      ..Default::default()
    },
  )?;

  for (index, exclusion) in exclusions.iter().enumerate() {
    let mode = if exclusion.directory {
      Inode::mode(FileModeFlag::S_IFDIR, 0o755)
    } else {
      Inode::mode(FileModeFlag::S_IFREG, 0o644)
    };

    formatter.create(
      &Path::new("/").join(index.to_string()),
      mode,
      CreateOptions {
        uid: Some(owner.uid),
        gid: Some(owner.gid),
        ..Default::default()
      },
    )?;
  }

  Ok(formatter.close()?)
}

pub fn mounts(container: &str, disk: &Path, exclusions: &[Exclusion]) -> Vec<Mount> {
  let block = Mount::block("ext4", disk.display().to_string(), TARGET, MountOptions::default());
  let binds = exclusions.iter().enumerate().map(|(index, exclusion)| {
    let options: &[&str] = if exclusion.readonly { &["bind", "ro"] } else { &["bind"] };

    Mount::any(
      "bind",
      // A bind source is resolved in the VM's mount namespace, not the container's.
      format!("/run/container/{container}/rootfs{TARGET}/{index}"),
      exclusion.target.display().to_string(),
      MountOptions {
        options,
        ..Default::default()
      },
    )
  });

  std::iter::once(block).chain(binds).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn exclusions() -> [Exclusion; 2] {
    [(false, "/workspace/app/.env"), (true, "/workspace/app/node_modules")].map(|(directory, target)| Exclusion {
      directory,
      readonly: !directory,
      target: target.into(),
    })
  }

  #[test]
  fn reads_the_owner_from_passwd() {
    let passwd = "root:x:0:0:root:/root:/bin/bash\nclaude:x:1000:1001::/home/claude:/bin/bash\n";

    assert_eq!(Owner::parse(passwd, "claude"), Some(Owner { uid: 1000, gid: 1001 }));
    assert_eq!(Owner::parse(passwd, ""), Some(Owner { uid: 0, gid: 0 }));
    assert_eq!(Owner::parse(passwd, "nobody"), None);
  }

  #[test]
  fn formats_an_empty_entry_for_each_exclusion() {
    let temp = tempfile::tempdir().expect("temp dir");
    let disk = temp.path().join("excluded.ext4");

    format(&disk, &exclusions(), Owner { uid: 1000, gid: 1001 }, 8 << 30).expect("format");

    let reader = EXT4Reader::new(&disk).expect("a filesystem");
    for (path, mode) in [("/0", 0o100644), ("/1", 0o040755)] {
      let (_, inode) = reader.stat(Path::new(path), false).expect(path);
      assert_eq!((inode.mode, inode.uid, inode.gid), (mode, 1000, 1001), "{path}");
    }
    assert!(
      reader.super_block().free_inodes_count > 500_000,
      "room for a large node_modules"
    );
  }

  #[test]
  fn binds_each_entry_from_the_disk() {
    let mounts = mounts("session-one", Path::new("/store/excluded.ext4"), &exclusions());

    assert!(mounts[0].is_block());
    assert_eq!(mounts[1].options, ["bind", "ro"]);
    assert_eq!(mounts[2].options, ["bind"]);
    let binds: Vec<(&str, &str)> = mounts[1..]
      .iter()
      .map(|mount| (mount.source.as_str(), mount.destination.as_str()))
      .collect();
    assert_eq!(
      binds,
      [
        (
          "/run/container/session-one/rootfs/.compostbin-excluded/0",
          "/workspace/app/.env"
        ),
        (
          "/run/container/session-one/rootfs/.compostbin-excluded/1",
          "/workspace/app/node_modules"
        ),
      ]
    );
  }
}
