// SPDX-License-Identifier: MIT
//! Files of the user from the dialog to scripts, over V8 and the disk.

use std::{fs, path::PathBuf, sync::mpsc};

use vellium_types::{
    file::DiskFile,
    host::{HostRequest, HostValue},
};

use super::*;

struct Harness {
    runner: DocumentRunner<'static>,
    host: mpsc::Receiver<HostRequest>,
    folder: PathBuf,
}

impl Harness {
    fn new(name: &str) -> Self {
        support::initialize_v8();
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("files-{name}"));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::write(folder.join("digits.txt"), "0123456789").unwrap();
        fs::write(folder.join("sub/note.md"), "note").unwrap();
        let (sender, host) = mpsc::channel();
        let trace = Trace::default();
        let engine = Engine::new(trace.clone());
        let runner = DocumentRunner::new(
            options(Instant::now(), true),
            &fixture(&[]),
            sources(|_| None).with_host_requests(sender),
            Box::new(engine),
            Box::new(Paint(trace)),
            Instant::now,
        )
        .unwrap();
        let mut harness = Self {
            runner,
            host,
            folder,
        };
        harness.eval(
            r#"globalThis.input = document.body.appendChild(document.createElement("input"));
               input.type = "file";
               globalThis.outcome = work => { globalThis.result = null; work().then(r => { result = r; }, e => { result = [e.name, e.message]; }); };
               undefined"#,
        );
        harness
    }

    fn eval(&mut self, script: &str) -> String {
        self.runner.eval(script).unwrap()
    }

    /// Chooses `path` in the dialog of the input.
    fn choose(&mut self, path: &str) {
        let wants_folder = path.is_empty();
        self.eval(&format!(
            "globalThis.result = null; input.webkitdirectory = {wants_folder}; input.value = '';
             input.onchange = () => {{ result = input.files.length; }}; input.click()"
        ));
        self.runner.run_ready().unwrap();
        let HostRequest::FileOpen { id, folder, .. } = self.host.try_recv().unwrap() else {
            panic!("open request");
        };
        assert_eq!(folder, wants_folder);
        let file = DiskFile::new(&self.folder.join(path)).unwrap();
        let value = HostValue::Files(Box::new([file.into()]));
        self.runner.host_reply(id, Ok(value)).unwrap();
        self.finish();
    }

    fn finish(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.runner.run_ready().unwrap();
            let value = self.eval("globalThis.result");
            if value != "null" {
                return value;
            }
            assert!(Instant::now() < deadline, "file test timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn outcome(&mut self, script: &str) -> String {
        self.eval(&format!("outcome(async () => {{ {script} }})"));
        self.finish()
    }
}

#[test]
fn a_chosen_folder_gives_files_that_are_read_later() {
    let mut page = Harness::new("folder");
    page.choose("");
    assert_eq!(
        page.outcome("return [...input.files].map(f => [f.webkitRelativePath, f.type, f.size])"),
        r#"[["files-folder/digits.txt","text/plain",10],["files-folder/sub/note.md","text/markdown",4]]"#
    );
    // Written after the choice, with the same size and time, so a read then would show.
    let path = page.folder.join("digits.txt");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "9876543210").unwrap();
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(modified).unwrap();
    assert_eq!(
        page.outcome(
            "return [await input.files[0].slice(1, 4).text(), await input.files[1].text()]"
        ),
        r#"["876","note"]"#
    );
}

#[test]
fn files_on_disk_go_through_clones_storage_and_object_urls() {
    let mut page = Harness::new("clone");
    page.choose("digits.txt");
    assert_eq!(
        page.outcome(
            r#"
            const [file] = input.files;
            const mixed = new Blob(["<", file.slice(2, 5), ">"], {type: "text/x"});
            const copy = structuredClone({file, mixed, again: file});
            const url = URL.createObjectURL(mixed);
            const response = await fetch(url);
            const stored = await new Promise((resolve, reject) => {
              const open = indexedDB.open("files");
              open.onupgradeneeded = () => open.result.createObjectStore("s");
              open.onsuccess = () => {
                const change = open.result.transaction("s", "readwrite");
                change.objectStore("s").put({file, mixed}, 1);
                change.onabort = () => reject(change.error);
                change.oncomplete = () => {
                  const get = open.result.transaction("s").objectStore("s").get(1);
                  get.onsuccess = () => resolve(get.result);
                };
              };
            });
            globalThis.stored = stored;
            return [copy.file === copy.again, copy.file instanceof File, copy.file.name, copy.file.size, await copy.file.text(),
              await copy.mixed.text(), response.headers.get("content-type"), response.headers.get("content-length"),
              await response.text(), stored.file.name, await stored.file.text(), await stored.mixed.text()];
            "#
        ),
        r#"[true,true,"digits.txt",10,"0123456789","<234>","text/x","5","<234>","digits.txt","0123456789","<234>"]"#
    );
    fs::remove_file(page.folder.join("digits.txt")).unwrap();
    assert_eq!(
        page.outcome(
            "const url = URL.createObjectURL(input.files[0]);
             const name = work => work.then(() => 'read', e => e.name);
             return [await stored.file.text(), await name(structuredClone(input.files[0]).text()), await name(fetch(url).then(r => r.text()))]"
        ),
        r#"["0123456789","NotFoundError","TypeError"]"#
    );
}

#[test]
fn a_changed_file_is_not_readable() {
    let mut page = Harness::new("changed");
    page.choose("digits.txt");
    fs::write(page.folder.join("digits.txt"), "other contents").unwrap();
    let read = "return await input.files[0].text()";
    assert!(
        page.outcome(read)
            .starts_with(r#"["NotReadableError","The requested file could not be read"#)
    );
}

#[test]
fn scripts_cannot_make_up_a_file() {
    let mut page = Harness::new("forged");
    page.choose("digits.txt");
    let forged = r#"
        const fake = Object.create(File.prototype);
        const errors = [];
        for (const work of [() => fake.size, () => fake.slice(0, 1), () => structuredClone({}).size.x]) {
          try { work(); errors.push("worked"); } catch (error) { errors.push(error.constructor.name); }
        }
        return [errors, Object.getOwnPropertySymbols(input.files[0]).length, Object.getOwnPropertyNames(input.files[0])];
    "#;
    assert_eq!(
        page.outcome(forged),
        r#"[["TypeError","TypeError","TypeError"],0,[]]"#
    );
}

#[test]
fn workers_read_the_files_that_a_page_sends() {
    let mut page = Harness::new("worker");
    page.choose("digits.txt");
    let script = r#"
        const code = "onmessage = async e => { postMessage([e.data.size, await e.data.slice(3).text(), e.data]) }";
        const worker = new Worker(URL.createObjectURL(new Blob([code])));
        const [size, text, back] = await new Promise((resolve, reject) => {
          worker.onmessage = e => resolve(e.data);
          worker.onerror = e => reject(new Error(e.message));
          worker.postMessage(input.files[0]);
        });
        worker.terminate();
        return [size, text, back.name, await back.text()];
    "#;
    assert_eq!(
        page.outcome(script),
        r#"[10,"3456789","digits.txt","0123456789"]"#
    );
}
