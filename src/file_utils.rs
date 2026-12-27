use percent_encoding::percent_decode_str;
#[cfg(unix)]
use rustix::{fs::Mode, process::umask};
use std::{
    io,
    path::{Component, Path, PathBuf},
};

/// Guarantee that the path is relative and cannot traverse back to parent directories
/// and optionally prevent traversing hidden directories.
///
/// See the unit tests tests::test_sanitize_path* for examples
pub fn sanitize_path(path: impl AsRef<Path>, traverse_hidden: bool) -> Option<PathBuf> {
    let mut buf = PathBuf::new();

    for comp in path.as_ref().components() {
        match comp {
            Component::Normal(name) => buf.push(name),
            Component::ParentDir => {
                buf.pop();
            }
            _ => (),
        }
    }

    // Double-check that all components are Normal and check for hidden dirs
    for comp in buf.components() {
        match comp {
            Component::Normal(_) if traverse_hidden => (),
            Component::Normal(name) if !name.to_str()?.starts_with('.') => (),
            _ => return None,
        }
    }

    Some(buf)
}

/// Checks whether `target_path` is inside any directory listed in `allowed_dirs`.
///
/// An empty `allowed_dirs` slice permits all paths. Matching uses path components
/// so an allowed directory `"up"` matches `"up"` and `"up/sub"`, not `"uploads"`.
pub fn is_dir_allowed(target_path: &Path, allowed_dirs: &[String]) -> bool {
    allowed_dirs.is_empty() || allowed_dirs.iter().any(|dir| target_path.starts_with(dir))
}

/// Checks whether a percent-encoded listing directory path is inside `allowed_dirs`.
pub fn is_encoded_dir_allowed(
    encoded_dir: &str,
    allowed_dirs: &[String],
    allow_hidden: bool,
) -> bool {
    if allowed_dirs.is_empty() {
        return true;
    }
    let decoded = percent_decode_str(encoded_dir).decode_utf8_lossy();
    sanitize_path(decoded.as_ref(), allow_hidden)
        .is_some_and(|dir| is_dir_allowed(&dir, allowed_dirs))
}

/// Checks if any segment of the path is a symlink.
///
/// This function fails if [`std::fs::symlink_metadata`] fails, which usually
/// means user has no permission to access the path.
pub fn contains_symlink(path: impl AsRef<Path>) -> io::Result<bool> {
    let contains_symlink = path
        .as_ref()
        .ancestors()
        // On Windows, `\\?\` won't exist even though it's the root, but there's no need to check it
        // So we filter it out
        .filter(|p| p.exists())
        .map(|p| p.symlink_metadata())
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .any(|p| p.file_type().is_symlink());

    Ok(contains_symlink)
}

/// Get default file creation permissions by umask
#[cfg(unix)]
pub fn get_default_filemode() -> u16 {
    let old = umask(Mode::all());
    umask(old);
    let mode = 0o666 & (!old).as_raw_mode();
    mode as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case("/foo", "foo")]
    #[case("////foo", "foo")]
    #[case("C:/foo", if cfg!(windows) { "foo" } else { "C:/foo" })]
    #[case("../foo", "foo")]
    #[case("../foo/../bar/abc", "bar/abc")]
    fn test_sanitize_path(#[case] input: &str, #[case] output: &str) {
        assert_eq!(
            sanitize_path(Path::new(input), true).unwrap(),
            Path::new(output)
        );
        assert_eq!(
            sanitize_path(Path::new(input), false).unwrap(),
            Path::new(output)
        );
    }

    #[rstest]
    #[case(".foo")]
    #[case("/.foo")]
    #[case("foo/.bar/foo")]
    fn test_sanitize_path_no_hidden_files(#[case] input: &str) {
        assert_eq!(sanitize_path(Path::new(input), false), None);
    }

    #[rstest]
    #[case("up", &["up"], true)]
    #[case("up/sub", &["up"], true)]
    #[case("uploads", &["up"], false)]
    #[case("uploads/sub", &["up"], false)]
    #[case("", &["up"], false)]
    #[case("anything", &[], true)]
    #[case("a/b/c", &["a/b"], true)]
    #[case("a/bc", &["a/b"], false)]
    #[case("dir space", &["dir space"], true)]
    #[case("dir space 2", &["dir space"], false)]
    #[case("uploads", &[""], true)]
    fn test_is_dir_allowed(#[case] target: &str, #[case] allowed: &[&str], #[case] expected: bool) {
        let allowed_dirs: Vec<String> = allowed.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(is_dir_allowed(Path::new(target), &allowed_dirs), expected);
    }

    #[rstest]
    #[case("/up", &["up"], false, true)]
    #[case("/up/", &["up"], false, true)]
    #[case("/up/sub", &["up"], false, true)]
    #[case("/up%2Fsub", &["up"], false, true)]
    #[case("/uploads", &["up"], false, false)]
    #[case("/uploads/sub", &["up"], false, false)]
    #[case("/up/../uploads", &["up"], false, false)]
    #[case("/dir%20space", &["dir space"], false, true)]
    #[case("/dir%20space%202", &["dir space"], false, false)]
    #[case("/", &["up"], false, false)]
    #[case("/", &[], false, true)]
    #[case("/.hidden", &[".hidden"], false, false)]
    #[case("/.hidden", &[".hidden"], true, true)]
    fn test_is_encoded_dir_allowed(
        #[case] encoded_dir: &str,
        #[case] allowed: &[&str],
        #[case] allow_hidden: bool,
        #[case] expected: bool,
    ) {
        let allowed_dirs: Vec<String> = allowed.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            is_encoded_dir_allowed(encoded_dir, &allowed_dirs, allow_hidden),
            expected
        );
    }
}
