// SPDX-License-Identifier: Apache-2.0

//! The file-system part of the sandbox adapter (SMA-925).
//!
//! A sandboxed command controls the content of `work/`. It can make symlinks, directories
//! with mode 000 and directories with mode 0500. The removal walk in this file never follows
//! a symlink. It never touches anything outside the target.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use nix::dir::Dir;
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg, OFlag, openat};
use nix::sys::stat::{FchmodatFlags, FileStat, Mode, SFlag, fchmod, fchmodat, fstat, fstatat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use uuid::Uuid;

/// The name of the lock file in the workspace root.
const LOCK_NAME: &str = ".lock";
/// The name of the CA bundle in a run directory.
const BUNDLE_NAME: &str = "ca-bundle.pem";

fn io_err(errno: Errno) -> io::Error {
    io::Error::from_raw_os_error(errno as i32)
}

fn dir_flags() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}

fn is_dir(st: &FileStat) -> bool {
    SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT == SFlag::S_IFDIR
}

/// The identity of a directory. The walk checks it each time it goes up.
type DirId = (u64, u64);

// The field types differ between macOS and Linux, so the casts are needed on one of them.
#[allow(clippy::unnecessary_cast)]
fn dir_id(st: &FileStat) -> DirId {
    (st.st_dev as u64, st.st_ino as u64)
}

/// The error of a failed identity check.
fn changed() -> io::Error {
    io::Error::other("a directory changed during the removal walk")
}

/// Open the directory `name` in `parent`, check that it is `expected`, set its mode to 0700 and
/// return the fd. `None` means that `name` is gone.
///
/// A directory with mode 000 cannot be opened. Then the function checks the identity by name, sets
/// the mode by name with `fchmodat` and `AT_SYMLINK_NOFOLLOW`, and opens the directory again. A
/// small window stays between that check and the `fchmodat`: a process of the run that did not end
/// yet could put another entry of the same tree at `name`, and only the mode of that entry changes.
fn open_dir_at(parent: &impl AsFd, name: &OsStr, expected: DirId) -> io::Result<Option<OwnedFd>> {
    let mode = Mode::from_bits_truncate(0o700);
    let opened = match openat(parent, name, dir_flags(), Mode::empty()) {
        Err(Errno::EACCES) => match fstatat(parent, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) if dir_id(&st) != expected => return Err(changed()),
            Ok(_) => fchmodat(parent, name, mode, FchmodatFlags::NoFollowSymlink).and_then(|()| openat(parent, name, dir_flags(), Mode::empty())),
            Err(e) => Err(e),
        },
        other => other,
    };
    let fd = match opened {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(None),
        Err(e) => return Err(io_err(e)),
    };
    if dir_id(&fstat(&fd).map_err(io_err)?) != expected {
        return Err(changed());
    }
    fchmod(&fd, mode).map_err(io_err)?;
    Ok(Some(fd))
}

/// Remove `name` in `parent`. A name that is already gone is `Ok`.
fn unlink_at(parent: &OwnedFd, name: &OsStr, flag: UnlinkatFlags) -> io::Result<()> {
    match unlinkat(parent, name, flag) {
        Ok(()) | Err(Errno::ENOENT) => Ok(()),
        Err(e) => Err(io_err(e)),
    }
}

/// The names in the directory `fd`, without `.` and `..`. The function reads all names
/// before the walk removes any of them.
fn list_dir(fd: &OwnedFd) -> io::Result<Vec<OsString>> {
    let mut dir = Dir::from_fd(fd.try_clone()?).map_err(io_err)?;
    let mut names = Vec::new();
    for entry in dir.iter() {
        let entry = entry.map_err(io_err)?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsStr::from_bytes(name).to_os_string());
        }
    }
    Ok(names)
}

struct Level {
    id: DirId,
    name: OsString,
    pending: Vec<OsString>,
}

/// Remove the directory `name` in `parent_fd` and everything under it.
///
/// The walk uses a stack and holds one open directory fd. To go up it opens `..` and checks
/// the device and inode number. A tree that is deep does not use up the fd limit.
///
/// An entry that another process removed after the walk listed it is already gone, so the walk
/// continues. A missing `..` is an error: the walk lost its place in the tree.
fn remove_dir_at(parent_fd: &OwnedFd, name: &OsStr, expected: DirId) -> io::Result<()> {
    let Some(mut cur) = open_dir_at(parent_fd, name, expected)? else {
        return Ok(());
    };
    let mut stack = vec![Level {
        id: expected,
        name: name.to_os_string(),
        pending: list_dir(&cur)?,
    }];
    loop {
        let top = stack.last_mut().expect("the stack holds the root level");
        if let Some(entry) = top.pending.pop() {
            let st = match fstatat(&cur, entry.as_os_str(), nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW) {
                Ok(st) => st,
                Err(Errno::ENOENT) => continue,
                Err(e) => return Err(io_err(e)),
            };
            if is_dir(&st) {
                let Some(child) = open_dir_at(&cur, entry.as_os_str(), dir_id(&st))? else {
                    continue;
                };
                let pending = list_dir(&child)?;
                stack.push(Level {
                    id: dir_id(&st),
                    name: entry,
                    pending,
                });
                cur = child;
            } else {
                // A symlink is a non-directory here: the call removes the link, never its target.
                unlink_at(&cur, entry.as_os_str(), UnlinkatFlags::NoRemoveDir)?;
            }
        } else {
            let done = stack.pop().expect("the stack is not empty");
            match stack.last() {
                None => return unlink_at(parent_fd, done.name.as_os_str(), UnlinkatFlags::RemoveDir),
                Some(above) => {
                    let up = openat(&cur, "..", dir_flags(), Mode::empty()).map_err(io_err)?;
                    let ust = fstat(&up).map_err(io_err)?;
                    if dir_id(&ust) != above.id {
                        return Err(changed());
                    }
                    cur = up;
                    unlink_at(&cur, done.name.as_os_str(), UnlinkatFlags::RemoveDir)?;
                }
            }
        }
    }
}

/// Delete `path` and everything under it. Never follows a symlink. `fchmod`s each directory to
/// 0700 before it reads or unlinks its entries. `NotFound` for `path` itself is `Ok(())`.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no final name"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent_fd = openat(nix::fcntl::AT_FDCWD, parent, dir_flags(), Mode::empty()).map_err(io_err)?;
    remove_dir_at(&parent_fd, name, (meta.dev(), meta.ino()))
}

/// The held lock of the workspace root. Dropping it releases the `flock`.
#[derive(Debug)]
pub struct WorkspaceRootLock {
    _lock: Flock<File>,
}

/// What the startup wipe did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WipeReport {
    /// The names of the run directories that the wipe removed.
    pub removed: Vec<String>,
    /// The names of every other entry. The wipe did not touch them.
    pub kept: Vec<String>,
    /// The names of the run directories that the wipe could not remove. Each one has a
    /// `warn` log line. A stale directory does not stop the boot.
    pub failed: Vec<String>,
}

/// The reasons why `prepare_workspace_root` fails.
#[derive(Debug, thiserror::Error)]
pub enum RootError {
    /// Another process holds the lock of the workspace root.
    #[error("another process holds {0}")]
    Locked(PathBuf),
    /// A file-system call failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// True for the name that `make_run_dir` gives a run directory. `Uuid::parse_str` also accepts
/// other forms (upper case, no hyphens, braces, `urn:uuid:`), and the host never writes them.
fn is_run_dir_name(name: &str) -> bool {
    Uuid::parse_str(name).is_ok_and(|id| id.to_string() == name)
}

/// Make `workspace_dir` (mode 0700) if it is missing, take an exclusive non-blocking `flock` on
/// `<workspace_dir>/.lock`, then delete with `remove_tree` every direct child directory whose name
/// is a UUID in the form that `make_run_dir` writes (lower case, with hyphens). Every other entry
/// stays and is listed in `kept`.
pub fn prepare_workspace_root(workspace_dir: &Path) -> Result<(WorkspaceRootLock, WipeReport), RootError> {
    DirBuilder::new().recursive(true).mode(0o700).create(workspace_dir)?;
    let lock_path = workspace_dir.join(LOCK_NAME);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(&lock_path)?;
    let lock = match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => lock,
        Err((_, Errno::EWOULDBLOCK)) => return Err(RootError::Locked(lock_path)),
        Err((_, e)) => return Err(RootError::Io(io_err(e))),
    };
    let mut report = WipeReport::default();
    for entry in std::fs::read_dir(workspace_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == LOCK_NAME {
            continue;
        }
        let name_text = name.to_string_lossy().into_owned();
        // `DirEntry::file_type` does not follow a symlink.
        let is_run_dir = entry.file_type()?.is_dir() && name.to_str().is_some_and(is_run_dir_name);
        if is_run_dir {
            match remove_tree(&entry.path()) {
                Ok(()) => report.removed.push(name_text),
                Err(error) => {
                    tracing::warn!(
                        run_dir = %name_text,
                        %error,
                        "the startup wipe could not remove a stale run directory"
                    );
                    report.failed.push(name_text);
                }
            }
        } else {
            report.kept.push(name_text);
        }
    }
    report.removed.sort();
    report.kept.sort();
    report.failed.sort();
    Ok((WorkspaceRootLock { _lock: lock }, report))
}

/// The directories of one run.
#[derive(Debug)]
pub struct RunDir {
    /// `<workspace_dir>/<run_id>`.
    pub root: PathBuf,
    /// `<root>/work`. The command sees it as its work directory.
    pub work: PathBuf,
    /// `<root>/ca-bundle.pem`.
    pub bundle: PathBuf,
}

/// `<workspace_dir>/<run_id>/` (0700) and its `work/` (0700). Fails when the run directory exists.
pub fn make_run_dir(workspace_dir: &Path, run_id: Uuid) -> io::Result<RunDir> {
    let root = workspace_dir.join(run_id.to_string());
    DirBuilder::new().mode(0o700).create(&root)?;
    let work = root.join("work");
    DirBuilder::new().mode(0o700).create(&work)?;
    let bundle = root.join(BUNDLE_NAME);
    Ok(RunDir { root, work, bundle })
}

/// Write `ca_pem` then `roots` to `dir/ca-bundle.pem`: a temporary file
/// `ca-bundle.pem.<16 hex random>.tmp` opened with O_CREAT|O_EXCL|O_NOFOLLOW|O_WRONLY (mode 0644
/// before the umask), `fsync`, `rename`. It never creates `dir`.
pub fn write_bundle(dir: &Path, ca_pem: &str, roots: &[u8]) -> io::Result<()> {
    let tmp = dir.join(format!("{BUNDLE_NAME}.{:016x}.tmp", rand::random::<u64>()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o644).custom_flags(OFlag::O_NOFOLLOW.bits()).open(&tmp)?;
        file.write_all(ca_pem.as_bytes())?;
        file.write_all(roots)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, dir.join(BUNDLE_NAME))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Linux only: read `<rootfs_dir>/etc/ssl/certs/ca-certificates.crt` with
/// `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` from a directory fd of `rootfs_dir`.
#[cfg(target_os = "linux")]
pub fn read_rootfs_roots(rootfs_dir: &Path) -> io::Result<Vec<u8>> {
    use nix::fcntl::{OpenHow, ResolveFlag, openat2};
    use std::io::Read;

    let root = File::open(rootfs_dir)?;
    let how = OpenHow::new()
        .flags(OFlag::O_RDONLY | OFlag::O_CLOEXEC)
        .resolve(ResolveFlag::RESOLVE_BENEATH | ResolveFlag::RESOLVE_NO_SYMLINKS);
    let fd = openat2(&root, "etc/ssl/certs/ca-certificates.crt", how).map_err(io_err)?;
    let mut bytes = Vec::new();
    File::from(fd).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_walk_deletes_a_locked_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let c = root.join("a/b/c");
        std::fs::create_dir_all(&c).unwrap();
        for d in [&root, &root.join("a"), &root.join("a/b"), &c] {
            std::fs::write(d.join("f"), b"x").unwrap();
        }
        chmod(&root.join("a/b"), 0o000);
        chmod(&root.join("a"), 0o500);
        remove_tree(&root).unwrap();
        assert!(!root.exists());
        assert!(tmp.path().exists());
    }

    #[test]
    fn the_walk_does_not_follow_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("f"), b"data").unwrap();
        chmod(&keep, 0o755);
        let root = tmp.path().join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        symlink(&keep, root.join("link")).unwrap();
        symlink(keep.join("f"), root.join("sub/filelink")).unwrap();
        remove_tree(&root).unwrap();
        assert!(!root.exists());
        assert_eq!(std::fs::read(keep.join("f")).unwrap(), b"data");
        assert_eq!(std::fs::metadata(&keep).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn the_walk_of_a_symlink_root_removes_only_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("f"), b"data").unwrap();
        let link = tmp.path().join("link");
        symlink(&keep, &link).unwrap();
        remove_tree(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(keep.join("f").exists());
    }

    #[test]
    fn the_walk_of_a_missing_path_is_ok() {
        let tmp = tempfile::tempdir().unwrap();
        remove_tree(&tmp.path().join("nothing")).unwrap();
    }

    #[test]
    fn a_vanished_entry_is_gone_and_a_changed_one_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = openat(nix::fcntl::AT_FDCWD, tmp.path(), dir_flags(), Mode::empty()).unwrap();
        let id = |name: &str| {
            let meta = std::fs::symlink_metadata(tmp.path().join(name)).unwrap();
            (meta.dev(), meta.ino())
        };
        std::fs::create_dir(tmp.path().join("a")).unwrap();
        std::fs::create_dir(tmp.path().join("b")).unwrap();
        // Gone between the list and the open or the unlink.
        assert!(open_dir_at(&parent, OsStr::new("none"), id("a")).unwrap().is_none());
        unlink_at(&parent, OsStr::new("none"), UnlinkatFlags::NoRemoveDir).unwrap();
        unlink_at(&parent, OsStr::new("none"), UnlinkatFlags::RemoveDir).unwrap();
        // Another directory at the name: an error, and its mode does not change. Mode 000 takes the
        // path by name; as uid 0 the open succeeds and the check on the fd refuses.
        for mode in [0o000, 0o500] {
            chmod(&tmp.path().join("b"), mode);
            assert!(open_dir_at(&parent, OsStr::new("b"), id("a")).is_err());
            assert_eq!(std::fs::symlink_metadata(tmp.path().join("b")).unwrap().permissions().mode() & 0o777, mode);
        }
        assert!(open_dir_at(&parent, OsStr::new("b"), id("b")).unwrap().is_some());
    }

    #[test]
    fn the_walk_handles_a_deep_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        // Build the tree with fd-relative calls, so the path never grows past PATH_MAX.
        std::fs::create_dir(&root).unwrap();
        let depth = 600;
        let build = || -> io::Result<()> {
            let fd = openat(nix::fcntl::AT_FDCWD, &root, dir_flags(), Mode::empty()).map_err(io_err)?;
            let mut cur = fd;
            for _ in 0..depth {
                nix::sys::stat::mkdirat(&cur, "d", Mode::from_bits_truncate(0o700)).map_err(io_err)?;
                cur = openat(&cur, "d", dir_flags(), Mode::empty()).map_err(io_err)?;
            }
            Ok(())
        };
        build().unwrap();
        remove_tree(&root).unwrap();
        assert!(!root.exists());
    }

    #[test]
    fn prepare_wipes_only_uuid_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let id = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        std::fs::create_dir_all(ws.join(id.to_string()).join("sub")).unwrap();
        chmod(&ws.join(id.to_string()).join("sub"), 0o000);
        std::fs::create_dir(ws.join("not-a-uuid")).unwrap();
        std::fs::write(ws.join(id2.to_string()), b"file").unwrap();
        let (_lock, report) = prepare_workspace_root(&ws).unwrap();
        assert!(!ws.join(id.to_string()).exists());
        assert!(ws.join("not-a-uuid").is_dir());
        assert!(ws.join(id2.to_string()).is_file());
        assert_eq!(report.removed, vec![id.to_string()]);
        let mut kept = vec!["not-a-uuid".to_string(), id2.to_string()];
        kept.sort();
        assert_eq!(report.kept, kept);
    }

    #[test]
    fn prepare_keeps_the_other_uuid_forms() {
        let tmp = tempfile::tempdir().unwrap();
        let id = Uuid::from_u128(0xabcd_ef00_1234_4abc_8def_0123_4567_89ab);
        let mut kept = vec![id.to_string().to_uppercase(), id.simple().to_string(), id.braced().to_string(), id.urn().to_string()];
        for name in &kept {
            assert!(Uuid::parse_str(name).is_ok(), "{name}");
            std::fs::create_dir(tmp.path().join(name)).unwrap();
        }
        let (_lock, report) = prepare_workspace_root(tmp.path()).unwrap();
        kept.sort();
        assert_eq!(report.kept, kept);
        assert!(report.removed.is_empty(), "{report:?}");
        assert!(is_run_dir_name(&id.to_string()));
    }

    /// A subtree with the user-immutable flag cannot be unlinked, even by its owner.
    /// `chflags` needs no privilege on macOS. Linux has no such flag without root.
    #[cfg(target_os = "macos")]
    #[test]
    fn prepare_goes_on_when_one_stale_directory_cannot_be_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let bad = Uuid::new_v4().to_string();
        let good = Uuid::new_v4().to_string();
        std::fs::create_dir_all(ws.join(&bad).join("sub")).unwrap();
        std::fs::write(ws.join(&bad).join("sub/f"), b"x").unwrap();
        std::fs::create_dir(ws.join(&good)).unwrap();
        let flag = |arg: &str| {
            let status = std::process::Command::new("chflags").arg(arg).arg(ws.join(&bad).join("sub/f")).status().unwrap();
            assert!(status.success());
        };
        flag("uchg");
        let result = prepare_workspace_root(&ws);
        flag("nouchg");
        let (_lock, report) = result.unwrap();
        assert_eq!(report.failed, vec![bad.clone()]);
        assert_eq!(report.removed, vec![good.clone()]);
        assert!(ws.join(&bad).exists());
        assert!(!ws.join(&good).exists());
    }

    #[test]
    fn prepare_does_not_follow_a_uuid_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let keep = tmp.path().join("keep");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("f"), b"x").unwrap();
        let id = Uuid::new_v4().to_string();
        symlink(&keep, ws.join(&id)).unwrap();
        let (_lock, report) = prepare_workspace_root(&ws).unwrap();
        assert_eq!(report.kept, vec![id]);
        assert!(keep.join("f").exists());
    }

    #[test]
    fn prepare_makes_a_missing_root_with_mode_0700() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("a/ws");
        let (_lock, report) = prepare_workspace_root(&ws).unwrap();
        assert_eq!(std::fs::metadata(&ws).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(report, WipeReport::default());
    }

    #[test]
    fn a_second_lock_on_the_same_root_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let (first, _) = prepare_workspace_root(&ws).unwrap();
        assert!(matches!(prepare_workspace_root(&ws), Err(RootError::Locked(_))));
        drop(first);
        prepare_workspace_root(&ws).unwrap();
    }

    #[test]
    fn make_run_dir_makes_both_directories_and_refuses_a_repeat() {
        let tmp = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let run = make_run_dir(tmp.path(), id).unwrap();
        for d in [&run.root, &run.work] {
            assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert_eq!(run.bundle, run.root.join("ca-bundle.pem"));
        let again = make_run_dir(tmp.path(), id).unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn write_bundle_puts_the_ca_first_and_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        write_bundle(tmp.path(), "CA\n", b"ROOTS\n").unwrap();
        let path = tmp.path().join("ca-bundle.pem");
        assert_eq!(std::fs::read(&path).unwrap(), b"CA\nROOTS\n");
        // 0644 without the bits of the umask: the owner can read it, and only the owner can write it.
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & !0o644, 0, "{mode:o}");
        assert_eq!(mode & 0o600, 0o600, "{mode:o}");
        write_bundle(tmp.path(), "CA2\n", b"R2\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"CA2\nR2\n");
        let names: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![OsString::from("ca-bundle.pem")]);
    }

    #[test]
    fn write_bundle_into_a_missing_dir_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("missing");
        let err = write_bundle(&dir, "CA", b"R").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!dir.exists());
    }

    #[test]
    fn write_bundle_does_not_follow_a_symlink_at_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::write(&outside, b"original").unwrap();
        let dir = tmp.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        symlink(&outside, dir.join("ca-bundle.pem")).unwrap();
        write_bundle(&dir, "CA", b"R").unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), b"original");
        let meta = std::fs::symlink_metadata(dir.join("ca-bundle.pem")).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(std::fs::read(dir.join("ca-bundle.pem")).unwrap(), b"CAR");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_rootfs_roots_reads_a_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let certs = tmp.path().join("etc/ssl/certs");
        std::fs::create_dir_all(&certs).unwrap();
        std::fs::write(certs.join("ca-certificates.crt"), b"PEM").unwrap();
        assert_eq!(read_rootfs_roots(tmp.path()).unwrap(), b"PEM");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_rootfs_roots_refuses_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let certs = tmp.path().join("etc/ssl/certs");
        std::fs::create_dir_all(&certs).unwrap();
        let outside = tmp.path().join("outside.pem");
        std::fs::write(&outside, b"SECRET").unwrap();
        symlink(&outside, certs.join("ca-certificates.crt")).unwrap();
        assert!(read_rootfs_roots(tmp.path()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_rootfs_roots_refuses_a_symlinked_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("certs")).unwrap();
        std::fs::write(real.join("certs/ca-certificates.crt"), b"PEM").unwrap();
        let rootfs = tmp.path().join("rootfs");
        std::fs::create_dir_all(rootfs.join("etc")).unwrap();
        symlink(&real, rootfs.join("etc/ssl")).unwrap();
        assert!(read_rootfs_roots(&rootfs).is_err());
    }
}
