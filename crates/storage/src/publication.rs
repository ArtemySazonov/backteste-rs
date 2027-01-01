//! Commit a completed output tree in one exclusive rename.
use std::fs;
use std::io;
use std::path::Path;

use tempfile::TempDir;

/// Create a destination's parent directory, including missing ancestors.
/// On Unix, sync each newly created entry in its containing directory.
pub fn prepare_parent(parent: &Path) -> io::Result<()> {
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    let path = std::path::absolute(parent)?;
    let mut created_in = Vec::new();
    for dir in path.ancestors() {
        if dir.try_exists()? {
            break;
        }
        created_in.push(dir.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing output ancestor")
        })?);
    }
    fs::create_dir_all(&path)?;
    for dir in created_in {
        sync_directory(dir)?;
    }
    Ok(())
}

/// Publish a completed temporary directory without replacing any destination.
/// The same guarantees as [`publish_staged_directory`] apply. Before promotion
/// the temporary directory owns cleanup, including on sync or rename failure.
pub fn publish_directory(stage: TempDir, destination: &Path) -> io::Result<()> {
    let path = stage.path().to_owned();
    publish(
        &path,
        destination,
        || {
            let _ = stage.keep();
        },
        &mut sync_directory,
    )
}

/// Publish a caller-managed staging directory without replacing a destination.
/// Finish all writers and keep the staging tree private until this returns.
/// Prepare both parents on one filesystem with [`prepare_parent`].
///
/// Regular files are synced before promotion. On Unix we also sync directories
/// bottom-up and both rename parents after promotion. An error reporting
/// "already published" means the complete destination is visible but durability
/// is uncertain. No rollback is attempted. Other errors leave cleanup to the
/// caller. No cross-filesystem copy or replacing rename is attempted.
pub fn publish_staged_directory(stage: &Path, destination: &Path) -> io::Result<()> {
    publish(stage, destination, || {}, &mut sync_directory)
}

fn publish(
    stage: &Path,
    destination: &Path,
    promoted: impl FnOnce(),
    sync: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let stage = std::path::absolute(stage)?;
    let destination = std::path::absolute(destination)?;
    if !stage.symlink_metadata()?.is_dir()
        || stage.file_name().is_none()
        || destination.file_name().is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a staging directory and a destination name",
        ));
    }
    sync_tree(&stage, sync)?;
    rename_new(&stage, &destination)?;
    promoted();
    sync_parents(&destination, stage.parent(), sync)
}

fn sync_tree(path: &Path, sync: &mut impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path(), sync)?;
        } else if kind.is_file() {
            fs::OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(entry.path())?
                .sync_all()?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported staged entry: {}", entry.path().display()),
            ));
        }
    }
    sync(path)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn sync_published_file(path: &Path) -> io::Result<()> {
    sync_parents(path, None, &mut sync_directory)
}

fn sync_parents(
    destination: &Path,
    source_parent: Option<&Path>,
    sync: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    // Both paths are absolute and have been validated before the rename.
    let parent = destination.parent().expect("validated destination");
    let result = sync(parent);
    let source = source_parent.filter(|p| *p != parent).map_or(Ok(()), sync);
    result.and(source).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "{} already published, directory durability uncertain: {e}",
                destination.display()
            ),
        )
    })
}

fn rename_new(stage: &Path, destination: &Path) -> io::Result<()> {
    // A check followed by fs::rename can overwrite a concurrent empty directory.
    #[cfg(any(
        target_os = "linux",
        target_vendor = "apple",
        target_os = "android",
        target_os = "redox"
    ))]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, stage, CWD, destination, RenameFlags::NOREPLACE).map_err(Into::into)
    }
    #[cfg(windows)]
    {
        // tempfile uses MoveFileExW without MOVEFILE_REPLACE_EXISTING.
        // The caller owns cleanup on failure.
        let mut path = tempfile::TempPath::try_from_path(stage)?;
        path.disable_cleanup(true);
        path.persist_noclobber(destination).map_err(|e| e.error)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_vendor = "apple",
        target_os = "android",
        target_os = "redox",
        windows
    )))]
    {
        let _ = (stage, destination);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "exclusive directory rename unavailable on this platform",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage_run(stage: &Path) {
        fs::create_dir_all(stage.join("fills/date=20240229")).unwrap();
        fs::write(stage.join("fills/date=20240229/part"), "101").unwrap();
        fs::write(stage.join("summary.json"), "{}").unwrap();
    }

    #[test]
    fn nested_output_syncs_bottom_up_then_both_rename_parents() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("work");
        let stage = source.join("run");
        let parent = root.path().join("studies/2024");
        let destination = parent.join("results");
        prepare_parent(&parent).unwrap();
        stage_run(&stage);
        let mut synced = Vec::new();
        publish(&stage, &destination, || {}, &mut |path| {
            synced.push(path.to_owned());
            if path.starts_with(&stage) {
                assert!(!destination.exists());
            } else {
                assert!(!stage.exists());
                assert!(destination.join("summary.json").is_file());
                assert_eq!(
                    fs::read(destination.join("fills/date=20240229/part")).unwrap(),
                    b"101"
                );
            }
            sync_directory(path)
        })
        .unwrap();
        assert_eq!(
            synced,
            [
                stage.join("fills/date=20240229"),
                stage.join("fills"),
                stage,
                parent,
                source
            ]
        );
    }

    #[test]
    fn directory_sync_failure_distinguishes_staging_from_published_outputs() {
        for fail in ["fills", "published", "work"] {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("work");
            let parent = root.path().join("published");
            prepare_parent(&source).unwrap();
            prepare_parent(&parent).unwrap();
            let guard = tempfile::tempdir_in(&source).unwrap();
            let stage = guard.path().to_owned();
            stage_run(&stage);
            let destination = parent.join("run");
            let mut attempted = Vec::new();
            let error = publish(
                &stage,
                &destination,
                || {
                    let _ = guard.keep();
                },
                &mut |path| {
                    attempted.push(path.to_owned());
                    if path.ends_with(fail) {
                        Err(io::Error::other("injected sync failure"))
                    } else {
                        sync_directory(path)
                    }
                },
            )
            .unwrap_err();
            assert!(!stage.exists());
            if fail == "fills" {
                assert!(!destination.exists());
                assert!(!error.to_string().contains("already published"));
            } else {
                assert!(error.to_string().contains("already published"));
                assert!(error.to_string().contains("durability uncertain"));
                assert!(attempted.ends_with(&[parent, source]));
                assert!(destination.join("summary.json").is_file());
                assert_eq!(
                    fs::read(destination.join("fills/date=20240229/part")).unwrap(),
                    b"101"
                );
            }
        }
    }

    #[test]
    fn destination_claimed_just_before_promotion_is_never_replaced() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage");
        let destination = root.path().join("result");
        stage_run(&stage);
        let err = publish(&stage, &destination, || {}, &mut |path| {
            sync_directory(path)?;
            if path == stage {
                fs::create_dir(&destination)?;
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
        assert!(stage.join("summary.json").is_file());
        let next = root.path().join("different");
        publish_staged_directory(&stage, &next).unwrap();
        assert!(next.join("summary.json").is_file());
        assert!(!stage.exists());
    }
}
