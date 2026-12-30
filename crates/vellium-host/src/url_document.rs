// SPDX-License-Identifier: MIT
//! Opens a page from an HTTP server. The HTML compiles into an in-memory pack
//! with the stylesheets and fonts its first paint needs. The page loads
//! everything else from the server itself.

use std::path::PathBuf;

use serde_json::json;
use url::Url;
use vellium_assets::{Folder, Pack};
use vellium_net::Allowlist;
use vellium_packer::{MimeSpec, PackBuilder, PackerError, compile_html_to_document_bin};
use vellium_types::pack::{DOCUMENT_PATH, MANIFEST_PATH, is_valid_pack_path};

use crate::{HostError, failure};

/// A response the app already has for its page.
#[derive(Clone, Debug)]
pub struct PageResponse {
    pub html: String,
    /// `Set-Cookie` values.
    pub cookies: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct UrlDocument {
    pub url: Url,
    /// Saves requesting the page, as a server's first answer takes longest.
    pub response: Option<PageResponse>,
    /// Names the app's storage and its window's class.
    pub app_name: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
    /// Static files to read from disk instead of requesting them. They keep
    /// their URLs on the server, which still serves what is not here.
    pub asset_root: Option<PathBuf>,
}

impl UrlDocument {
    pub(crate) fn load(&self) -> Result<Pack, HostError> {
        let _span = vellium_gpu::StartupSpan::new("load-page");
        let (url, html) = match &self.response {
            Some(response) => {
                for cookie in &response.cookies {
                    vellium_net::store_cookie(&self.url, cookie);
                }
                (self.url.clone(), response.html.clone())
            }
            None => self.fetch_page()?,
        };
        let folder = self.asset_root.clone().map(Folder::new);
        let local = |path: &str| {
            folder
                .as_ref()
                .is_some_and(|folder| folder.mime(path).is_some())
        };
        let pack = build(self, &url, &html, local, |path| {
            let (head, body) = get(&url, url.join(path).ok()?)?;
            (200..300).contains(&head.status).then(|| {
                let mime = header(&head, "content-type").unwrap_or_default();
                (mime.to_owned(), body)
            })
        })
        .map_err(|error| failure("DocumentError", error))?;
        Ok(match folder {
            Some(folder) => pack.with_folder(folder),
            None => pack,
        })
    }

    fn fetch_page(&self) -> Result<(Url, String), HostError> {
        let page = &self.url;
        let fail = |detail: String| failure("DocumentError", format!("{page}: {detail}"));
        let (head, body) =
            get(page, page.clone()).ok_or_else(|| fail("the server did not answer".into()))?;
        if !(200..300).contains(&head.status) {
            return Err(fail(format!("HTTP status {}", head.status)));
        }
        let mime = header(&head, "content-type").unwrap_or_default();
        if !mime.to_ascii_lowercase().starts_with("text/html") {
            return Err(fail(format!("expected text/html, got {mime:?}")));
        }
        let mut url = Url::parse(&head.url).map_err(|error| fail(error.to_string()))?;
        url.set_fragment(page.fragment());
        let html = String::from_utf8_lossy(&body);
        Ok((url, html.trim_start_matches('\u{feff}').to_owned()))
    }
}

fn get(page: &Url, url: Url) -> Option<(vellium_net::Response, Vec<u8>)> {
    vellium_net::fetch_blocking(Allowlist::new(&[], Some(page.clone())), url, &|| false)
}

fn header<'a>(head: &'a vellium_net::Response, name: &str) -> Option<&'a str> {
    head.headers
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value.as_str()))
}

fn build(
    document: &UrlDocument,
    url: &Url,
    html: &str,
    local: impl Fn(&str) -> bool,
    mut fetch: impl FnMut(&str) -> Option<(String, Vec<u8>)>,
) -> Result<Pack, Box<dyn std::error::Error>> {
    let compiled = compile_html_to_document_bin(html, url.path())?;
    let mut pack = PackBuilder::new();
    let mut seen = std::collections::HashSet::new();
    let mut wanted: std::collections::VecDeque<_> = compiled.blocking.into();
    while let Some(path) = wanted.pop_front() {
        if !is_valid_pack_path(&path) || local(&path) || !seen.insert(path.clone()) {
            continue;
        }
        match fetch(&path) {
            Some((mime, bytes)) => {
                if mime.to_ascii_lowercase().starts_with("text/css") {
                    let imports = vellium_layout::imported_sheets(&String::from_utf8_lossy(&bytes));
                    let sheet = url.join(&path)?;
                    let imports = imports.iter().filter_map(|import| sheet.join(import).ok());
                    wanted.extend(
                        imports
                            .filter(|import| import.origin() == url.origin())
                            .map(|import| import.path().to_owned()),
                    );
                }
                pack.add_entry(path, MimeSpec::from_mime(&mime), bytes)?;
            }
            None => eprintln!("vellium: could not load {path}"),
        }
    }
    let manifest = json!({
        "version": 1,
        "app_name": document.app_name,
        "entry_html": "/index.html",
        "served": { "url": url.as_str() },
        "window": {
            "title": document.title,
            "width": document.width,
            "height": document.height,
            "resizable": document.resizable,
        },
    });
    pack.add_entry(DOCUMENT_PATH, MimeSpec::Builtin(0), compiled.bytes)?;
    pack.add_entry(
        MANIFEST_PATH,
        MimeSpec::from_mime("application/json"),
        serde_json::to_vec(&manifest)?,
    )?;
    let bytes = pack.build().map_err(|error: PackerError| error)?;
    Ok(Pack::from_bytes(bytes.into())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{DocumentOrigin, document_location};

    #[test]
    fn a_fetched_page_becomes_a_pack_served_by_its_origin() {
        let document = UrlDocument {
            url: Url::parse("http://127.0.0.1:5000/").unwrap(),
            response: None,
            app_name: "Notes".into(),
            title: "Notes".into(),
            width: 640,
            height: 480,
            resizable: true,
            asset_root: None,
        };
        let html = r#"<!doctype html><link rel="stylesheet" href="/a.css">
            <link rel="stylesheet" href="/missing.css"><link rel="stylesheet" href="/disk.css"><script type="module" src="/a.js"></script>"#;
        let mut requested = Vec::new();
        let pack = build(
            &document,
            &document.url,
            html,
            |path| path == "/disk.css",
            |path| {
                requested.push(path.to_owned());
                let css = match path {
                    "/a.css" => "@import 'css/b.css'; @import 'https://other.test/c.css'; a{}",
                    "/css/b.css" => "@import '../a.css'; @import '/disk.css'; b{}",
                    _ => return None,
                };
                Some(("text/css; charset=utf-8".into(), css.into()))
            },
        )
        .unwrap();
        assert_eq!(requested, ["/a.css", "/missing.css", "/css/b.css"]);
        assert!(pack.entry("/a.css").is_some() && pack.entry("/css/b.css").is_some());
        assert!(pack.entry("/missing.css").is_none());
        assert!(
            pack.entry("/a.js").is_none(),
            "scripts come from the server"
        );
        assert_eq!(pack.document().unwrap().scripts().len(), 4);
        let (url, origin) = document_location(&pack).unwrap();
        assert_eq!(
            (url.as_str(), origin),
            ("http://127.0.0.1:5000/", DocumentOrigin::App)
        );
    }
}
