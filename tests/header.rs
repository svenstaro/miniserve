use reqwest::blocking::Client;
use rstest::rstest;

mod fixtures;

use crate::fixtures::{Error, reqwest_client, server};

#[rstest]
#[case(vec!["x-info: 123".to_string()])]
#[case(vec!["x-info1: 123".to_string(), "x-info2: 345".to_string()])]
fn custom_header_set(#[case] headers: Vec<String>, reqwest_client: Client) -> Result<(), Error> {
    let server = server(headers.iter().flat_map(|h| vec!["--header", h]));
    let resp = reqwest_client.get(server.url()).send()?;

    for header in headers {
        let mut header_split = header.splitn(2, ':');
        let header_name = header_split.next().unwrap();
        let header_value = header_split.next().unwrap().trim();
        assert_eq!(resp.headers().get(header_name).unwrap(), header_value);
    }

    Ok(())
}

#[rstest]
fn identity_content_encoding_is_removed(reqwest_client: Client) -> Result<(), Error> {
    let server = server(["--header", "Content-Encoding: identity"]);
    let resp = reqwest_client.get(server.url()).send()?;

    assert!(
        resp.headers().get("content-encoding").is_none(),
        "identity Content-Encoding should not be sent: {:?}",
        resp.headers()
    );
    Ok(())
}
