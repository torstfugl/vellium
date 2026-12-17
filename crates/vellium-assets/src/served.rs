// SPDX-License-Identifier: MIT

use serde_json::Value;
use url::Url;

/// The HTTP server behind a document, when its manifest names one: the Vite
/// server of `vellium dev`, or the page URL an embedding app opened.
pub fn served_url(manifest: &Value) -> Option<Url> {
    ["/served/url", "/dev/origin"]
        .iter()
        .find_map(|key| manifest.pointer(key)?.as_str())
        .and_then(|url| Url::parse(url).ok())
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_http_url_serves_a_document() {
        let url = |manifest| served_url(&manifest).map(String::from);
        assert_eq!(
            url(serde_json::json!({"served": {"url": "http://127.0.0.1:5000/app?x=1"}})).unwrap(),
            "http://127.0.0.1:5000/app?x=1"
        );
        assert_eq!(
            url(serde_json::json!({"dev": {"origin": "http://127.0.0.1:5173"}})).unwrap(),
            "http://127.0.0.1:5173/"
        );
        for invalid in [
            "file:///a",
            "http://user@127.0.0.1/",
            "http://u:p@127.0.0.1/",
            "/app",
        ] {
            assert!(url(serde_json::json!({"served": {"url": invalid}})).is_none());
        }
        assert!(url(serde_json::json!({})).is_none());
    }
}
