// SPDX-License-Identifier: MIT

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use bytes::Bytes;
use vellium_types::pack::is_valid_pack_path;

/// A directory of static files that stand in for entries a pack lacks.
#[derive(Debug)]
pub struct Folder {
    root: PathBuf,
    /// The cascade reads every linked sheet again on each style update.
    sheets: Mutex<HashMap<String, Bytes>>,
}

impl Folder {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            sheets: Mutex::default(),
        }
    }

    /// The file and MIME type at a pack path. HTML is left to the server, which
    /// may fill it in. A path that could leave the folder finds nothing.
    fn locate(&self, path: &str) -> Option<(PathBuf, &'static str)> {
        if !is_valid_pack_path(path) || path.starts_with("/__vellium/") {
            return None;
        }
        let mut file = self.root.clone();
        for name in path[1..].split('/') {
            // A drive, stream or device name would leave the folder on Windows.
            let plain = Path::new(name).components().count() == 1 && !name.contains(':');
            if !plain {
                return None;
            }
            file.push(name);
        }
        let mime = mime_guess::from_path(&file).first_raw()?;
        (mime != "text/html").then_some((file, mime))
    }

    /// The MIME type of the file at a pack path, if there is one.
    pub fn mime(&self, path: &str) -> Option<&'static str> {
        let (file, mime) = self.locate(path)?;
        file.is_file().then_some(mime)
    }

    pub(crate) fn read(&self, path: &str) -> io::Result<Option<(&'static str, Bytes)>> {
        let Some((file, mime)) = self.locate(path) else {
            return Ok(None);
        };
        let sheet = mime == "text/css";
        if sheet && let Some(bytes) = self.sheets.lock().unwrap().get(path) {
            return Ok(Some((mime, bytes.clone())));
        }
        if !file.is_file() {
            return Ok(None);
        }
        let bytes = Bytes::from(fs::read(file)?);
        if sheet {
            self.sheets
                .lock()
                .unwrap()
                .insert(path.to_owned(), bytes.clone());
        }
        Ok(Some((mime, bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_files_below_its_root_and_leaves_html_to_the_server() {
        let root = tempfile::tempdir().unwrap();
        let inside = root.path().join("dist");
        fs::create_dir_all(inside.join("assets")).unwrap();
        fs::write(root.path().join("secret.js"), "secret").unwrap();
        fs::write(inside.join("index.html"), "<p>template</p>").unwrap();
        fs::write(inside.join("assets/app.js"), "run()").unwrap();
        fs::write(inside.join("assets/app.css"), "a{}").unwrap();
        let folder = Folder::new(inside.clone());

        let (mime, bytes) = folder.read("/assets/app.js").unwrap().unwrap();
        assert_eq!((mime, bytes.as_ref()), ("text/javascript", &b"run()"[..]));
        assert_eq!(folder.mime("/assets/app.css"), Some("text/css"));
        let drive = format!("/{}", root.path().join("secret.js").display());
        for path in [
            "/index.html",
            "/assets",
            "/assets/missing.js",
            "/../secret.js",
            "/assets/app.js:stream.js",
            &drive.replace('\\', "/"),
        ] {
            assert!(folder.read(path).unwrap().is_none(), "{path}");
            assert!(folder.mime(path).is_none(), "{path}");
        }
        // Sheets stay in memory, as the cascade asks for them over and over.
        folder.read("/assets/app.css").unwrap().unwrap();
        fs::remove_file(inside.join("assets/app.css")).unwrap();
        assert!(folder.read("/assets/app.css").unwrap().is_some());
    }
}
