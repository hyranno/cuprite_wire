//! Pruning of the build directories under `target/`, which the devcontainer runs when it starts.
//!
//! cargo (as of 1.100) keeps each unit of compilation in `<profile>/build/<package>/<hash>/`
//! (with its `fingerprint/` and `out/`) and the incremental caches in
//! `<profile>/incremental/<crate>-<hash>/`. cargo-sweep (0.8.0) only knows the former layout
//! (`deps/`, `.fingerprint/`) and removes nothing from this one, so this task removes these
//! directories itself. A removed unit is only compiled again when it is needed.

use std::fs::{self, File, Metadata, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Units not used for this long are removed.
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Then the oldest units are removed until `target/` fits in this size.
const MAX_SIZE: u64 = 10 * 1000 * 1000 * 1000;

/// The lock cargo holds on a profile directory (such as `target/debug`) while it builds there.
const BUILD_LOCK: &str = ".cargo-build-lock";

/// A directory that cargo or rustc creates again when it is needed.
struct Unit {
    path: PathBuf,
    /// The last time cargo or rustc read or wrote it, as far as the file system tells.
    used: SystemTime,
    size: u64,
}

/// Removes the units of `target` unused for 30 days, then the oldest ones until `target` fits in
/// 10 GB. Profile directories cargo is building in are left alone (with a message), and so is the
/// former layout (`deps/`), which an older cargo makes: an error tells to clean it.
pub fn sweep(target: &Path, dry_run: bool) -> Result<(), String> {
    if !target.is_dir() {
        eprintln!("sweep: {} does not exist", target.display());
        return Ok(());
    }
    let mut profiles = Vec::new();
    let mut former_layout = Vec::new();
    find_profiles(target, &mut profiles, &mut former_layout)?;
    // Held until the units are removed, so that cargo does not build in them meanwhile.
    let mut locks = Vec::new();
    let mut units = Vec::new();
    for profile in &profiles {
        let lock = File::open(profile.join(BUILD_LOCK))
            .map_err(|error| format!("cannot open {}: {error}", profile.display()))?;
        match lock.try_lock() {
            Ok(()) => locks.push(lock),
            Err(TryLockError::WouldBlock) => {
                eprintln!(
                    "sweep: skipping {}: cargo is building there",
                    profile.display()
                );
                continue;
            }
            Err(TryLockError::Error(error)) => {
                return Err(format!("cannot lock {}: {error}", profile.display()));
            }
        }
        collect_units(profile, &mut units)?;
    }
    let mut total = size_of(target)?;
    eprintln!("sweep: {} in {}", gigabytes(total), target.display());
    // The oldest first.
    units.sort_by_key(|unit| unit.used);
    let now = SystemTime::now();
    let (mut removed, mut freed) = (0, 0);
    for unit in units {
        let stale = now.duration_since(unit.used).unwrap_or_default() > MAX_AGE;
        if !stale && total <= MAX_SIZE {
            break;
        }
        if !dry_run {
            fs::remove_dir_all(&unit.path)
                .map_err(|error| format!("cannot remove {}: {error}", unit.path.display()))?;
        }
        total = total.saturating_sub(unit.size);
        removed += 1;
        freed += unit.size;
    }
    let verb = if dry_run { "would remove" } else { "removed" };
    eprintln!(
        "sweep: {verb} {removed} directories ({}), leaving {}",
        gigabytes(freed),
        gigabytes(total)
    );
    drop(locks);
    if former_layout.is_empty() {
        Ok(())
    } else {
        let list: Vec<_> = former_layout
            .iter()
            .map(|dir| format!("  {}", dir.display()))
            .collect();
        Err(format!(
            "these directories have the layout of an older cargo, which this task does not \
             prune: remove them (or the profile directories having them) by hand\n{}",
            list.join("\n")
        ))
    }
}

/// Finds the profile directories (having [`BUILD_LOCK`]) under `dir`, and the `deps/` directories
/// of the former layout.
fn find_profiles(
    dir: &Path,
    profiles: &mut Vec<PathBuf>,
    former_layout: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let is_profile = dir.join(BUILD_LOCK).is_file();
    if is_profile {
        profiles.push(dir.to_path_buf());
        let deps = dir.join("deps");
        if deps.is_dir() {
            former_layout.push(deps);
        }
    }
    for entry in read_dir(dir)? {
        let path = entry.path();
        let name = entry.file_name();
        // The units have no profile inside; the symbolic links are not followed.
        let unit_dir = is_profile && (name == "build" || name == "incremental" || name == "deps");
        if !unit_dir && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            find_profiles(&path, profiles, former_layout)?;
        }
    }
    Ok(())
}

/// Adds the units of the profile directory `profile`: `build/<package>/<hash>/` and
/// `incremental/<crate>-<hash>/`.
fn collect_units(profile: &Path, units: &mut Vec<Unit>) -> Result<(), String> {
    let mut dirs = Vec::new();
    let build = profile.join("build");
    if build.is_dir() {
        for package in read_dir(&build)? {
            if package.file_type().is_ok_and(|kind| kind.is_dir()) {
                dirs.extend(subdirectories(&package.path())?);
            }
        }
    }
    let incremental = profile.join("incremental");
    if incremental.is_dir() {
        dirs.extend(subdirectories(&incremental)?);
    }
    for path in dirs {
        let used = last_use(&path)?;
        let size = size_of(&path)?;
        units.push(Unit { path, used, size });
    }
    Ok(())
}

/// The latest use of `dir` and the entries in it and in its subdirectories (`fingerprint/`, `out/`,
/// the sessions of an incremental cache), as [`used`] tells it. cargo reads the fingerprint of a
/// unit it uses again without compiling it, and the file systems mounted with `relatime` record
/// such a read once a day at least.
fn last_use(dir: &Path) -> Result<SystemTime, String> {
    let mut latest = used(&metadata(dir)?);
    for entry in read_dir(dir)? {
        let data = metadata(&entry.path())?;
        latest = latest.max(used(&data));
        if data.is_dir() {
            for inner in read_dir(&entry.path())? {
                latest = latest.max(used(&metadata(&inner.path())?));
            }
        }
    }
    Ok(latest)
}

/// The last modification of a directory, the last access or modification of a file.
///
/// The access of a directory is not a use: this task lists the directories itself (in
/// [`last_use`] and [`size_of`]), which moves their access time to now on a file system mounted
/// with `relatime`, so that a unit would look used at every `sweep` (or `--dry-run`) and never
/// grow older than [`MAX_AGE`].
fn used(data: &Metadata) -> SystemTime {
    let modified = data.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if data.is_dir() {
        return modified;
    }
    let accessed = data.accessed().unwrap_or(SystemTime::UNIX_EPOCH);
    accessed.max(modified)
}

/// The total length of the files under `path` (the symbolic links are not followed). What has been
/// removed meanwhile counts as 0: cargo may be building in a profile directory that is skipped.
fn size_of(path: &Path) -> Result<u64, String> {
    let data = match fs::symlink_metadata(path) {
        Ok(data) => data,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    if !data.is_dir() {
        return Ok(data.len());
    }
    let mut total = 0;
    for entry in read_dir(path)? {
        total += size_of(&entry.path())?;
    }
    Ok(total)
}

fn subdirectories(dir: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(read_dir(dir)?
        .into_iter()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect())
}

/// The entries of `dir`; none if it has been removed meanwhile.
fn read_dir(dir: &Path) -> Result<Vec<fs::DirEntry>, String> {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .collect::<Result<_, _>>()
            .map_err(|error| format!("cannot read {}: {error}", dir.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("cannot read {}: {error}", dir.display())),
    }
}

fn metadata(path: &Path) -> Result<Metadata, String> {
    fs::symlink_metadata(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::FileTimes;

    fn set_time(path: &Path, time: SystemTime) {
        let times = FileTimes::new().set_accessed(time).set_modified(time);
        open(path).set_times(times).unwrap();
    }

    /// Opens a file or a directory to set its times: Windows needs write access for that, and
    /// `FILE_FLAG_BACKUP_SEMANTICS` to open a directory.
    #[cfg(windows)]
    fn open(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        File::options()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    }

    /// Opens a file or a directory to set its times (a directory cannot be opened for writing).
    #[cfg(not(windows))]
    fn open(path: &Path) -> File {
        File::open(path).unwrap()
    }

    /// Of units used lately, the oldest are removed until the rest fits in [`MAX_SIZE`]. The files are
    /// sparse, which those of Windows are not by default.
    #[cfg(unix)]
    #[test]
    fn the_oldest_units_go_until_the_rest_fits() {
        let target = std::env::temp_dir().join(format!("xtask-sweep-size-{}", std::process::id()));
        let _ = fs::remove_dir_all(&target);
        let profile = target.join("debug");
        // The incremental caches are units, too.
        let units = ["build/p/b", "incremental/a", "build/q/c", "build/q/d"];
        for (unit, days) in units.into_iter().zip([4, 5, 3, 2]) {
            let unit = profile.join(unit);
            fs::create_dir_all(&unit).unwrap();
            let file = unit.join("file");
            File::create(&file)
                .unwrap()
                .set_len(MAX_SIZE / 5 * 2)
                .unwrap();
            let time = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            set_time(&file, time);
            set_time(&unit, time);
        }
        fs::write(profile.join(BUILD_LOCK), "").unwrap();
        let result = sweep(&target, false);
        let kept = units.map(|unit| profile.join(unit).exists());
        fs::remove_dir_all(&target).unwrap();
        assert_eq!(result, Ok(()));
        assert_eq!(kept, [false, false, true, true]);
    }

    #[test]
    fn a_removed_file_has_no_size() {
        let path = std::env::temp_dir().join(format!("xtask-sweep-none-{}", std::process::id()));
        assert_eq!(size_of(&path), Ok(0));
    }

    /// A unit not used for 40 days stays stale after `sweep` has listed its directories, and a
    /// unit whose fingerprint file was read recently is kept.
    #[test]
    fn listing_a_unit_is_not_a_use() {
        let target = std::env::temp_dir().join(format!("xtask-sweep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&target);
        let profile = target.join("debug");
        let old = SystemTime::now() - Duration::from_secs(40 * 24 * 60 * 60);
        let mut paths = Vec::new();
        for hash in ["stale", "read"] {
            let unit = profile.join("build/p").join(hash);
            for sub in ["fingerprint", "out"] {
                fs::create_dir_all(unit.join(sub)).unwrap();
                let file = unit.join(sub).join("file");
                fs::write(&file, "x").unwrap();
                paths.push(file);
                paths.push(unit.join(sub));
            }
            paths.push(unit);
        }
        fs::write(profile.join(BUILD_LOCK), "").unwrap();
        for path in &paths {
            set_time(path, old);
        }
        // cargo reading the fingerprint of a unit it uses again.
        let fingerprint = profile.join("build/p/read/fingerprint/file");
        let times = FileTimes::new().set_accessed(SystemTime::now());
        File::options()
            .write(true)
            .open(&fingerprint)
            .unwrap()
            .set_times(times)
            .unwrap();

        sweep(&target, true).unwrap();
        sweep(&target, true).unwrap();
        let stale_kept = profile.join("build/p/stale/out/file").exists();
        sweep(&target, false).unwrap();
        let stale_removed = !profile.join("build/p/stale").exists();
        let read_kept = profile.join("build/p/read").exists();
        fs::remove_dir_all(&target).unwrap();
        assert!(stale_kept, "a dry run removed a unit");
        assert!(stale_removed, "the unit unused for 40 days was kept");
        assert!(read_kept, "the unit whose fingerprint was read was removed");
    }
}
