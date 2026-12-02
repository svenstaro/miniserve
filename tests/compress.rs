mod fixtures;

use std::fs;

use reqwest::blocking::Client;
use reqwest::header::CONTENT_ENCODING;
use rstest::rstest;

use crate::fixtures::{Error, reqwest_client, server};

/// `--compress-response` must not wrap an already-compressed payload in another
/// content encoding. Browsers then decode the transfer and save different bytes
/// than the file on disk (for example a `.tar.gz` that is no longer gzip).
/// Plain text should still be compressed.
#[rstest]
fn compress_response_does_not_recompress_archives(reqwest_client: Client) -> Result<(), Error> {
    let server = server(["--compress-response"]);
    let payload = vec![b'A'; 4096];
    fs::write(server.path().join("archive.tar.gz"), &payload)?;
    fs::write(server.path().join("archive.tgz"), &payload)?;
    fs::write(server.path().join("notes.txt"), &payload)?;

    for name in ["archive.tar.gz", "archive.tgz"] {
        let response = reqwest_client
            .get(format!("{}/{name}", server.url()))
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .send()?
            .error_for_status()?;

        assert!(
            response.headers().get(CONTENT_ENCODING).is_none(),
            "{name} was transfer-encoded as {:?}",
            response.headers().get(CONTENT_ENCODING)
        );
        assert_eq!(
            response.bytes()?.as_ref(),
            payload.as_slice(),
            "{name} body did not match the file on disk"
        );
    }

    let compressed = reqwest_client
        .get(format!("{}/notes.txt", server.url()))
        .header("accept-encoding", "gzip")
        .send()?
        .error_for_status()?;
    assert_eq!(
        compressed
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok()),
        Some("gzip"),
        "plain text should still be gzip-compressed"
    );
    assert_ne!(compressed.bytes()?.as_ref(), payload.as_slice());

    Ok(())
}

/// On-the-fly ZIP archives are stored uncompressed, so `--compress-response`
/// should still transfer-encode them. Generated `.tar.gz` downloads are already
/// gzip and must be sent without another `Content-Encoding`.
#[rstest]
fn compress_response_encodes_stored_zip_but_not_tar_gz(
    reqwest_client: Client,
) -> Result<(), Error> {
    let server = server(["--compress-response", "--enable-zip", "--enable-tar-gz"]);

    let zip = reqwest_client
        .get(format!("{}/?download=zip", server.url()))
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .send()?
        .error_for_status()?;
    let zip_encoding = zip
        .headers()
        .get(CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    assert!(
        matches!(
            zip_encoding.as_deref(),
            Some("br" | "gzip" | "deflate" | "zstd")
        ),
        "generated zip should still be transfer-encoded, got {zip_encoding:?}"
    );
    // Drain the stream so archive generation finishes cleanly.
    let _ = zip.bytes()?;

    let tar_gz = reqwest_client
        .get(format!("{}/?download=tar_gz", server.url()))
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .send()?
        .error_for_status()?;
    assert!(
        tar_gz.headers().get(CONTENT_ENCODING).is_none(),
        "generated tar.gz was transfer-encoded as {:?}",
        tar_gz.headers().get(CONTENT_ENCODING)
    );
    let tar_gz_bytes = tar_gz.bytes()?;
    assert!(
        tar_gz_bytes.starts_with(&[0x1f, 0x8b]),
        "generated tar.gz should be raw gzip, got {:02x?}",
        tar_gz_bytes.get(..2)
    );

    Ok(())
}
