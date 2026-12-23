# Mounts

The project directory is always mounted. Everything mounts under `/workspace`
in the guest, so no host path is visible inside it. Mounts are fixed when the
container is created: exit the session, then `compostbin run -- --continue`
resumes the conversation with the new mount.

## [[paths]]

One more host path, at `/workspace/<basename>`. `compostbin add <path>` records
one.

``` toml
[[paths]]
readonly = true
source   = "~/.cargo/registry"
```

- `source` (required): the host path.
- `readonly` (`false`).
- `target` (`/workspace/<basename>`): an absolute guest path, for the rare case
  where something must appear at a fixed location.

## [workspace]

``` toml
[workspace]
roots = ["~/workspace"]
```

- `roots` (`[]`): host trees mounted whole, read-write, each at
  `/workspace/<basename>`. Empty by default, so mounting a whole workspace is
  opt-in. A path inside a root is already mounted; `add` records nothing for it.
- `exclude` (`[]`): glob patterns for files and directories to hide from the
  guest. See [Excluding paths](#excluding-paths).

## Excluding paths

``` toml
[workspace]
exclude = ["**/node_modules", ".env", "!packages/fixtures/node_modules"]
```

An empty file or directory is bind-mounted over each match. It is writable unless
the mount that contains it is `readonly`, and is stored on a separate ext4 disk
that is discarded when the container exits.

`[container] disk` sets the capacity of that disk, which has 65,536 inodes per
GiB: 524,288 at the default `8G`. Running out of inodes fails with
`No space left on device`, even if blocks are free; `df -i` shows inode usage.

Virtiofs keeps a host file open for each inode the guest has cached. Excluding
large directories prevents recursive scans in the guest from exhausting the
host's open-file limit.

- Patterns are relative to the project directory, each `[[paths]]` source and
  each root. A pattern starting with `~/` or `/` is an absolute host path.
- `*`, `?` and `[...]` match within a path component; `**` matches zero or more
  directories. `node_modules` matches only at the top level; `**/node_modules`
  matches at any depth.
- `!` re-includes a path that an earlier pattern excluded. The last matching
  pattern takes precedence. A path inside an excluded directory cannot be
  re-included.
- Patterns from the [global config](claude.md#global-configuration), the manifest
  and `compostbin.local.toml` are concatenated in that order.

Patterns are evaluated only when the container is created. A path that does not
exist on the host at that point is not excluded: a `node_modules` created later
by the guest is written to the host. To avoid this, create an empty directory on
the host first. Symlinks are never excluded.

Each match adds a mount, so exclude a directory rather than its contents.
Deleting or renaming the mount point itself fails with
`Device or resource busy`.
