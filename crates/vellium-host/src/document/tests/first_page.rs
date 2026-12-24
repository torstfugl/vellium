// SPDX-License-Identifier: MIT

//! The time from opening a document to its first frame with content, without
//! a GPU: `tools/measure-first-page.mjs` builds the page and runs this.

use std::time::Duration;

use vellium_types::render::FrameRequest;

use super::*;
use crate::{
    native::RecordedWindow,
    pipeline::StartupReplay,
    services::{FileDialogQueue, MemoryClipboard},
};

/// A page that is still drawing its shell has fewer items.
const CONTENT: usize = 200;

/// Longer than any script runs before it asks for a frame. Counting
/// instructions with callgrind takes more.
fn quiet() -> Duration {
    let seconds = std::env::var("VELLIUM_FIRST_PAGE_QUIET").ok();
    Duration::from_secs_f64(seconds.map_or(1.5, |seconds| seconds.parse().unwrap()))
}

#[test]
#[ignore = "a measurement, run by tools/measure-first-page.mjs"]
fn first_page_cost() {
    let path = std::env::var_os("VELLIUM_FIRST_PAGE").expect("a pack in VELLIUM_FIRST_PAGE");
    initialize_v8();
    let start = Instant::now();
    let pack = Arc::new(open_pack(Path::new(&path)).unwrap());
    let viewport = Viewport {
        css: Size {
            width: 1440.0,
            height: 900.0,
        },
        device: [1440, 900],
        scale: 1.0,
        epoch: 1,
    };
    let (pipeline, mut render, _hits) = crate::pipeline::connect(StartupReplay::Disabled);
    let (tasks, document_tasks) = mpsc::channel();
    let (events, committed) = mpsc::channel();
    let demand_events = events.clone();
    let demand = FrameDemand::with_reason(move |reason| {
        if reason != FrameRequest::CaretBlink {
            let _ = demand_events.send(true);
        }
    });
    let shutdown = DocumentShutdown::default();
    tasks
        .send(DocumentTask::Media(desktop_media(None)))
        .unwrap();
    let control = DocumentControl {
        shutdown: shutdown.clone(),
        frame_demand: demand,
    };
    let wake = tasks.clone();
    let document = thread::Builder::new()
        .name("vellium-document".into())
        .spawn(move || {
            run_packed(
                pack,
                (document_tasks, wake),
                pipeline,
                HostRuntime {
                    #[cfg(target_os = "linux")]
                    menu_activate: None,
                    document: None,
                    test_control: false,
                    clipboard: ClipboardMode::Memory(MemoryClipboard::default()),
                    file_dialogs: FileDialogMode::Queued(FileDialogQueue::default()),
                    fullscreen: FullscreenMode::Recorded(Default::default()),
                    window: RecordedWindow::default().sink(),
                    native: None,
                    updater: None,
                    tap: None,
                    forced_layout: false,
                    inspector: None,
                },
                control,
                Instant::now,
                || {
                    let _ = events.send(false);
                },
            )
        })
        .unwrap();

    let quiet = quiet();
    let mut sequence = 0;
    let mut tick = || {
        sequence += 1;
        let now = Instant::now();
        let present_at = now + crate::clock::DEFAULT_REFRESH;
        tasks
            .send(DocumentTask::Frame(FrameTick {
                sequence,
                vsync: now,
                present_at,
                commit_deadline: present_at - Duration::from_micros(2500),
                viewport,
            }))
            .unwrap();
    };
    tick();
    let ms = |at: Instant| (at - start).as_secs_f64() * 1000.0;
    let (mut frames, mut wanted, mut busy) = (0, false, true);
    let (mut first, mut content) = (None, None);
    // Frames follow each other at once, so no time is spent waiting for a
    // display. The page is settled when it wants no more of them.
    let settled = loop {
        match committed.recv_timeout(quiet) {
            Ok(true) => wanted = true,
            Ok(false) => {
                busy = false;
                frames += 1;
                let now = Instant::now();
                first.get_or_insert(now);
                let items = render
                    .adopt_without_renderer(viewport)
                    .map_or(0, |frame| frame.frame.display_list.len());
                if items > CONTENT && content.is_none() {
                    content = Some((now, frames, items));
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if busy => continue,
            Err(_) => break Instant::now() - quiet,
        }
        if wanted && !busy {
            (wanted, busy) = (false, true);
            tick();
        }
    };
    if content.is_none() {
        shutdown.close();
        let _ = tasks.send(DocumentTask::Shutdown);
        document.join().unwrap().unwrap();
        panic!("the page showed no content in {frames} frames");
    }
    let (content, content_frame, items) = content.unwrap();
    println!(
        "first-page {{\"first\":{:.2},\"content\":{:.2},\"settled\":{:.2},\"contentFrame\":{content_frame},\"frames\":{frames},\"items\":{items}}}",
        ms(first.unwrap()),
        ms(content),
        ms(settled),
    );
    shutdown.close();
    let _ = tasks.send(DocumentTask::Shutdown);
    document.join().unwrap().unwrap();
}
