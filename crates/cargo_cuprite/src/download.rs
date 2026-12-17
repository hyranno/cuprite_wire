//! Downloads over HTTPS.

use std::{sync::Arc, time::Duration};

use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig},
};

/// The largest file that is downloaded.
const MAX_SIZE: u64 = 256 << 20;

/// Downloads `url`, which must be `https://` as must be those it redirects to.
pub fn download(url: &str) -> Result<Vec<u8>, String> {
    get(url, true, MAX_SIZE)
}

fn get(url: &str, https_only: bool, max_size: u64) -> Result<Vec<u8>, String> {
    // The certificates of the system, which has those of a company's proxy.
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let agent: Agent = Agent::config_builder()
        .https_only(https_only)
        .tls_config(tls)
        .user_agent(concat!("cargo-cuprite/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    (agent.get(url).call())
        .and_then(|mut response| {
            (response.body_mut().with_config())
                .limit(max_size)
                .read_to_vec()
        })
        .map_err(|e| format!("cannot download {url}: {e}"))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    use super::*;

    /// A server on this machine answering each request with the next of `responses`; returns its URL.
    fn serve(responses: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        url
    }

    fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    const REDIRECT: &str =
        "HTTP/1.1 302 Found\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[test]
    fn test_get() {
        let url = serve(vec![REDIRECT.into(), ok("abc")]);
        assert_eq!(get(&format!("{url}/a"), false, 10).unwrap(), b"abc");
        let url = serve(vec![NOT_FOUND.into()]);
        let message = get(&url, false, 10).unwrap_err();
        assert!(
            message.contains("404") && message.contains(&url),
            "{message}"
        );
        let url = serve(vec![ok("more than ten bytes")]);
        assert!(get(&url, false, 10).is_err());
    }

    #[test]
    fn test_https_only() {
        assert!(download("http://127.0.0.1:9/a").is_err());
    }
}
