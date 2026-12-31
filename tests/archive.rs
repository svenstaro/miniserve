use std::io::Cursor;

use assert_fs::fixture::{ChildPath, SymlinkToDir};
use libflate::gzip::Decoder;
use reqwest::{StatusCode, blocking::Client};
use rstest::rstest;
use select::{document::Document, predicate::Text};
use zip::ZipArchive;

mod fixtures;

use crate::fixtures::{
    BROKEN_SYMLINK, DEEPLY_NESTED_FILE, DIRECTORY_SYMLINK, Error, FILE_SYMLINK, FILES, TestServer,
    reqwest_client, server,
};

enum ArchiveKind {
    TarGz,
    Tar,
    Zip,
}

impl ArchiveKind {
    fn server_option(&self) -> &'static str {
        match self {
            ArchiveKind::TarGz => "--enable-tar-gz",
            ArchiveKind::Tar => "--enable-tar",
            ArchiveKind::Zip => "--enable-zip",
        }
    }

    fn link_text(&self) -> &'static str {
        match self {
            ArchiveKind::TarGz => "Download .tar.gz",
            ArchiveKind::Tar => "Download .tar",
            ArchiveKind::Zip => "Download .zip",
        }
    }

    fn download_param(&self) -> &'static str {
        match self {
            ArchiveKind::TarGz => "?download=tar_gz",
            ArchiveKind::Tar => "?download=tar",
            ArchiveKind::Zip => "?download=zip",
        }
    }
}

fn fetch_index_document(
    reqwest_client: &Client,
    server: &TestServer,
    expected: StatusCode,
) -> Result<Document, Error> {
    let resp = reqwest_client.get(server.url()).send()?;
    assert_eq!(resp.status(), expected);

    Ok(Document::from_read(resp)?)
}

fn download_archive(
    reqwest_client: &Client,
    server: &TestServer,
    kind: &ArchiveKind,
) -> Result<(StatusCode, Vec<u8>), Error> {
    let resp = reqwest_client
        .get(server.url().join(kind.download_param())?)
        .send()?;

    Ok((resp.status(), resp.bytes()?.to_vec()))
}

fn download_archive_bytes(
    reqwest_client: &Client,
    server: &TestServer,
    kind: ArchiveKind,
) -> Result<(StatusCode, usize), Error> {
    let (status, bytes) = download_archive(reqwest_client, server, &kind)?;

    Ok((status, bytes.len()))
}

/// Read the names of all the entries in an archive, failing if the archive is not valid.
fn archive_entry_names(kind: &ArchiveKind, bytes: Vec<u8>) -> Result<Vec<String>, Error> {
    fn tar_entry_names(reader: impl std::io::Read) -> Result<Vec<String>, Error> {
        let mut names = vec![];
        for entry in tar::Archive::new(reader).entries()? {
            names.push(entry?.path()?.to_string_lossy().into_owned());
        }
        Ok(names)
    }

    match kind {
        ArchiveKind::TarGz => tar_entry_names(Decoder::new(Cursor::new(bytes))?),
        ArchiveKind::Tar => tar_entry_names(Cursor::new(bytes)),
        ArchiveKind::Zip => {
            let mut archive = ZipArchive::new(Cursor::new(bytes))?;
            let mut names = vec![];
            for i in 0..archive.len() {
                names.push(archive.by_index(i)?.name()?.to_string());
            }
            Ok(names)
        }
    }
}

fn assert_link_presence(document: &Document, present: &[&str], absent: &[&str]) {
    let contains_text =
        |document: &Document, text: &str| document.find(Text).any(|x| x.text() == text);

    for text in present {
        assert!(
            contains_text(document, text),
            "Expected link text '{text}' to be present",
        );
    }

    for text in absent {
        assert!(
            !contains_text(document, text),
            "Expected link text '{text}' to be absent",
        );
    }
}

/// By default, all archive links are hidden.
#[rstest]
fn archives_are_disabled_links(server: TestServer, reqwest_client: Client) -> Result<(), Error> {
    let document = fetch_index_document(&reqwest_client, &server, StatusCode::OK)?;
    assert_link_presence(
        &document,
        &[],
        &[
            ArchiveKind::TarGz.link_text(),
            ArchiveKind::Tar.link_text(),
            ArchiveKind::Zip.link_text(),
        ],
    );

    Ok(())
}

/// By default, downloading archives is forbidden.
#[rstest]
#[case(ArchiveKind::TarGz)]
#[case(ArchiveKind::Tar)]
#[case(ArchiveKind::Zip)]
fn archives_are_disabled_downloads(
    #[case] kind: ArchiveKind,
    server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let (status_code, _) = download_archive_bytes(&reqwest_client, &server, kind)?;
    assert_eq!(status_code, StatusCode::FORBIDDEN);

    Ok(())
}

/// When indexing is disabled, archive links are hidden despite enabled archive options.
#[rstest]
fn archives_are_disabled_when_indexing_disabled_links(
    #[with(&["--disable-indexing", "--enable-tar-gz", "--enable-tar", "--enable-zip"])]
    server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let document = fetch_index_document(&reqwest_client, &server, StatusCode::NOT_FOUND)?;
    assert_link_presence(
        &document,
        &[],
        &[
            ArchiveKind::TarGz.link_text(),
            ArchiveKind::Tar.link_text(),
            ArchiveKind::Zip.link_text(),
        ],
    );

    Ok(())
}

/// When indexing is disabled, archive downloads are not found despite enabled archive options.
#[rstest]
#[case(ArchiveKind::TarGz)]
#[case(ArchiveKind::Tar)]
#[case(ArchiveKind::Zip)]
fn archives_are_disabled_when_indexing_disabled_downloads(
    #[case] kind: ArchiveKind,
    #[with(&["--disable-indexing", "--enable-tar-gz", "--enable-tar", "--enable-zip"])]
    server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let (status_code, _) = download_archive_bytes(&reqwest_client, &server, kind)?;
    assert_eq!(status_code, StatusCode::NOT_FOUND);

    Ok(())
}

/// Ensure the link and download to the specified archive is available and others are not
#[rstest]
#[case::tar_gz(ArchiveKind::TarGz)]
#[case::tar(ArchiveKind::Tar)]
#[case::zip(ArchiveKind::Zip)]
fn archives_links_and_downloads(
    #[case] kind: ArchiveKind,
    #[with(&[kind.server_option()])] server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let document = fetch_index_document(&reqwest_client, &server, StatusCode::OK)?;

    let (link_text, other_links, tar_gz_status, tar_status, zip_status) = match kind {
        ArchiveKind::TarGz => (
            ArchiveKind::TarGz.link_text(),
            [ArchiveKind::Tar.link_text(), ArchiveKind::Zip.link_text()],
            StatusCode::OK,
            StatusCode::FORBIDDEN,
            StatusCode::FORBIDDEN,
        ),
        ArchiveKind::Tar => (
            ArchiveKind::Tar.link_text(),
            [ArchiveKind::TarGz.link_text(), ArchiveKind::Zip.link_text()],
            StatusCode::FORBIDDEN,
            StatusCode::OK,
            StatusCode::FORBIDDEN,
        ),
        ArchiveKind::Zip => (
            ArchiveKind::Zip.link_text(),
            [ArchiveKind::TarGz.link_text(), ArchiveKind::Tar.link_text()],
            StatusCode::FORBIDDEN,
            StatusCode::FORBIDDEN,
            StatusCode::OK,
        ),
    };

    assert_link_presence(&document, &[link_text], &other_links);

    for (kind, expected) in [
        (ArchiveKind::TarGz, tar_gz_status),
        (ArchiveKind::Tar, tar_status),
        (ArchiveKind::Zip, zip_status),
    ] {
        let (status, _) = download_archive_bytes(&reqwest_client, &server, kind)?;
        assert_eq!(status, expected);
    }

    Ok(())
}

/// Broken symlinks (from [`fixtures::BROKEN_SYMLINK`]) are left out of the archive, which is
/// otherwise complete and valid.
#[rstest]
#[case::tar_gz(ArchiveKind::TarGz)]
#[case::tar(ArchiveKind::Tar)]
#[case::zip(ArchiveKind::Zip)]
fn archives_skip_broken_symlinks(
    #[case] kind: ArchiveKind,
    #[with(&[ArchiveKind::TarGz.server_option(), ArchiveKind::Tar.server_option(), ArchiveKind::Zip.server_option()])]
    server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let (status_code, bytes) = download_archive(&reqwest_client, &server, &kind)?;
    assert_eq!(status_code, StatusCode::OK);

    let names = archive_entry_names(&kind, bytes)?;

    for file in FILES.iter().copied().chain([DEEPLY_NESTED_FILE]) {
        assert!(
            names.iter().any(|name| name.ends_with(file)),
            "'{file}' is missing from {names:?}"
        );
    }
    assert!(
        !names.iter().any(|name| name.ends_with(BROKEN_SYMLINK)),
        "broken symlink is present in {names:?}"
    );

    Ok(())
}

/// Symlinks that lead back to a directory they are in are left out of the archive. Following two of
/// them would double the size of the archive at every level.
#[rstest]
#[case::tar_gz(ArchiveKind::TarGz)]
#[case::tar(ArchiveKind::Tar)]
#[case::zip(ArchiveKind::Zip)]
fn archives_skip_symlink_loops(
    #[case] kind: ArchiveKind,
    #[with(&[ArchiveKind::TarGz.server_option(), ArchiveKind::Tar.server_option(), ArchiveKind::Zip.server_option()])]
    server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let some_dir = server.path().join("someDir");
    for (link, target) in [
        ("loop_to_root", server.path()),
        ("loop_to_self", some_dir.as_path()),
    ] {
        ChildPath::new(some_dir.join(link)).symlink_to_dir(target)?;
    }

    let (status_code, bytes) = download_archive(&reqwest_client, &server, &kind)?;
    assert_eq!(status_code, StatusCode::OK);

    let names = archive_entry_names(&kind, bytes)?;

    assert!(
        !names.iter().any(|name| name.contains("loop_to_")),
        "symlink loop is present in {names:?}"
    );
    for file in ["someDir/alpha", DEEPLY_NESTED_FILE] {
        assert_eq!(
            names.iter().filter(|name| name.ends_with(file)).count(),
            1,
            "'{file}' is not in {names:?} exactly once"
        );
    }

    Ok(())
}

/// With `--no-symlinks`, nothing behind a symlink ends up in a ZIP archive.
#[rstest]
fn zip_archives_respect_no_symlinks(
    #[with(&["--enable-zip", "--no-symlinks"])] server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let kind = ArchiveKind::Zip;
    let (status_code, bytes) = download_archive(&reqwest_client, &server, &kind)?;
    assert_eq!(status_code, StatusCode::OK);

    let names = archive_entry_names(&kind, bytes)?;

    assert!(names.iter().any(|name| name.ends_with(FILES[0])));
    for symlink in [FILE_SYMLINK, DIRECTORY_SYMLINK, BROKEN_SYMLINK] {
        assert!(
            !names.iter().any(|name| name.contains(symlink)),
            "'{symlink}' is present in {names:?}"
        );
    }

    Ok(())
}

/// ZIP archives store entry names using unix-style paths (no backslashes).
/// The "someDir" dir is constructed by [`fixtures`] and all items in it can be correctly processed.
#[rstest]
fn zip_archives_store_entry_name_in_unix_style(
    #[with(&["--enable-zip"])] server: TestServer,
    reqwest_client: Client,
) -> Result<(), Error> {
    let resp = reqwest_client
        .get(server.url().join("someDir/?download=zip")?)
        .send()?
        .error_for_status()?;

    assert_eq!(resp.status(), StatusCode::OK);

    let mut archive = ZipArchive::new(Cursor::new(resp.bytes()?))?;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name()?;

        assert!(
            !name.contains(r"\"),
            "ZIP entry '{}' contains a backslash",
            name
        );
    }

    Ok(())
}
