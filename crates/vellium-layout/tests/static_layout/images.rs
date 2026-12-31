// SPDX-License-Identifier: MIT
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::mpsc,
    time::{Duration, Instant},
};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Size,
    engine::{DecodedBatch, DocumentEngine, FrameInput},
    fragment::{BackgroundImage, FragmentContent, ImageSize, LengthPercentage},
    journal::{Opcode, Record},
    render::{FrameDemand, FrameTick, ResourceUpdate, Viewport, resource_channel},
};

use super::{BODY, Fixture, VIEWPORT, find};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32"><rect width="48" height="32" fill="red"/></svg>"#;
const DATA_SVG: &str =
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' height='12'/%3E";

fn record(op: Opcode, a: u32, b: u32, c: u32) -> Record {
    Record {
        op,
        flags: 0,
        a,
        b,
        c,
    }
}

fn flush(engine: &mut StaticDocument<'_>, records: &[Record], strings: &[&[u16]]) {
    engine
        .flush(DecodedBatch {
            records,
            strings,
            staged_bytes: &[],
        })
        .unwrap();
}

fn frame() -> FrameInput<'static> {
    let now = Instant::now();
    FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    }
}

fn frame_at(scale: f64) -> FrameInput<'static> {
    let mut input = frame();
    input.tick.viewport.scale = scale;
    input.tick.viewport.device = [
        (f64::from(VIEWPORT.width) * scale) as u32,
        (f64::from(VIEWPORT.height) * scale) as u32,
    ];
    input
}

#[test]
fn starts_allowlisted_requests_for_detached_images_and_uploads_on_attach() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://{address}/image.svg");
    let denied = format!("http://localhost:{}/denied.svg", address.port());
    let mut fixture = Fixture::new("");
    let detached = fixture.element(BODY, "img", &[("src", &url)]);
    fixture
        .journal
        .record(Opcode::Remove, 0, BODY, detached, 0)
        .unwrap();
    let blocked = fixture.element(
        BODY,
        "img",
        &[("src", &denied), ("width", "32"), ("height", "24")],
    );
    let manifest = serde_json::json!({"network": {"allow": [address.to_string()]}});
    let pack = fixture.pack_with_manifest(Some(manifest.to_string().as_bytes()));
    let (publisher, updates) = resource_channel();
    let (wake, wakes) = mpsc::channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "http://vellium.invalid/".parse().unwrap(), publisher)
            .unwrap()
            .with_image_frame_demand(FrameDemand::new(move || {
                let _ = wake.send(());
            }));

    std::thread::scope(|scope| {
        let response = scope.spawn(|| {
            let expires = Instant::now() + Duration::from_secs(4);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < expires, "no image request arrived");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            // On macOS/BSD, sockets accepted from a non-blocking listener inherit
            // O_NONBLOCK; switch back to blocking so read_line obeys the timeout
            // instead of failing immediately with WouldBlock (EAGAIN).
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = String::new();
            BufReader::new(&stream).read_line(&mut request).unwrap();
            assert_eq!(request, "GET /image.svg HTTP/1.1\r\n");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SVG}",
                SVG.len(),
            ).unwrap();
        });

        let input = frame();
        engine.update_layout(&input).unwrap();
        let events = engine.take_image_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].target, NodeId::from_raw(blocked));
        assert_eq!(events[0].id, 1);
        assert_eq!(events[0].natural_size, None);
        assert!(matches!(
            find(engine.snapshot().0, blocked).content,
            FragmentContent::Svg(_)
        ));

        wakes
            .recv_timeout(Duration::from_secs(4))
            .expect("image completion wakes the document");
        response.join().unwrap();
        engine.update_layout(&input).unwrap();
        let events = engine.take_image_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].target, NodeId::from_raw(detached));
        assert_eq!(events[0].id, 1);
        assert_eq!(events[0].natural_size, Some([48, 32]));
        assert!(
            !engine
                .snapshot()
                .0
                .nodes
                .values()
                .any(|node| node.owner.raw() == detached)
        );

        flush(
            &mut engine,
            &[record(Opcode::Insert, BODY, detached, 0)],
            &[],
        );
        engine.update_layout(&input).unwrap();
        let image = find(engine.snapshot().0, detached);
        assert_eq!(
            image.border_box.size,
            Size {
                width: 48.0,
                height: 32.0
            }
        );
        let FragmentContent::Image { key, .. } = image.content else {
            panic!("expected the decoded image");
        };
        let bitmap = updates
            .try_iter()
            .find_map(|message| match message.update {
                ResourceUpdate::PutImage {
                    key: candidate,
                    bitmap,
                } if candidate == key => Some(bitmap),
                _ => None,
            })
            .expect("the presented frame needs the image's bitmap");
        assert_eq!(bitmap.size, [48, 32]);
        assert_eq!(&bitmap.pixels[..4], &[255, 0, 0, 255]);
        assert!(engine.take_image_events().is_empty());
        assert!(listener.accept().is_err(), "the denied host was contacted");
    });
}

#[test]
fn counts_every_src_write_and_discards_superseded_completions() {
    let mut fixture = Fixture::new("");
    let img = fixture.element(BODY, "img", &[("src", DATA_SVG)]);
    let pack = fixture.pack();
    let (publisher, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "http://vellium.invalid/".parse().unwrap(), publisher)
            .unwrap();
    engine.update_layout(&frame()).unwrap();
    let initial = engine.take_image_events();
    assert_eq!(initial.len(), 1);
    assert_eq!(
        (initial[0].id, initial[0].natural_size),
        (1, Some([20, 12]))
    );

    let src: Vec<_> = "src".encode_utf16().collect();
    let good: Vec<_> = DATA_SVG.encode_utf16().collect();
    let bad: Vec<_> = "data:image/png,corrupt".encode_utf16().collect();
    flush(
        &mut engine,
        &[
            record(Opcode::DefineAtom, 1000, 0, 2),
            record(Opcode::SetAttr, img, 1000, 1),
            record(Opcode::RemoveAttr, img, 1000, 0),
            record(Opcode::SetAttr, img, 1000, 2),
        ],
        &[&src, &good, &bad],
    );
    let latest = engine.take_image_events();
    assert_eq!(latest.len(), 1);
    assert_eq!((latest[0].id, latest[0].natural_size), (4, None));
}

#[test]
fn resolves_blob_urls_for_image_elements_and_css_backgrounds() {
    use std::sync::Arc;
    use vellium_types::fragment::BackgroundImage;

    let mut fixture = Fixture::new(
        r#"#background { width: 48px; height: 32px; background-image: url("blob:https://example.test/photo") }"#,
    );
    let image = fixture.element(BODY, "img", &[("src", "blob:https://example.test/photo")]);
    let data = fixture.element(BODY, "img", &[("src", DATA_SVG)]);
    let background = fixture.element(BODY, "div", &[("id", "background")]);
    let pack = fixture.pack();
    let (publisher, updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), publisher)
            .unwrap()
            .with_blob_resolver(Arc::new(|url| {
                (url == "blob:https://example.test/photo")
                    .then(|| (Arc::from(SVG.as_bytes()), "image/svg+xml".into()))
            }));
    engine.update_layout(&frame()).unwrap();
    let sizes: std::collections::BTreeMap<_, _> = engine
        .take_image_events()
        .into_iter()
        .map(|event| (event.target.raw(), event.natural_size))
        .collect();
    assert_eq!(sizes[&image], Some([48, 32]));
    assert_eq!(sizes[&data], Some([20, 12]));
    let tree = engine.snapshot().0;
    let image_box = find(tree, image);
    let data_box = find(tree, data);
    assert_eq!(
        image_box.border_box.size,
        Size {
            width: 48.0,
            height: 32.0
        }
    );
    assert_eq!(
        data_box.border_box.size,
        Size {
            width: 20.0,
            height: 12.0
        }
    );
    let FragmentContent::Image { key, .. } = image_box.content else {
        panic!("expected decoded blob in image fragment");
    };
    assert_eq!(
        find(tree, background).style.box_paint.backgrounds[0].image,
        BackgroundImage::Image(key)
    );
    assert!(updates.try_iter().any(|update| matches!(update.update,
        ResourceUpdate::PutImage { key: uploaded, bitmap } if uploaded == key && bitmap.size == [48, 32]
    )));
}

#[test]
fn rechecks_cached_blob_urls_for_each_image_load() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const BLOB_URL: &str = "blob:https://example.test/photo";
    let mut fixture = Fixture::new("");
    let original = fixture.element(BODY, "img", &[("src", BLOB_URL)]);
    let cached = fixture.element(BODY, "img", &[]);
    let revoked = fixture.element(BODY, "img", &[("alt", "photo")]);
    let pack = fixture.pack();
    let (publisher, updates) = resource_channel();
    let live = Arc::new(AtomicBool::new(true));
    let mut engine =
        StaticDocument::from_pack(&pack, "https://example.test/".parse().unwrap(), publisher)
            .unwrap()
            .with_blob_resolver(Arc::new({
                let live = Arc::clone(&live);
                move |url| {
                    (url == BLOB_URL && live.load(Ordering::Relaxed))
                        .then(|| (Arc::from(SVG.as_bytes()), "image/svg+xml".into()))
                }
            }));
    let input = frame();
    engine.update_layout(&input).unwrap();
    assert_eq!(engine.take_image_events()[0].natural_size, Some([48, 32]));
    let FragmentContent::Image { key, .. } = find(engine.snapshot().0, original).content else {
        panic!("expected the initial blob image");
    };
    assert!(updates.try_iter().any(|message| matches!(message.update,
        ResourceUpdate::PutImage { key: uploaded, .. } if uploaded == key
    )));

    let name: Vec<_> = "src".encode_utf16().collect();
    let blob: Vec<_> = BLOB_URL.encode_utf16().collect();
    let data: Vec<_> = DATA_SVG.encode_utf16().collect();
    flush(
        &mut engine,
        &[
            record(Opcode::DefineAtom, 1000, 0, 2),
            record(Opcode::SetAttr, cached, 1000, 1),
        ],
        &[&name, &blob],
    );
    assert_eq!(engine.take_image_events()[0].natural_size, Some([48, 32]));

    live.store(false, Ordering::Relaxed);
    flush(
        &mut engine,
        &[record(Opcode::SetAttr, revoked, 1000, 0)],
        &[&blob],
    );
    let events = engine.take_image_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target, NodeId::from_raw(revoked));
    assert_eq!(events[0].natural_size, None);
    engine.update_layout(&input).unwrap();
    let tree = engine.snapshot().0;
    for owner in [original, cached] {
        assert!(matches!(
            find(tree, owner).content,
            FragmentContent::Image { key: retained, .. } if retained == key
        ));
    }
    assert!(matches!(
        find(tree, revoked).content,
        FragmentContent::Svg(_)
    ));
    assert!(
        !updates
            .try_iter()
            .any(|message| matches!(message.update, ResourceUpdate::PutImage { .. }))
    );

    flush(
        &mut engine,
        &[record(Opcode::SetAttr, revoked, 1000, 0)],
        &[&data],
    );
    assert_eq!(engine.take_image_events()[0].natural_size, Some([20, 12]));
    engine.update_layout(&input).unwrap();
    assert!(matches!(
        find(engine.snapshot().0, revoked).content,
        FragmentContent::Image { key: replacement, .. } if replacement != key
    ));
}

#[test]
fn drag_image_fallback_resolves_detached_img_and_canvas() {
    use vellium_types::{DocumentId, render::DragImageFallback};

    let mut fixture = Fixture::new("");
    let detached_img = fixture.element(BODY, "img", &[("src", DATA_SVG)]);
    let detached_canvas = fixture.element(BODY, "canvas", &[("width", "64"), ("height", "40")]);
    let detached_div = fixture.element(BODY, "div", &[]);
    for id in [detached_img, detached_canvas, detached_div] {
        fixture
            .journal
            .record(Opcode::Remove, 0, BODY, id, 0)
            .unwrap();
    }
    let pack = fixture.pack();
    let (sender, updates) = resource_channel();
    let mut engine = StaticDocument::from_pack(
        &pack,
        url::Url::parse("http://vellium.invalid/").unwrap(),
        sender,
    )
    .unwrap();
    let input = frame();
    engine.update_layout(&input).unwrap();

    // Wait briefly if data-URL decode completed synchronously or on worker.
    let deadline = Instant::now() + Duration::from_secs(2);
    let img_fallback = loop {
        engine.update_layout(&input).unwrap();
        if let Some(fallback) =
            engine.drag_image_fallback(DocumentId::ROOT.node(NodeId::from_raw(detached_img)))
        {
            break fallback;
        }
        assert!(
            Instant::now() < deadline,
            "detached img did not finish decoding"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let DragImageFallback::Image {
        document,
        key,
        size,
    } = img_fallback
    else {
        panic!("expected DragImageFallback::Image, got {img_fallback:?}");
    };
    assert_eq!(document, DocumentId::ROOT);
    assert_eq!(
        size,
        Size {
            width: 20.0,
            height: 12.0,
        }
    );
    assert!(
        updates
            .try_iter()
            .any(|msg| matches!(msg.update, ResourceUpdate::PutImage { key: k, .. } if k == key)),
        "drag_image_fallback must upload the decoded image resource"
    );

    assert_eq!(
        engine.drag_image_fallback(DocumentId::ROOT.node(NodeId::from_raw(detached_canvas))),
        Some(DragImageFallback::Canvas {
            id: DocumentId::ROOT.node(NodeId::from_raw(detached_canvas)),
            size: Size {
                width: 64.0,
                height: 40.0,
            },
        })
    );
    assert_eq!(
        engine.drag_image_fallback(DocumentId(99).node(NodeId::from_raw(detached_canvas))),
        None
    );
    assert_eq!(
        engine.drag_image_fallback(DocumentId::ROOT.node(NodeId::from_raw(detached_div))),
        None
    );
}

const IMAGE_SET_SMALL: &str =
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' height='12'/%3E";
const IMAGE_SET_LARGE: &str =
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='48' height='32'/%3E";

fn uploaded_background_size(
    updates: &mpsc::Receiver<vellium_types::render::ResourceMessage>,
    key: vellium_types::render::ImageKey,
) -> Option<[u32; 2]> {
    updates.try_iter().find_map(|message| match message.update {
        ResourceUpdate::PutImage {
            key: uploaded,
            bitmap,
        } if uploaded == key => Some(bitmap.size),
        _ => None,
    })
}

fn background_image(engine: &StaticDocument<'_>, owner: u32) -> Option<BackgroundImage> {
    find(engine.snapshot().0, owner)
        .style
        .box_paint
        .backgrounds
        .first()
        .map(|layer| layer.image.clone())
}

#[test]
fn an_svg_background_without_a_size_of_its_own_fits_its_box() {
    let svg = |attrs: &str| {
        format!("url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' {attrs}/%3E\")")
    };
    let whole = Some(LengthPercentage {
        px: 0.0,
        fraction: 1.0,
    });
    let auto = ImageSize::Explicit([None; 2]);
    for (attrs, declared, expected) in [
        ("viewBox='0 0 24 12'", "auto", ImageSize::Contain),
        ("viewBox='0 0 24 12'", "cover", ImageSize::Cover),
        ("", "auto", ImageSize::Explicit([whole; 2])),
        ("width='24' height='12'", "auto", auto),
        ("width='24' viewBox='0 0 24 12'", "auto", auto),
    ] {
        let mut fixture = Fixture::new("");
        let image = svg(attrs);
        let style = format!("background: {image} 0 0 / {declared}; mask: {image} 0 0 / {declared}");
        let owner = fixture.element(BODY, "div", &[("style", &style)]);
        let pack = fixture.pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        engine.update_layout(&frame()).unwrap();
        let style = &find(engine.snapshot().0, owner).style;
        assert_eq!(style.box_paint.backgrounds[0].size, expected, "{attrs}");
        let mask = style.properties.mask.as_ref().unwrap();
        assert_eq!(mask[0].image.as_ref().unwrap().size, expected, "{attrs}");
    }
}

#[test]
fn image_set_paints_the_candidate_chosen_for_the_device_pixel_ratio() {
    let css = format!(
        "#bg {{ width: 64px; height: 40px; background-image: image-set(url(\"{IMAGE_SET_SMALL}\") 1x, url(\"{IMAGE_SET_LARGE}\") type(\"image/svg+xml\") 2x); }}"
    );
    let mut fixture = Fixture::new(&css);
    let background = fixture.element(BODY, "div", &[("id", "bg")]);
    let pack = fixture.pack();
    let (publisher, updates) = resource_channel();
    let mut engine = StaticDocument::from_pack(
        &pack,
        url::Url::parse("https://example.test/").unwrap(),
        publisher,
    )
    .unwrap();

    engine.update_layout(&frame()).unwrap();
    let Some(BackgroundImage::Image(key)) = background_image(&engine, background) else {
        panic!("the 1x image-set candidate is painted");
    };
    assert_eq!(uploaded_background_size(&updates, key), Some([20, 12]));

    engine.update_layout(&frame_at(2.0)).unwrap();
    let Some(BackgroundImage::Image(key)) = background_image(&engine, background) else {
        panic!("the 2x image-set candidate is painted");
    };
    assert_eq!(uploaded_background_size(&updates, key), Some([48, 32]));
}

#[test]
fn image_set_accepts_avif_type_hints_and_skips_unsupported_ones() {
    let css = format!(
        "#avif {{ width: 32px; height: 24px; background-image: image-set(url(\"{IMAGE_SET_SMALL}\") type(\"image/avif\") 1x); }} \
         #unknown {{ width: 32px; height: 24px; background-image: image-set(url(\"{IMAGE_SET_SMALL}\") type(\"image/unknown\") 1x); }}"
    );
    let mut fixture = Fixture::new(&css);
    let avif = fixture.element(BODY, "div", &[("id", "avif")]);
    let unknown = fixture.element(BODY, "div", &[("id", "unknown")]);
    let pack = fixture.pack();
    let (publisher, _updates) = resource_channel();
    let mut engine = StaticDocument::from_pack(
        &pack,
        url::Url::parse("https://example.test/").unwrap(),
        publisher,
    )
    .unwrap();
    engine.update_layout(&frame()).unwrap();

    assert!(
        matches!(
            background_image(&engine, avif),
            Some(BackgroundImage::Image(_))
        ),
        "image/avif must survive image-set's supported-MIME filter"
    );
    assert_eq!(background_image(&engine, unknown), None);
}

#[test]
fn image_set_projects_a_gradient_candidate() {
    let mut fixture = Fixture::new(
        "#bg { width: 32px; height: 24px; background-image: image-set(linear-gradient(red, blue) 1x); }",
    );
    let background = fixture.element(BODY, "div", &[("id", "bg")]);
    let pack = fixture.pack();
    let (publisher, _updates) = resource_channel();
    let mut engine = StaticDocument::from_pack(
        &pack,
        url::Url::parse("https://example.test/").unwrap(),
        publisher,
    )
    .unwrap();
    engine.update_layout(&frame()).unwrap();

    assert!(matches!(
        background_image(&engine, background),
        Some(BackgroundImage::Gradient(_))
    ));
}

/// The sizes are Chromium's for a picture of 300 by 150.
#[test]
fn a_limit_on_one_side_of_a_picture_keeps_its_ratio() {
    const PICTURE: &str =
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='300' height='150'/%3E";
    for (around, css, width, height) in [
        ("", "max-width: 70px", 70.0, 35.0),
        ("", "max-height: 50px", 100.0, 50.0),
        ("", "min-width: 400px", 400.0, 200.0),
        ("", "min-height: 200px", 400.0, 200.0),
        ("", "max-width: 70px; max-height: 20px", 40.0, 20.0),
        ("", "max-width: 70px; max-height: 60px", 70.0, 35.0),
        ("", "min-width: 400px; min-height: 400px", 800.0, 400.0),
        ("", "max-width: 200px; min-height: 200px", 200.0, 200.0),
        ("", "min-width: 400px; max-height: 100px", 400.0, 100.0),
        ("", "min-width: 400px; max-width: 200px", 400.0, 200.0),
        ("", "width: 400px; max-width: 70px", 70.0, 35.0),
        ("", "height: 90px; max-width: 70px", 70.0, 90.0),
        ("", "max-width: 10%", 60.0, 30.0),
        (
            "",
            "max-width: 70px; padding: 5px; border: 1px solid",
            82.0,
            47.0,
        ),
        (
            "",
            "max-width: 70px; padding: 5px; box-sizing: border-box",
            70.0,
            40.0,
        ),
        ("width: 200px", "max-width: 100%", 200.0, 100.0),
        (
            "display: flex; align-items: start",
            "max-width: 70px",
            70.0,
            35.0,
        ),
        (
            "display: flex; align-items: start; width: 200px",
            "max-width: 100%",
            200.0,
            100.0,
        ),
        (
            "display: grid; place-items: start",
            "max-width: 70px",
            70.0,
            35.0,
        ),
        ("position: absolute", "max-width: 70px", 70.0, 35.0),
    ] {
        // One that scrolls has no more to scroll to than it shows.
        for scrolls in ["", "; overflow: auto"] {
            let mut fixture = Fixture::new(&format!(
                "body {{ margin: 0; width: 600px }} #a {{ {around} }}
                img, canvas {{ display: block; {css}{scrolls} }}"
            ));
            let around = fixture.element(BODY, "div", &[("id", "a")]);
            let image = fixture.element(around, "img", &[("src", PICTURE)]);
            let around = fixture.element(BODY, "div", &[("id", "a")]);
            let canvas = fixture.element(around, "canvas", &[]);
            let tree = super::layout(&fixture.pack());
            for id in [image, canvas] {
                let fragment = find(&tree, id);
                assert_eq!(fragment.border_box.size, Size { width, height }, "{css}");
                if let Some(scroll) = &fragment.scroll {
                    assert_eq!(scroll.content.size, scroll.scrollport.size, "{css}");
                }
            }
        }
    }
}

/// Serves the image to `requests` requests.
fn serve(listener: &TcpListener, requests: usize, mime: &str, bytes: &[u8]) {
    for _ in 0..requests {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        BufReader::new(&stream)
            .read_line(&mut String::new())
            .unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len(),
        )
        .unwrap();
        stream.write_all(bytes).unwrap();
    }
}

#[test]
fn sends_all_that_is_shown_again_for_a_new_device() {
    use std::{collections::BTreeMap, sync::Arc};
    use vellium_types::render::Bitmap;

    const BLOB_URL: &str = "blob:https://example.test/photo";
    // The bytes of an SVG image are kept, so only another kind is loaded again.
    const PNG: &[u8] = include_bytes!("../../../../tests/wpt/canvas/vendor/images/green.png");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut fixture = Fixture::new("#big { transform: scale(3); width: 90px }");
    for id in ["small", "big"] {
        let text = fixture.element(BODY, "div", &[("id", id)]);
        fixture.text(text, "Some words");
    }
    fixture.element(BODY, "img", &[("src", DATA_SVG)]);
    fixture.element(BODY, "img", &[("src", BLOB_URL)]);
    let url = format!("http://{address}/image.png");
    let remote = fixture.element(BODY, "img", &[("src", &url)]);
    let manifest = serde_json::json!({"network": {"allow": [address.to_string()]}});
    let pack = fixture.pack_with_manifest(Some(manifest.to_string().as_bytes()));
    let (publisher, updates) = resource_channel();
    let (wake, wakes) = mpsc::channel();
    let demand = FrameDemand::new(move || {
        let _ = wake.send(());
    });
    let asked = std::sync::atomic::AtomicBool::new(false);
    let mut engine =
        StaticDocument::from_pack(&pack, "http://vellium.invalid/".parse().unwrap(), publisher)
            .unwrap()
            // The page revokes the URL once the image is there.
            .with_blob_resolver(Arc::new(move |url| {
                (url == BLOB_URL && !asked.swap(true, std::sync::atomic::Ordering::Relaxed))
                    .then(|| (Arc::from(SVG.as_bytes()), "image/svg+xml".into()))
            }))
            .with_image_frame_demand(demand.clone());
    let input = frame();
    let key = |engine: &StaticDocument<'_>| match find(engine.snapshot().0, remote).content {
        FragmentContent::Image { key, .. } => key,
        _ => panic!("expected the decoded image"),
    };
    let bitmaps = |after_restart: bool| {
        let mut sent = BTreeMap::<String, Bitmap>::new();
        let mut restarts = 0;
        for message in updates.try_iter() {
            match message.update {
                ResourceUpdate::Restart => {
                    assert!(sent.is_empty(), "sent ahead of the restart");
                    restarts += 1;
                }
                ResourceUpdate::PutGlyph { key, bitmap, .. } => {
                    assert!(sent.insert(format!("{key:?}"), bitmap).is_none());
                }
                ResourceUpdate::PutImage { key, bitmap } => {
                    assert!(sent.insert(format!("{key:?}"), bitmap).is_none());
                }
                update => panic!("unexpected {update:?}"),
            }
        }
        assert_eq!(restarts, usize::from(after_restart));
        sent
    };

    std::thread::scope(|scope| {
        let server = scope.spawn(|| serve(&listener, 1, "image/png", PNG));
        engine.update_layout(&input).unwrap();
        wakes.recv_timeout(Duration::from_secs(4)).unwrap();
        engine.update_layout(&input).unwrap();
        engine.take_image_events();
        let old = key(&engine);
        let mut first = bitmaps(false);

        demand.begin_tick();
        assert!(engine.resend_resources().unwrap().is_empty());
        engine.update_layout(&input).unwrap();
        let mut second = bitmaps(true);
        let bitmap = first.remove(&format!("{old:?}")).unwrap();
        assert_eq!(bitmap.size, [100, 50]);
        // Until its request is answered.
        assert_eq!(second.remove(&format!("{old:?}")).unwrap().size, [1, 1]);
        assert!(first.len() > 10, "too little to tell: {}", first.len());
        assert_eq!(first, second);

        server.join().unwrap();
        let server = scope.spawn(|| serve(&listener, 1, "image/png", PNG));
        wakes.recv_timeout(Duration::from_secs(4)).unwrap();
        engine.update_layout(&input).unwrap();
        let new = key(&engine);
        assert_ne!(new, old);
        assert_eq!(
            bitmaps(false),
            BTreeMap::from([(format!("{new:?}"), bitmap)])
        );
        assert!(engine.take_image_events().is_empty(), "it loaded before");
        server.join().unwrap();
    });
}

/// The image updates of a document for each width of its viewport and device
/// scale.
fn image_updates(pack: &Pack) -> impl FnMut(f32, f64) -> Vec<String> {
    let (publisher, updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(pack, "https://app.test/".parse().unwrap(), publisher).unwrap();
    move |width: f32, scale: f64| {
        let mut input = frame();
        input.tick.viewport.css.width = width;
        input.tick.viewport.scale = scale;
        engine.update_layout(&input).unwrap();
        let updates = updates.try_iter().map(|message| match message.update {
            ResourceUpdate::PutImage { key, bitmap } => format!("{} {:?}", key.0, bitmap.size),
            ResourceUpdate::SizeImage { key, sized } => format!("{} as {}", key.0, sized.0),
            ResourceUpdate::Free { key } => format!("free {key:?}"),
            update => panic!("unexpected {update:?}"),
        });
        updates.collect::<Vec<_>>()
    }
}

#[test]
fn sends_an_svg_image_at_the_size_the_page_draws_it() {
    // 20 by 12 pixels, as the image is, in a viewport of 640.
    let mut fixture = Fixture::new("body { margin: 0 } img { width: 3.125vw; height: 12px }");
    fixture.element(BODY, "img", &[("src", DATA_SVG)]);
    fixture.element(BODY, "img", &[("src", DATA_SVG), ("style", "width: 10px")]);
    let pack = fixture.pack();
    let mut sent = image_updates(&pack);
    assert_eq!(sent(640.0, 1.0), ["1 [20, 12]"]);
    assert_eq!(sent(1280.0, 1.0), ["2 [40, 12]", "1 as 2"]);
    // A slightly smaller one is drawn from the one there is.
    assert!(sent(960.0, 1.0).is_empty());
    // All of them are drawn anew for another device scale.
    assert_eq!(
        sent(640.0, 2.0),
        ["3 [40, 24]", "1 as 3", "free Image(ImageKey(2))"]
    );
}

/// Ten images of 16 MB each, of which a page that shows none keeps four.
#[test]
fn images_that_the_page_no_longer_draws_go_when_they_are_many() {
    let mut fixture =
        Fixture::new("img { display: block } @media (min-width: 800px) { img { display: none } }");
    for color in 0..10 {
        let source = format!(
            "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='2000' height='1500'%3E%3Crect width='9' height='{color}'/%3E%3C/svg%3E"
        );
        fixture.element(BODY, "img", &[("src", &source)]);
    }
    let pack = fixture.pack();
    let mut sent = image_updates(&pack);
    assert_eq!(sent(640.0, 1.0).len(), 10);
    let mut freed: Vec<_> = sent(900.0, 1.0)
        .iter()
        .map(|update| {
            let key = update.strip_prefix("free Image(ImageKey(").unwrap();
            format!("{} [2000, 1500]", key.trim_end_matches(')'))
        })
        .collect();
    freed.sort();
    assert_eq!(freed.len(), 6, "{freed:?}");
    assert!(sent(910.0, 1.0).is_empty());
    let mut again = sent(640.0, 1.0);
    again.sort();
    assert_eq!(again, freed);
    assert!(sent(650.0, 1.0).is_empty());
}

/// Each width of the page has other glyphs, about half a megabyte of them.
#[test]
fn glyphs_of_sizes_that_no_text_has_any_more_go_when_they_are_many() {
    use std::collections::HashMap;
    use vellium_types::render::ResourceKey;
    let mut fixture = Fixture::new("body { margin: 0; font: 20vw 'Liberation Sans' }");
    let text = fixture.element(BODY, "p", &[]);
    fixture.text(text, "abcdefghijklm nopqrstuvwxyz");
    let pack = fixture.pack();
    let (publisher, updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), publisher).unwrap();
    let mut held = HashMap::new();
    let (mut most, mut all) = (0, 0);
    // The first widths come back.
    for width in (900..1080).chain(900..910) {
        let mut input = frame();
        input.tick.viewport.css.width = width as f32;
        engine.update_layout(&input).unwrap();
        for message in updates.try_iter() {
            match message.update {
                ResourceUpdate::PutGlyph { key, bitmap, .. } => {
                    all += bitmap.pixels.len();
                    assert!(held.insert(key, bitmap.pixels.len()).is_none());
                }
                ResourceUpdate::Free {
                    key: ResourceKey::Glyph(key),
                } => assert!(held.remove(&key).is_some()),
                _ => {}
            }
        }
        most = most.max(held.values().sum::<usize>());
        let (tree, mirror) = engine.snapshot();
        let frame = vellium_paint::build_frame(tree, mirror, Default::default(), 1.0).unwrap();
        let mut painted = 0;
        for item in frame.display_list.iter() {
            if let vellium_paint::Primitive::GlyphRun(run) = &item.primitive {
                for (key, _) in run.glyphs.iter() {
                    assert!(held.contains_key(key), "paint misses {key:?}");
                    painted += 1;
                }
            }
        }
        assert!(painted > 10);
    }
    assert!(all > 32 << 20, "too little to tell: {all}");
    assert!(most < 18 << 20, "{most} of {all}");
}

#[test]
fn sends_an_svg_image_at_the_size_a_transform_shows_it_at() {
    let mut fixture = Fixture::new(
        "body { margin: 0 } img, i { display: block; width: 20px; height: 12px }
         i { background: url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='12'/%3E\") 0 0 / 20px 12px; margin-top: -12px }
         div { transform-origin: 0 0 }
         .far { position: absolute; top: 9000px; width: 7px }
         @media (min-width: 700px) { div { transform: scale(2) } }
         @media (min-width: 800px) { div { transform: scale(8) } }
         @media (min-width: 900px) { div { transform: scale(5) } }
         @media (min-width: 1000px) { div { transform: scale(0.5) } }
         @media (min-width: 1100px) { div { transform: scale(4000) } }",
    );
    let zoomed = fixture.element(BODY, "div", &[]);
    fixture.element(zoomed, "img", &[("src", DATA_SVG)]);
    fixture.element(zoomed, "i", &[]);
    let far =
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='7' height='12'/%3E";
    fixture.element(zoomed, "img", &[("src", far), ("class", "far")]);
    let pack = fixture.pack();
    let mut sent = image_updates(&pack);
    // The images of `width`, some of which come in later frames.
    let mut sizes = |width: f32, count: usize| {
        let start = Instant::now();
        let mut sizes = Vec::new();
        while sizes.len() < count && start.elapsed() < Duration::from_secs(10) {
            let updates = sent(width, 1.0);
            let size = |update: &String| Some(update[update.find('[')?..].to_owned());
            sizes.extend(updates.iter().filter_map(size));
            std::thread::sleep(Duration::from_millis(5));
        }
        sizes.extend(sent(width, 1.0));
        sizes.sort();
        sizes
    };
    assert_eq!(
        sizes(640.0, 4),
        ["[10, 12]", "[20, 12]", "[20, 12]", "[7, 12]"]
    );
    // The image far from the screen keeps its size.
    assert_eq!(sizes(700.0, 2), ["[40, 24]", "[40, 24]"]);
    assert_eq!(sizes(800.0, 2), ["[160, 96]", "[160, 96]"]);
    assert!(sizes(900.0, 0).is_empty());
    assert_eq!(sizes(1000.0, 2), ["[20, 12]", "[20, 12]"]);
    // Both images together take no more than their share of the memory.
    let huge = sizes(1100.0, 2);
    assert_eq!(huge.len(), 2);
    for size in huge {
        let sides = size.trim_matches(['[', ']']).split(", ");
        let pixels: u64 = sides.map(|side| side.parse::<u64>().unwrap()).product();
        assert!((7_000_000..=8_500_000).contains(&pixels), "{size}");
    }
}
