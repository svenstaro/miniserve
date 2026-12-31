use std::fs::{File, FileType};
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use libflate::gzip::Encoder;
use log::warn;
use serde::Deserialize;
use strum::{Display, EnumIter, EnumString};
use tar::Builder;
use zip::{ZipWriter, write};

use crate::errors::RuntimeError;

/// Available archive methods
#[derive(Deserialize, Clone, Copy, EnumIter, EnumString, Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum ArchiveMethod {
    /// Gzipped tarball
    TarGz,

    /// Regular tarball
    Tar,

    /// Regular zip
    Zip,
}

impl ArchiveMethod {
    pub fn extension(self) -> String {
        match self {
            Self::TarGz => "tar.gz",
            Self::Tar => "tar",
            Self::Zip => "zip",
        }
        .to_string()
    }

    pub fn content_type(self) -> String {
        match self {
            Self::TarGz => "application/gzip",
            Self::Tar => "application/tar",
            Self::Zip => "application/zip",
        }
        .to_string()
    }

    pub fn is_enabled(self, tar_enabled: bool, tar_gz_enabled: bool, zip_enabled: bool) -> bool {
        match self {
            Self::TarGz => tar_gz_enabled,
            Self::Tar => tar_enabled,
            Self::Zip => zip_enabled,
        }
    }

    /// Make an archive out of the given directory, and write the output to the given writer.
    ///
    /// Recursively includes all files and subdirectories.
    ///
    /// If `skip_symlinks` is `true`, symlinks fill not be followed and will just be ignored.
    pub fn create_archive<T, W>(
        self,
        dir: T,
        skip_symlinks: bool,
        out: W,
    ) -> Result<(), RuntimeError>
    where
        T: AsRef<Path>,
        W: std::io::Write,
    {
        let dir = dir.as_ref();
        match self {
            Self::TarGz => tar_gz(dir, skip_symlinks, out),
            Self::Tar => tar_dir(dir, skip_symlinks, out),
            Self::Zip => zip_dir(dir, skip_symlinks, out),
        }
    }
}

/// Write a gzipped tarball of `dir` in `out`.
fn tar_gz<W>(dir: &Path, skip_symlinks: bool, out: W) -> Result<(), RuntimeError>
where
    W: std::io::Write,
{
    let mut out = Encoder::new(out).map_err(|e| RuntimeError::IoError("GZIP".to_string(), e))?;

    tar_dir(dir, skip_symlinks, &mut out)?;

    out.finish()
        .into_result()
        .map_err(|e| RuntimeError::IoError("GZIP finish".to_string(), e))?;

    Ok(())
}

/// Write a tarball of `dir` in `out`.
///
/// The target directory will be saved as a top-level directory in the archive.
///
/// For example, consider this directory structure:
///
/// ```ignore
/// a
/// └── b
///     └── c
///         ├── e
///         ├── f
///         └── g
/// ```
///
/// Making a tarball out of `"a/b/c"` will result in this archive content:
///
/// ```ignore
/// c
/// ├── e
/// ├── f
/// └── g
/// ```
fn tar_dir<W>(dir: &Path, skip_symlinks: bool, out: W) -> Result<(), RuntimeError>
where
    W: std::io::Write,
{
    let inner_folder = dir.file_name().ok_or_else(|| {
        RuntimeError::InvalidPathError("Directory name terminates in \"..\"".to_string())
    })?;

    let directory = inner_folder.to_str().ok_or_else(|| {
        RuntimeError::InvalidPathError(
            "Directory name contains invalid UTF-8 characters".to_string(),
        )
    })?;

    tar(dir, directory.to_string(), skip_symlinks, out)
        .map_err(|e| RuntimeError::ArchiveCreationError("tarball".to_string(), Box::new(e)))
}

/// Writes a tarball of `dir` in `out`.
///
/// The content of `src_dir` will be saved in the archive as a folder named `inner_folder`.
fn tar<W>(
    src_dir: &Path,
    inner_folder: String,
    skip_symlinks: bool,
    out: W,
) -> Result<(), RuntimeError>
where
    W: std::io::Write,
{
    let mut tar_builder = Builder::new(out);

    tar_builder.follow_symlinks(!skip_symlinks);

    // Recursively adds the content of src_dir into the archive stream. Dead-end symlinks would make
    // `append_dir_all` give up half way through, so those need the slower walk that skips them.
    let appended = if skip_symlinks || !contains_dead_end(src_dir).unwrap_or(false) {
        tar_builder.append_dir_all(inner_folder, src_dir)
    } else {
        append_dir_all_skipping_dead_ends(&mut tar_builder, Path::new(&inner_folder), src_dir)
    };
    appended.map_err(|e| {
        RuntimeError::IoError(
            format!(
                "Failed to append the content of '{}' to the TAR archive",
                src_dir.to_str().unwrap_or("file")
            ),
            e,
        )
    })?;

    // Finish the archive
    tar_builder.into_inner().map_err(|e| {
        RuntimeError::IoError("Failed to finish writing the TAR archive".to_string(), e)
    })?;

    Ok(())
}

/// A directory that is still to be archived.
struct PendingDir {
    path: PathBuf,
    /// The resolved paths of the directory itself and of every directory it was reached through.
    parents: Vec<PathBuf>,
}

impl PendingDir {
    fn root(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            parents: vec![path.canonicalize()?],
        })
    }

    fn child(&self, path: PathBuf) -> io::Result<Self> {
        let mut parents = self.parents.clone();
        parents.push(path.canonicalize()?);
        Ok(Self { path, parents })
    }

    /// Whether the symlink `path` in this directory has nothing to archive behind it: its target
    /// does not exist or cannot be resolved, or it leads back to a directory we came through.
    ///
    /// Targets that exist but cannot be read are not dead ends, those are real errors.
    fn is_dead_end(&self, path: &Path) -> bool {
        match std::fs::metadata(path) {
            Ok(target) => {
                target.is_dir()
                    && path
                        .canonicalize()
                        .is_ok_and(|target| self.parents.contains(&target))
            }
            Err(e) => e.kind() != ErrorKind::PermissionDenied,
        }
    }
}

fn warn_dead_end(path: &Path) {
    warn!(
        "Leaving symlink '{}' out of the archive, it is broken or leads back to a parent directory",
        path.display()
    );
}

/// Lists the entries of `dir`. The directory is closed again before this returns.
fn list_dir(dir: &Path) -> io::Result<Vec<(PathBuf, FileType)>> {
    std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            Ok((entry.path(), entry.file_type()?))
        })
        .collect()
}

/// Whether there is a dead-end symlink anywhere in `dir`, looking through symlinks to directories.
fn contains_dead_end(dir: &Path) -> io::Result<bool> {
    let mut stack = vec![PendingDir::root(dir)?];
    while let Some(dir) = stack.pop() {
        for (path, file_type) in list_dir(&dir.path)? {
            if file_type.is_symlink() && dir.is_dead_end(&path) {
                return Ok(true);
            }
            if file_type.is_dir() || (file_type.is_symlink() && path.is_dir()) {
                stack.push(dir.child(path)?);
            }
        }
    }

    Ok(false)
}

/// Recursively adds `src_dir` to the archive as `dest_dir`, following symlinks.
///
/// This works like [`Builder::append_dir_all`], except that dead-end symlinks and special
/// files are left out of the archive instead of failing the whole operation half way through.
fn append_dir_all_skipping_dead_ends<W: Write>(
    tar_builder: &mut Builder<W>,
    dest_dir: &Path,
    src_dir: &Path,
) -> io::Result<()> {
    let mut stack = vec![(dest_dir.to_path_buf(), PendingDir::root(src_dir)?)];
    while let Some((dest, src)) = stack.pop() {
        tar_builder.append_dir(&dest, &src.path)?;

        for (path, file_type) in list_dir(&src.path)? {
            let name = dest.join(path.file_name().unwrap_or_default());

            if file_type.is_symlink() && src.is_dead_end(&path) {
                warn_dead_end(&path);
                continue;
            }

            // Follows symlinks, and fails on a target that cannot be read instead of skipping it
            let target_type = std::fs::metadata(&path)?.file_type();
            if target_type.is_dir() {
                stack.push((name, src.child(path)?));
            } else if target_type.is_file() {
                tar_builder.append_path_with_name(&path, &name)?;
            } else {
                warn!(
                    "Leaving special file '{}' out of the archive",
                    path.display()
                );
            }
        }
    }

    Ok(())
}

/// Write a zip of `dir` in `out`.
///
/// The target directory will be saved as a top-level directory in the archive.
///
/// For example, consider this directory structure:
///
/// ```ignore
/// a
/// └── b
///     └── c
///         ├── e
///         ├── f
///         └── g
/// ```
///
/// Making a zip out of `"a/b/c"` will result in this archive content:
///
/// ```ignore
/// c
/// ├── e
/// ├── f
/// └── g
/// ```
fn create_zip_from_directory<W>(
    out: W,
    directory: &Path,
    skip_symlinks: bool,
) -> Result<(), RuntimeError>
where
    W: std::io::Write + std::io::Seek,
{
    let options =
        write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut paths_queue = vec![
        PendingDir::root(directory)
            .map_err(|e| RuntimeError::IoError("Could not read directory".to_string(), e))?,
    ];
    let zip_root_folder_name = directory.file_name().ok_or_else(|| {
        RuntimeError::InvalidPathError("Directory name terminates in \"..\"".to_string())
    })?;

    let mut zip_writer = ZipWriter::new(out);
    let mut buffer = Vec::new();
    while !paths_queue.is_empty() {
        let next = paths_queue.pop().ok_or_else(|| {
            RuntimeError::ArchiveCreationDetailError("Could not get path from queue".to_string())
        })?;
        let current_dir = next.path.as_path();
        let directory_entries = list_dir(current_dir)
            .map_err(|e| RuntimeError::IoError("Could not read directory".to_string(), e))?;
        let zip_directory = Path::new(zip_root_folder_name).join(
            current_dir.strip_prefix(directory).map_err(|_| {
                RuntimeError::ArchiveCreationDetailError(
                    "Could not append base directory".to_string(),
                )
            })?,
        );

        for (entry_path, entry_type) in directory_entries {
            if entry_type.is_symlink() {
                if skip_symlinks {
                    continue;
                }
                if next.is_dead_end(&entry_path) {
                    warn_dead_end(&entry_path);
                    continue;
                }
            }
            let entry_metadata = std::fs::metadata(entry_path.clone()).map_err(|e| {
                RuntimeError::IoError(
                    format!(
                        "Could not get file metadata of '{}'",
                        entry_path.to_string_lossy()
                    )
                    .to_string(),
                    e,
                )
            })?;

            let current_entry_name = entry_path.file_name().ok_or_else(|| {
                RuntimeError::InvalidPathError("Invalid file or directory name".to_string())
            })?;

            // To let every software correctly parse the file structure in ZIP files that are produced
            // on any platform (esp. Windows), always use forward slashes. The documentation:
            // https://users.cs.jmu.edu/buchhofp/forensics/formats/pkzip.html
            let relative_path = if cfg!(windows) {
                let branch = zip_directory
                    .as_os_str()
                    .to_string_lossy()
                    .trim_end_matches(r"\") // every branch ends with two backslashes "\\".
                    .replace(r"\", "/"); // every branch uses backslash "\" as path separators.
                let leaf = current_entry_name.to_string_lossy();
                format!("{branch}/{leaf}") // construct a Unix-style path in the simplest way.
            } else {
                zip_directory
                    .join(current_entry_name)
                    .into_os_string()
                    .to_string_lossy()
                    .into_owned()
            };

            if entry_metadata.is_file() {
                let mut f = File::open(&entry_path)
                    .map_err(|e| RuntimeError::IoError("Could not open file".to_string(), e))?;
                f.read_to_end(&mut buffer).map_err(|e| {
                    RuntimeError::IoError("Could not read from file".to_string(), e)
                })?;
                zip_writer.start_file(relative_path, options).map_err(|_| {
                    RuntimeError::ArchiveCreationDetailError(
                        "Could not add file path to ZIP".to_string(),
                    )
                })?;
                zip_writer.write(buffer.as_ref()).map_err(|_| {
                    RuntimeError::ArchiveCreationDetailError(
                        "Could not write file to ZIP".to_string(),
                    )
                })?;
                buffer.clear();
            } else if entry_metadata.is_dir() {
                zip_writer
                    .add_directory(relative_path, options)
                    .map_err(|_| {
                        RuntimeError::ArchiveCreationDetailError(
                            "Could not add directory path to ZIP".to_string(),
                        )
                    })?;
                paths_queue.push(next.child(entry_path).map_err(|e| {
                    RuntimeError::IoError("Could not read directory".to_string(), e)
                })?);
            }
        }
    }

    zip_writer.finish().map_err(|_| {
        RuntimeError::ArchiveCreationDetailError("Could not finish writing ZIP archive".to_string())
    })?;
    Ok(())
}

/// Writes a zip of `dir` in `out`.
///
/// The content of `src_dir` will be saved in the archive as the  folder named .
fn zip_data<W>(src_dir: &Path, skip_symlinks: bool, mut out: W) -> Result<(), RuntimeError>
where
    W: std::io::Write,
{
    let mut data = Vec::new();
    let memory_file = Cursor::new(&mut data);
    create_zip_from_directory(memory_file, src_dir, skip_symlinks).map_err(|e| {
        RuntimeError::ArchiveCreationError(
            "Failed to create the ZIP archive".to_string(),
            Box::new(e),
        )
    })?;

    out.write_all(data.as_mut_slice())
        .map_err(|e| RuntimeError::IoError("Failed to write the ZIP archive".to_string(), e))?;

    Ok(())
}

fn zip_dir<W>(dir: &Path, skip_symlinks: bool, out: W) -> Result<(), RuntimeError>
where
    W: std::io::Write,
{
    let inner_folder = dir.file_name().ok_or_else(|| {
        RuntimeError::InvalidPathError("Directory name terminates in \"..\"".to_string())
    })?;

    inner_folder.to_str().ok_or_else(|| {
        RuntimeError::InvalidPathError(
            "Directory name contains invalid UTF-8 characters".to_string(),
        )
    })?;

    zip_data(dir, skip_symlinks, out)
        .map_err(|e| RuntimeError::ArchiveCreationError("zip".to_string(), Box::new(e)))
}
