use super::*;

/// How long a test waits for draws on the task pool. A wait, not a
/// speed bound: generous, because debug-build 4096² draws take seconds
/// each on a loaded CI runner (the 5 s these waits had ran out there).
const WAIT_FOR_DRAWS: std::time::Duration = std::time::Duration::from_secs(120);

fn svg(width: u32, height: u32, body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{body}</svg>"#
    )
}

fn draw(source: &str) -> Result<Raster, SvgError> {
    rasterize(source.as_bytes(), 1.0, Limits::DEFAULT)
}

fn pixel(raster: &Raster, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * raster.width + x) * 4) as usize;
    let data = raster.image.data.as_ref().expect("CPU data kept");
    data[at..at + 4].try_into().unwrap()
}

/// What an inline `<svg>` needs before XML parses it (ADR 0038 §4).
#[test]
fn inline_text_gets_namespaces_and_the_cascade_color() {
    let red = Some([255, 0, 0, 255]);
    assert_eq!(
        prepare_inline("<svg width=\"8\"><rect/></svg>", red).unwrap(),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" color=\"rgba(255, 0, 0, 1)\" width=\"8\"><rect/></svg>"
    );
    // The author's namespace and color stay; nothing is added twice.
    assert_eq!(
        prepare_inline(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" color=\"blue\"/>",
            red
        )
        .unwrap(),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" color=\"blue\"/>"
    );
    // `xlink:` in the text needs its namespace declared.
    let with_xlink = prepare_inline("<svg><use xlink:href=\"#a\"/></svg>", None).unwrap();
    assert!(
        with_xlink.contains("xmlns:xlink=\"http://www.w3.org/1999/xlink\""),
        "{with_xlink}"
    );
    assert!(parse(with_xlink.as_bytes()).is_ok());
    // Only an `<svg` start tag.
    assert!(prepare_inline("<svgx>", red).is_none());
    assert!(prepare_inline("<p>", red).is_none());
    // Words inside quoted values aren't attributes (bug_0210: `color`
    // in a class turned `currentColor` off, `xmlns` dropped the
    // namespace), nor is a `>` inside one the tag's end.
    for tag in [
        "<svg class=\"icon color accent\" viewBox=\"0 0 1 1\">",
        "<svg aria-label='pick a color here' viewBox=\"0 0 1 1\">",
        "<svg class=\"x xmlns y\" viewBox=\"0 0 1 1\">",
        "<svg title=\"a > b color\" viewBox=\"0 0 1 1\">",
        // Unquoted: HTML, not XML (usvg refuses it either way).
        "<svg data-x=a viewBox=\"0 0 1 1\">",
    ] {
        let prepared = prepare_inline(&format!("{tag}</svg>"), red).unwrap();
        assert!(
            prepared.contains("xmlns=\"http://www.w3.org/2000/svg\""),
            "{prepared}"
        );
        assert!(
            prepared.contains("color=\"rgba(255, 0, 0, 1)\""),
            "{prepared}"
        );
        assert!(
            tag.contains("=a ") || parse(prepared.as_bytes()).is_ok(),
            "{prepared}"
        );
    }
    // Spelled any way HTML allows, the author's own still win.
    for tag in [
        "<svg color = \"blue\" xmlns='http://www.w3.org/2000/svg'>",
        "<svg\ncolor=blue\txmlns=\"http://www.w3.org/2000/svg\">",
    ] {
        let prepared = prepare_inline(&format!("{tag}</svg>"), red).unwrap();
        assert!(!prepared.contains("rgba"), "{prepared}");
        assert_eq!(prepared.matches("xmlns=").count(), 1, "{prepared}");
    }
    // An unterminated start tag isn't one.
    assert!(prepare_inline("<svg class=\"x>", red).is_none());
}

/// A document's reload cancels its draws in flight: a draw of the old
/// tree would land in the ready rasters under the same key, and the
/// span would show the old drawing until its size changed (bug_0212).
#[test]
fn a_reload_cancels_draws_in_flight() {
    let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<SvgDocument>()
        .init_resource::<InlineSvgs>()
        .init_resource::<SvgRasters>()
        .add_systems(Update, rasterize_svg_images);
    let tree = std::sync::Arc::new(parse(svg(8, 8, "").as_bytes()).unwrap());
    let mut documents = app.world_mut().resource_mut::<Assets<SvgDocument>>();
    let old = documents.add(SvgDocument { tree: tree.clone() });
    let other = documents.add(SvgDocument { tree });
    // Draws that never finish.
    let mut rasters = app.world_mut().resource_mut::<SvgRasters>();
    for document in [old.id(), other.id()] {
        let task = pool.spawn(async move {
            std::future::pending::<()>().await;
            Err("never".to_string())
        });
        rasters.drawing.insert((document, UVec2::new(16, 16)), task);
    }
    app.update();
    app.world_mut()
        .resource_mut::<Messages<AssetEvent<SvgDocument>>>()
        .write(AssetEvent::Modified { id: old.id() });
    app.update();
    let rasters = app.world().resource::<SvgRasters>();
    let drawing: Vec<_> = rasters.drawing.keys().map(|key| key.0).collect();
    assert_eq!(
        drawing,
        vec![other.id()],
        "the reloaded document's draw is gone"
    );
}

/// Inline images share a memory budget (`MAX_SVG_RASTER_BYTES`,
/// bug_0209): four 4096² documents (64 MiB each) fit, a fifth doesn't
/// and is remembered as over the budget; dropping an entry frees its
/// bytes, and the fifth fits then.
#[test]
fn inline_images_share_a_memory_budget() {
    bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<SvgDocument>()
        .init_resource::<InlineSvgs>()
        .add_systems(Update, finish_inline_svgs);
    let text = |i: u32| {
        prepare_inline(
            &format!("<svg width='4096' height='4096' data-i='{i}'/>"),
            None,
        )
        .unwrap()
    };
    let world = app.world_mut();
    let inline = world.resource::<InlineSvgs>();
    let images = world.resource::<Assets<Image>>();
    for i in 0..4 {
        assert!(inline.image(text(i), images).is_some(), "{i} fits");
    }
    assert!(inline.image(text(4), images).is_none(), "the fifth doesn't");
    assert_eq!(inline.inner.lock().unwrap().over_budget.len(), 1);
    assert_eq!(
        inline.bytes.load(std::sync::atomic::Ordering::SeqCst),
        MAX_SVG_RASTER_BYTES
    );
    // Drawn (on the task pool), then unshown for INLINE_KEEP_FRAMES:
    // the entries go, their bytes too.
    // A wait, not a speed bound: four 64 MiB debug-build draws took
    // more than the 5 s this allowed on a loaded CI runner.
    let deadline = std::time::Instant::now() + WAIT_FOR_DRAWS;
    while std::time::Instant::now() < deadline {
        app.update();
        let inline = app.world().resource::<InlineSvgs>();
        if inline.bytes.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let world = app.world_mut();
    let inline = world.resource::<InlineSvgs>();
    assert_eq!(inline.bytes.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(inline.inner.lock().unwrap().over_budget.is_empty());
    let images = world.resource::<Assets<Image>>();
    assert!(inline.image(text(4), images).is_some(), "retried, fits");
}

/// bug_0230 (review_0008 L08): what tiny-skia rasterizes beyond a
/// path's bounding box is in the estimate — every contour of a stroke
/// (each dash, each subpath) with its caps, and the rows every edge
/// walks. The review's documents, a tenth the size (still over the
/// budget; they drew for 10–139 s at full size), are refused, and
/// ordinary drawings stay far below it.
#[test]
fn overlapping_strokes_and_tall_edges_are_charged() {
    let estimate = |svg: &str| {
        let tree = parse(svg.as_bytes()).unwrap();
        let (w, h, _) = raster_size(&tree, 1.0, MAX_SVG_SIDE).unwrap();
        estimate_cost(&tree, w, h, u64::MAX / 2) as f64 / MAX_SVG_COST as f64
    };
    let doc = |side: u32, body: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='{side}' height='{side}'>{body}</svg>"
        )
    };
    let dashed = |cap: &str| {
        doc(
            512,
            &(0..4)
                .map(|i| {
                    format!(
                        "<path d='M0 {y} L50 {y}' stroke='black' stroke-width='40' \
                         stroke-linecap='{cap}' stroke-dasharray='0.0002 0.0003'/>",
                        y = 50 + i * 100
                    )
                })
                .collect::<String>(),
        )
    };
    let dots: String = (0..100_000)
        .map(|i| format!("M{} {} l0 0", i % 500, (i / 500) % 500))
        .collect();
    let zigzag: String = (0..100_000)
        .map(|i| format!("L{} {}", i as f64 / 25.0, if i % 2 == 0 { 4096 } else { 0 }))
        .collect();
    for (name, svg) in [
        ("round-capped dashes", dashed("round")),
        ("square-capped dashes", dashed("square")),
        (
            "round-capped dots",
            doc(
                512,
                &format!(
                    "<path d='{dots}' stroke='black' stroke-width='40' stroke-linecap='round'/>"
                ),
            ),
        ),
        (
            "tall edges",
            doc(4096, &format!("<path d='M0 0 {zigzag}'/>")),
        ),
    ] {
        assert!(estimate(&svg) > 1.0, "{name}: {}", estimate(&svg));
    }
    let icon = "<path d='M12 2 L15 9 L22 9 L16 14 L18 21 L12 17 L6 21 L8 14 L2 9 L9 9 Z' \
                fill='gold' stroke='black' stroke-width='1'/>";
    let curves: String = (0..2000)
        .map(|i| {
            format!(
                "<path d='M{x} {y} q 20 -30 40 0 t 40 0 t 40 0' fill='none' stroke='red' \
                 stroke-width='3' stroke-dasharray='6 4' stroke-linecap='round'/>",
                x = (i * 37) % 900,
                y = (i * 53) % 1000
            )
        })
        .collect();
    let chart: String = (0..20000)
        .map(|i| {
            format!(
                "L{} {}",
                i as f64 / 20.0,
                500.0 + 300.0 * (i as f64 / 30.0).sin()
            )
        })
        .collect();
    for (name, svg) in [
        (
            "an icon at 1024 px",
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='1024' height='1024' \
                 viewBox='0 0 24 24'>{icon}</svg>"
            ),
        ),
        ("2000 dashed curves", doc(1024, &curves)),
        (
            "a 20 000-point chart",
            doc(
                1024,
                &format!("<path d='M0 1000 {chart} L1000 1000 Z' fill='blue' stroke='black'/>"),
            ),
        ),
    ] {
        // The dashed curves are the costliest: ~62 ms in release, 25%.
        assert!(estimate(&svg) < 0.3, "{name}: {}", estimate(&svg));
    }
}

/// bug_0237: a text over [`INLINE_SYNC_BYTES`] reserves its bytes on
/// its task. Refused there for the budget, it's forgotten and
/// remembered as over the budget, as the build's own refusal is — the
/// imageless entry used to stay and show blank for good — and once an
/// entry frees its bytes, the next lookup draws it.
#[test]
fn a_task_refused_for_the_budget_is_retried() {
    bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<SvgDocument>()
        .init_resource::<InlineSvgs>()
        .add_systems(Update, finish_inline_svgs);
    let text = |i: u32| {
        prepare_inline(
            &format!("<svg width='4096' height='4096' data-i='{i}'/>"),
            None,
        )
        .unwrap()
    };
    let large = prepare_inline(
        &format!(
            "<svg width='64' height='64' data-pad='{}'/>",
            "x".repeat(INLINE_SYNC_BYTES)
        ),
        None,
    )
    .unwrap();
    let world = app.world_mut();
    let inline = world.resource::<InlineSvgs>();
    let images = world.resource::<Assets<Image>>();
    for i in 0..4 {
        assert!(inline.image(text(i), images).is_some(), "{i} fits");
    }
    // Accepted for now: its size is known only once its task parsed it.
    assert!(inline.image(large.clone(), images).is_some());
    let deadline = std::time::Instant::now() + WAIT_FOR_DRAWS;
    while std::time::Instant::now() < deadline {
        let finished = inline
            .inner
            .lock()
            .unwrap()
            .drawing
            .iter()
            .all(|(_, task)| task.is_finished());
        if finished {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    app.update();
    let world = app.world_mut();
    let inline = world.resource::<InlineSvgs>();
    {
        let inner = inline.inner.lock().unwrap();
        assert!(!inner.entries.contains_key(&large), "forgotten");
        assert_eq!(inner.over_budget.len(), 1, "remembered as over the budget");
    }
    let images = world.resource::<Assets<Image>>();
    assert!(
        inline.image(large.clone(), images).is_none(),
        "not retried yet"
    );
    // The four go unshown: their bytes free, and the large text draws.
    let deadline = std::time::Instant::now() + WAIT_FOR_DRAWS;
    while std::time::Instant::now() < deadline {
        app.update();
        let inline = app.world().resource::<InlineSvgs>();
        if inline.bytes.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            break;
        }
    }
    let world = app.world_mut();
    let inline = world.resource::<InlineSvgs>();
    let images = world.resource::<Assets<Image>>();
    assert!(inline.image(large, images).is_some(), "retried");
    assert!(inline.inner.lock().unwrap().over_budget.is_empty());
}

/// A refused inline document is remembered: the next build doesn't
/// convert it again (bug_0208: a 1.2 KB document refused by the cost
/// estimate took ~0.5 s per build, on the main thread). A document
/// whose conversion is costly converts on a task: the build gets a
/// handle without waiting.
#[test]
fn inline_refusals_are_remembered_and_costly_conversions_wait() {
    bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    let images = Assets::<Image>::default();
    let inline = InlineSvgs::default();
    // Refused by the cost estimate: a blur over a huge layer.
    let refused = prepare_inline(
        "<svg width='4096' height='4096'><filter id='f'><feTurbulence numOctaves='100'/>\
         </filter><rect width='4096' height='4096' filter='url(#f)'/></svg>",
        None,
    )
    .unwrap();
    assert!(inline.image(refused.clone(), &images).is_none());
    {
        let inner = inline.inner.lock().unwrap();
        assert_eq!(inner.refused.len(), 1, "remembered");
        assert!(inner.entries.is_empty());
    }
    assert!(inline.image(refused, &images).is_none());
    // A `<use>` fan-out: within the work budget, over the build's share.
    let fan_out = prepare_inline(
        &format!(
            "<svg width='8' height='8'><defs><g id='a'>{}</g><g id='b'>{}</g></defs>\
             <use href='#b'/></svg>",
            "<rect width='1' height='1'/>".repeat(40),
            "<use href='#a'/>".repeat(40),
        ),
        None,
    )
    .unwrap();
    let (_, intrinsic) = inline.image(fan_out, &images).expect("a handle");
    assert_eq!(intrinsic, None, "converted on the task");
    assert_eq!(inline.inner.lock().unwrap().drawing.len(), 1);
}

#[test]
fn intrinsic_size_comes_from_width_height_else_the_view_box() {
    let sized = draw(&svg(20, 10, "")).unwrap();
    assert_eq!((sized.width, sized.height), (20, 10));
    let view_box =
        draw(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 12"/>"#).unwrap();
    assert_eq!((view_box.width, view_box.height), (30, 12));
    // A fractional size rounds up: no edge pixel is lost.
    let fractional =
        draw(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10.2" height="3.5"/>"#).unwrap();
    assert_eq!((fractional.width, fractional.height), (11, 4));
}

#[test]
fn scale_multiplies_the_size_and_rejects_nonsense() {
    let source = svg(24, 12, "");
    let doubled = rasterize(source.as_bytes(), 2.0, Limits::DEFAULT).unwrap();
    assert_eq!((doubled.width, doubled.height), (48, 24));
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(
            matches!(
                rasterize(source.as_bytes(), scale, Limits::DEFAULT),
                Err(SvgError::Scale(_))
            ),
            "scale {scale}"
        );
    }
}

#[test]
fn oversized_documents_scale_down_to_the_side_limit() {
    // 100,000 px wide: the probe's process abort when drawn as asked.
    let raster = draw(&svg(
        100_000,
        50_000,
        "<rect width='100000' height='50000'/>",
    ))
    .unwrap();
    assert_eq!(
        (raster.width, raster.height),
        (MAX_SVG_SIDE, MAX_SVG_SIDE / 2)
    );
    assert!(raster.downscaled);
    let small = Limits {
        side: 64,
        ..Limits::DEFAULT
    };
    let raster = rasterize(svg(1000, 10, "").as_bytes(), 1.0, small).unwrap();
    assert_eq!((raster.width, raster.height), (64, 1));
}

#[test]
fn pixels_are_straight_alpha_srgb() {
    let raster = draw(&svg(
        2,
        1,
        "<rect width='1' height='1' fill='#ff8000'/>\
         <rect x='1' width='1' height='1' fill='#ff8000' fill-opacity='0.5'/>",
    ))
    .unwrap();
    assert_eq!(
        raster.image.texture_descriptor.format,
        wgpu_types::TextureFormat::Rgba8UnormSrgb
    );
    assert_eq!(pixel(&raster, 0, 0), [255, 128, 0, 255]);
    // Premultiplied would be [128, 64, 0, 128].
    let [r, g, b, a] = pixel(&raster, 1, 0);
    assert!((127..=129).contains(&a), "alpha {a}");
    assert_eq!((r, b), (255, 0));
    assert!((126..=129).contains(&g), "green {g}");
}

#[test]
fn image_hrefs_are_never_resolved() {
    // A real PNG on disk next to the test: absolute and relative paths
    // and a data URL would all be embedded by usvg's default resolver.
    let dir = std::env::temp_dir().join(format!("bevy_markup_svg_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("secret.png");
    let mut bytes = Vec::new();
    {
        let pixmap = tiny_skia::Pixmap::new(1, 1).unwrap();
        bytes.extend(pixmap.encode_png().unwrap());
    }
    std::fs::write(&png, &bytes).unwrap();
    let data_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
    let svg_data_url = "data:image/svg+xml;utf8,&lt;svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/&gt;";
    for href in [png.to_str().unwrap(), "secret.png", data_url, svg_data_url] {
        let source = svg(
            4,
            4,
            &format!(r#"<image width="4" height="4" href="{href}"/>"#),
        );
        // Outside the subset: refused before usvg runs.
        assert!(
            matches!(parse(source.as_bytes()), Err(SvgError::Unsupported(ref what)) if what == "<image>"),
            "{href}"
        );
        // And usvg with bevy_markup's options resolves nothing, should
        // an image ever get past the element check.
        let tree = usvg::Tree::from_str(&source, &options()).unwrap();
        assert!(
            tree.root().children().is_empty(),
            "{href}: resolved into {:?}",
            tree.root().children()
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn structural_bombs_fail_to_parse() {
    let mut laughs = String::from(r#"<!DOCTYPE svg [<!ENTITY l0 "lol">"#);
    for i in 1..10 {
        laughs += &format!(r#"<!ENTITY l{i} "{}">"#, format!("&l{};", i - 1).repeat(10));
    }
    laughs += "]>";
    laughs += &svg(10, 10, r#"<rect width="5" height="5" id="&l9;"/>"#);
    assert!(matches!(draw(&laughs), Err(SvgError::Parse(_))));

    let mut uses = String::from("<defs><g id='g0'><rect width='1' height='1'/></g>");
    for i in 1..=7 {
        uses += &format!(
            "<g id='g{i}'>{}</g>",
            format!("<use href='#g{}'/>", i - 1).repeat(10)
        );
    }
    uses += "</defs><use href='#g7'/>";
    // 10⁷ rects: refused by the work bound before usvg's own node
    // limit (a million) would see them.
    assert!(matches!(
        draw(&svg(100, 100, &uses)),
        Err(SvgError::TooLarge { .. })
    ));

    // Past usvg's own 1024 levels; the depth check refuses it first.
    let deep = "<g>".repeat(2000) + &"</g>".repeat(2000);
    assert!(matches!(
        draw(&svg(10, 10, &deep)),
        Err(SvgError::TooDeep { .. })
    ));
}

/// One construct of the probe's stack overflows (§6), `n` deep: `wrap`
/// turns the content so far into the next level, adding definitions to
/// `defs` where the construct is a reference.
#[derive(Clone, Copy, Debug)]
enum Level {
    Group,
    Svg,
    Use,
    /// A `<use>` of a `<symbol>` (a new viewport).
    Symbol,
    Clip,
    /// A clip path attached by a `style` declaration, not an attribute.
    StyleClip,
}

const LEVELS: [Level; 6] = [
    Level::Group,
    Level::Svg,
    Level::Use,
    Level::Symbol,
    Level::Clip,
    Level::StyleClip,
];

fn wrap(level: Level, k: usize, inner: String, defs: &mut String) -> String {
    match level {
        Level::Group => format!("<g>{inner}</g>"),
        Level::Svg => format!("<svg width='8' height='8'>{inner}</svg>"),
        Level::Use => {
            *defs += &format!("<g id='u{k}'>{inner}</g>");
            format!("<use href='#u{k}'/>")
        }
        Level::Symbol => {
            *defs += &format!("<symbol id='s{k}' viewBox='0 0 8 8'>{inner}</symbol>");
            format!("<use href='#s{k}' width='8' height='8'/>")
        }
        Level::Clip => {
            *defs += &format!("<clipPath id='c{k}'>{inner}</clipPath>");
            format!("<g clip-path='url(#c{k})'><rect width='8' height='8'/></g>")
        }
        Level::StyleClip => {
            *defs += &format!("<clipPath id='t{k}'>{inner}</clipPath>");
            format!("<g style='clip-path: url(#t{k})'><rect width='8' height='8'/></g>")
        }
    }
}

/// `levels` applied innermost first, as a document.
fn nest(levels: &[Level]) -> String {
    let mut defs = String::new();
    let mut inner = "<rect width='8' height='8' fill='red'/>".to_string();
    for (k, &level) in levels.iter().enumerate() {
        inner = wrap(level, k, inner, &mut defs);
    }
    svg(64, 64, &format!("<defs>{defs}</defs>{inner}"))
}

fn depth_of(source: &str) -> Result<u32, SvgError> {
    let document = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .unwrap();
    svg_bounds::bounds(&document, svg_bounds::MAX_REFERENCES).map(|bounds| bounds.depth)
}

/// The deepest stack of `pick(i)` levels the check accepts, and the
/// first it refuses.
fn deepest_accepted(pick: impl Fn(usize) -> Level) -> (Vec<Level>, String) {
    let mut levels = Vec::new();
    loop {
        levels.push(pick(levels.len()));
        let source = nest(&levels);
        if matches!(depth_of(&source), Ok(depth) if depth > svg_bounds::MAX_DEPTH) {
            assert!(
                matches!(parse(source.as_bytes()), Err(SvgError::TooDeep { .. })),
                "{levels:?}: past the limit but not refused"
            );
            levels.pop();
            return (levels.clone(), nest(&levels));
        }
    }
}

/// The check's soundness: for each construct that overflowed a 2 MB
/// stack in the probe, and for mixes of them, the deepest document the
/// check lets through parses, budgets and draws on a 2 MB thread (Bevy's
/// task-pool default), in this (debug) build. A miss aborts the test
/// process instead of failing it.
#[test]
fn accepted_depths_fit_a_two_megabyte_stack() {
    let mut cases: Vec<(String, Vec<Level>, String)> = Vec::new();
    for level in LEVELS {
        let (levels, source) = deepest_accepted(|_| level);
        cases.push((format!("{level:?}"), levels, source));
    }
    // Mixes: a fixed pseudo-random sequence per seed.
    for seed in 1..=24u64 {
        let pick = |i: usize| {
            let mut x = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add((i as u64).wrapping_mul(1442695040888963407));
            x ^= x >> 29;
            LEVELS[(x % LEVELS.len() as u64) as usize]
        };
        let (levels, source) = deepest_accepted(pick);
        cases.push((format!("mix {seed}"), levels, source));
    }
    for (name, levels, source) in cases {
        let depth = depth_of(&source).unwrap();
        let outcome = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                draw(&source)
                    .map(|raster| raster.cost)
                    .map_err(|err| err.to_string())
            })
            .unwrap()
            .join()
            .unwrap();
        // Drawn or refused by the budget/usvg: anything but a crash
        // (which aborts the process before this line). Each case is a
        // real chain at the limit, not an empty document.
        assert!(
            levels.len() > 1 && depth <= svg_bounds::MAX_DEPTH && depth > svg_bounds::MAX_DEPTH / 2,
            "{name}: {} levels, depth {depth}: {outcome:?}",
            levels.len()
        );
    }
}

/// A usvg or resvg panic becomes an error instead of unwinding into the
/// caller (for a redraw task: the app's main thread).
#[test]
fn a_renderer_panic_is_an_error() {
    let result: Result<(), SvgError> = guarded(|| panic!("attempt to add with overflow"));
    assert!(
        matches!(&result, Err(SvgError::Panicked(message)) if message.contains("overflow")),
        "{result:?}"
    );
    let result: Result<(), SvgError> = guarded(|| panic!("{}", String::from("owned")));
    assert!(matches!(&result, Err(SvgError::Panicked(message)) if message == "owned"));
}

#[test]
fn reference_cycles_are_refused() {
    let cyclic_use = svg(
        8,
        8,
        "<g id='a'><use href='#b'/></g><g id='b'><use href='#a'/></g>",
    );
    assert!(matches!(draw(&cyclic_use), Err(SvgError::ReferenceCycle)));
    let self_clip = svg(
        8,
        8,
        "<clipPath id='c'><rect width='8' height='8' clip-path='url(#c)'/></clipPath><rect width='8' height='8' clip-path='url(#c)'/>",
    );
    assert!(matches!(draw(&self_clip), Err(SvgError::ReferenceCycle)));
    // Through a `style` declaration naming a gradient its own content
    // inherits.
    let css = svg(
        8,
        8,
        "<linearGradient id='g'><rect style='fill: url(#g)' width='8' height='8'/></linearGradient><rect fill='url(#g)' width='8' height='8'/>",
    );
    assert!(matches!(draw(&css), Err(SvgError::ReferenceCycle)));
}

#[test]
fn references_are_found_in_every_spelling() {
    let depth = |body: &str| {
        depth_of(&svg(
            8,
            8,
            &format!("<defs><clipPath id='m'><g><g><g/></g></g></clipPath></defs>{body}"),
        ))
        .unwrap()
    };
    // svg(1+... ) → rect: 2 + 1; without a reference the clip's content
    // is only defs → mask → g → g → g = 2 + 1 + 1 + 3.
    let unreferenced = depth("<rect/>");
    for body in [
        "<rect clip-path='url(#m)'/>",
        "<rect clip-path=\"url( '#m' )\"/>",
        "<rect clip-path='URL(#m)'/>",
        "<rect style='clip-path: url(#m)'/>",
        "<rect clip-path='url(&#35;m)'/>",
        "<use href='#m'/>",
        "<use xlink:href='#m' xmlns:xlink='http://www.w3.org/1999/xlink'/>",
    ] {
        assert!(depth(body) > unreferenced, "{body}: no reference found");
    }
}

#[test]
fn markup_from_entities_counts_toward_the_depth() {
    // Each entity adds 60 levels; ten of them nest 540 deep from 4 KB, as
    // roxmltree (and so usvg) expands them.
    let mut dtd = String::from("<!DOCTYPE svg [<!ENTITY e0 \"<g/>\">");
    for i in 1..10 {
        dtd += &format!(
            "<!ENTITY e{i} \"{}&e{};{}\">",
            "<g>".repeat(60),
            i - 1,
            "</g>".repeat(60)
        );
    }
    dtd += "]>";
    let source = dtd + &svg(8, 8, "&e9;");
    assert!(source.len() < 5000);
    assert!(matches!(draw(&source), Err(SvgError::TooDeep { .. })));
}

#[test]
fn reference_fan_out_is_bounded() {
    // 20 nested groups naming 100 gradients each (a `style` within
    // `MAX_STYLE_BYTES`), inherited by 1000 shapes: 2·10⁶ inherited
    // entries.
    let defs: String = (0..2000)
        .map(|i| format!("<linearGradient id='g{i}'/>"))
        .collect();
    let mut content = "<rect/>".repeat(1000);
    for group in 0..20 {
        let names: String = (group * 100..(group + 1) * 100)
            .map(|i| format!("fill: url(#g{i});"))
            .collect();
        assert!(names.len() <= crate::svg_bounds::MAX_STYLE_BYTES);
        content = format!("<g style='{names}'>{content}</g>");
    }
    let source = svg(8, 8, &format!("<defs>{defs}</defs>{content}"));
    assert!(matches!(
        draw(&source),
        Err(SvgError::TooManyReferences { .. })
    ));
}

/// The depth and work bounds read `style` declarations with simplecss
/// and walk path data with svgtypes as usvg does, so both must use the same
/// copies. usvg keeps it
/// private (no type to check at compile time, unlike roxmltree, which
/// comes from usvg's re-export, and cssparser, ADR 0039), so the
/// lockfile is checked instead: one simplecss, the one usvg resolves.
/// Both ask for `0.2`, so Cargo resolves one copy for any app; a split
/// needs usvg to move to another simplecss, which arrives with a resvg
/// bump here, and fails this test: bump `simplecss` in `Cargo.toml`.
#[test]
fn usvg_and_the_depth_check_share_one_simplecss_roxmltree_and_svgtypes() {
    let lock = include_str!("../../Cargo.lock");
    for name in ["simplecss", "roxmltree", "svgtypes"] {
        let versions: Vec<&str> = lock
            .split("[[package]]")
            .filter(|package| package.contains(&format!("\nname = \"{name}\"\n")))
            .filter_map(|package| {
                package
                    .lines()
                    .find_map(|line| line.strip_prefix("version = "))
            })
            .collect();
        assert_eq!(versions.len(), 1, "{name}: {versions:?} in Cargo.lock");
    }
    // The usvg entry names it without a version: unambiguous.
    let usvg = lock
        .split("[[package]]")
        .find(|package| package.contains("\nname = \"usvg\"\n"))
        .expect("usvg in Cargo.lock");
    assert!(
        usvg.contains("\"simplecss\""),
        "usvg's dependencies: {usvg}"
    );
}

/// The probe's costly documents (§4), each a few KB and within the depth
/// limit, fail the budget instead of drawing for seconds.
#[test]
fn costly_documents_exceed_the_budget() {
    let nested = |open: &str, close: &str, n: usize, side: u32| {
        open.repeat(n) + &format!("<rect width='{side}' height='{side}'/>") + &close.repeat(n)
    };
    let mut clips = "<clipPath id='c0'><rect width='2048' height='2048'/></clipPath>".to_string();
    for i in 1..=30 {
        clips += &format!(
            "<clipPath id='c{i}' clip-path='url(#c{})'><rect width='2048' height='2048'/></clipPath>",
            i - 1
        );
    }
    clips += "<rect width='2048' height='2048' clip-path='url(#c30)'/>";
    let cases = [
        (
            "opacity nest",
            svg(1024, 1024, &nested("<g opacity='0.99'>", "</g>", 200, 1024)),
        ),
        ("clip nest", svg(2048, 2048, &clips)),
    ];
    for (name, source) in cases {
        match draw(&source) {
            Err(SvgError::TooExpensive { estimate, max }) => assert!(estimate > max, "{name}"),
            Err(err) => panic!("{name}: failed otherwise: {err}"),
            Ok(raster) => panic!("{name}: drew within budget (estimate {})", raster.cost),
        }
    }
}

/// Ordinary content stays far inside the budget.
#[test]
fn ordinary_documents_fit_the_budget() {
    let cases = [
        (
            "icon",
            svg(
                24,
                24,
                "<path d='M2 2 L22 2 L12 22 Z' fill='gold' stroke='black'/>",
            ),
        ),
        (
            "frame",
            svg(
                256,
                256,
                "<rect x='4' y='4' width='248' height='248' rx='16' fill='none' stroke='#843' stroke-width='8'/>",
            ),
        ),
        (
            "translucent clipped panel",
            svg(
                1024,
                1024,
                "<clipPath id='c'><rect width='1000' height='1000' rx='24'/></clipPath><g clip-path='url(#c)' opacity='0.9'><rect width='1024' height='1024' fill='#222'/></g>",
            ),
        ),
        (
            "full canvas",
            svg(
                MAX_SVG_SIDE,
                MAX_SVG_SIDE,
                "<linearGradient id='g'><stop offset='0' stop-color='red'/><stop offset='1' stop-color='blue'/></linearGradient><rect width='100%' height='100%' fill='url(#g)'/>",
            ),
        ),
    ];
    for (name, source) in cases {
        let raster = draw(&source).unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(
            raster.cost < MAX_SVG_COST / 2,
            "{name}: estimate {} of {MAX_SVG_COST}",
            raster.cost
        );
    }
}

/// A reference used twice by the next one doubles the work per level:
/// the bounds stop it instead of visiting 2^n nodes.
#[test]
fn multiplying_references_stop_the_walk() {
    let mut clips = "<clipPath id='c0'><rect width='1' height='1'/></clipPath>".to_string();
    // 30 levels: under the depth bound, 2³⁰ instances.
    for i in 1..=30 {
        clips += &format!(
            "<clipPath id='c{i}'><rect width='1' height='1' clip-path='url(#c{p})'/><rect width='1' height='1' clip-path='url(#c{p})'/></clipPath>",
            p = i - 1
        );
    }
    clips += "<rect width='1' height='1' clip-path='url(#c30)'/>";
    // Without the bound this test doesn't finish.
    assert!(
        matches!(
            draw(&svg(1, 1, &clips)),
            Err(SvgError::TooLarge { .. } | SvgError::TooExpensive { .. })
        ),
        "drew a 2^30 clip tree: {:?}",
        draw(&svg(1, 1, &clips)).map(|raster| raster.cost)
    );
}

fn too_large(source: &str) -> bool {
    matches!(parse(source.as_bytes()), Err(SvgError::TooLarge { work, max }) if work > max)
}

/// bug_0188: `<use>` copies multiply per level. The nightly fuzz run's
/// input (minimized): 10 `<use>` per level, 5 levels, 10⁵ rects from
/// under 1 KB — 0.7 s of release-build conversion before the render
/// budget could refuse it, under usvg's million-node limit.
#[test]
fn use_fan_out_is_refused_before_conversion() {
    // `levels` levels of ten `<use>`s each. usvg copies `<use>` content
    // wherever it is, `<defs>` included: every level counts.
    let fan_out = |levels: usize| {
        let mut uses = String::from("<defs><g id='g0'><rect width='1' height='1'/></g>");
        for i in 1..=levels {
            uses += &format!(
                "<g id='g{i}'>{}</g>",
                format!("<use href='#g{}'/>", i - 1).repeat(10)
            );
        }
        svg(64, 64, &format!("{uses}</defs><use href='#g{levels}'/>"))
    };
    let source = fan_out(5);
    assert!(source.len() < 2048);
    assert!(too_large(&source));
    // Three levels (10³ rects) convert.
    parse(fan_out(3).as_bytes()).unwrap();
}

/// bug_0190: kurbo splits an arc into more cubics the larger its
/// radius (`(11·r)^⅙` per turn), and svgtypes buffers them with a
/// quadratic drain: one 40-byte arc took 4 s, a larger one never
/// finished. Shapes take the same path through their radius.
#[test]
fn huge_arcs_are_refused() {
    for body in [
        "<path d='M0 0 A1e30 1e30 0 1 1 1e30 0'/>",
        "<path d='M0 0 a1e30 1e30 0 1 1 1e30 0'/>",
        "<path d='M0 0 A3e38 3e38 0 1 1 3e38 0'/>",
        // The radius scaled up to reach the endpoint (`rx` tiny).
        "<path d='M0 0 A1e-3 1 0 1 1 1e27 0'/>",
        "<circle r='3e38'/>",
        "<ellipse rx='1' ry='3e38'/>",
        "<rect width='1e38' height='1e38' rx='1e38'/>",
        // Lengths resolved through font sizes.
        "<g font-size='1e20'><g font-size='1e15em'><circle r='1e3em'/></g></g>",
        "<svg viewBox='0 0 1e38 1e38'><circle r='50%'/></svg>",
    ] {
        assert!(too_large(&svg(64, 64, body)), "{body}");
    }
    // Ordinary radii convert, `%` and `em` included.
    for body in [
        "<path d='M10 10 A20 20 0 1 1 30 30 a5 8 30 0 0 4 4 Z'/>",
        "<circle r='50%'/><ellipse rx='2em' ry='3em'/><rect width='40' height='40' rx='4mm'/>",
        "<svg viewBox='0 0 1e6 1e6'><circle r='40%'/></svg>",
    ] {
        parse(svg(64, 64, body).as_bytes()).unwrap();
    }
}

/// bug_0191: a pattern whose content inherits a `fill` naming the
/// pattern itself made usvg recurse until the stack overflowed (a
/// process abort, not a panic). Patterns are refused now, but the
/// inherited reference is still an edge of the reference graph: a
/// gradient whose content inherits it is a cycle too.
#[test]
fn inherited_self_references_are_refused() {
    for body in [
        "<g fill='url(#g)'><linearGradient id='g'><rect width='5' height='5'/></linearGradient><rect width='64' height='64'/></g>",
        "<g style='stroke: url(#g)'><defs><radialGradient id='g'><g><circle r='3'/></g></radialGradient></defs></g>",
    ] {
        assert!(
            matches!(
                parse(svg(64, 64, body).as_bytes()),
                Err(SvgError::ReferenceCycle)
            ),
            "{body}"
        );
    }
    // A gradient under a group filled with another converts.
    parse(
        svg(
            64,
            64,
            "<g fill='url(#g)'><linearGradient id='g'><stop offset='0'/></linearGradient><linearGradient id='h'><stop offset='1'/></linearGradient><rect width='64' height='64' fill='url(#h)'/></g>",
        )
        .as_bytes(),
    )
    .unwrap();
}

/// tiny-skia 0.12 panics, in release builds too, on paths far outside
/// its canvas (UPSTREAM U24, U27, U28): these all panicked before the
/// extent check and are refused by it now (the stroked ones, reaching
/// past [`MAX_STROKE_REACH`] in their own coordinates, before it).
#[test]
fn paths_far_outside_the_image_are_refused() {
    let far = |body: &str| {
        matches!(
            rasterize(svg(64, 64, body).as_bytes(), 1.0, Limits::DEFAULT),
            Err(SvgError::TooFarOut { .. } | SvgError::StrokeTooFar { .. })
        )
    };
    for body in [
        // U24: the anti-aliased row range wraps past 2²⁹.
        "<path d='M0 0 A1e9 1e9 0 1 1 1e9 0 A1e9 1e9 0 1 1 0 0'/>",
        "<path d='M603553400 -786566100 L-232962910 303603170 L554380750 -829689350 Z'/>",
        // U27: a cubic crossing the canvas at ~2·10⁶ px.
        "<path d='M594013.050 381118.560 C23.441 49.273 26.433 1484859.225 1774116.403 0.411 C1298853.611 -1384415.656 16.117 54.780 -1023737.272 -1796567.757 C61.380 -457240.839 35.599 63694.954 1712724.296 3.251' shape-rendering='crispEdges' stroke='red' stroke-width='3'/>",
        // A stroke's width counts, and so do transforms.
        "<path d='M0 0 L64 64' stroke='red' stroke-width='2e6'/>",
        "<g transform='scale(1e6)'><rect width='1' height='1'/></g>",
        // Clip paths are walked too.
        "<clipPath id='c'><path d='M0 0 L1e7 1e7 L0 1e7 Z'/></clipPath><rect width='64' height='64' clip-path='url(#c)'/>",
    ] {
        assert!(far(body), "{body}");
    }
    // The limit is in image pixels: a viewBox that scales the drawing
    // down lets user units grow, and shapes may pass the edge.
    draw(
        "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64' viewBox='0 0 1e7 1e7'><path d='M0 0 L1e7 0 L0 1e7 Z'/></svg>",
    )
    .unwrap();
    draw(&svg(
        64,
        64,
        "<rect x='-100000' y='-100000' width='200000' height='200000' fill='red'/><circle cx='32' cy='32' r='5000' stroke='blue' stroke-width='40'/>",
    ))
    .unwrap();
}

/// An anti-aliased stroke at most a device pixel wide is plotted pixel by
/// pixel along its length (tiny-skia's hairline), ~60 times a covered
/// pixel's cost: such a stroke is charged `HAIRLINE_COST` per pixel of
/// its length instead of a pixel-wide band (bug_0272: near-horizontal
/// lines a pixel wide drew at ~5× their estimate). A transform that thins
/// a stroke to a hairline counts; a wider stroke, or one drawn without
/// anti-aliasing (`crispEdges`), keeps the band.
#[test]
fn hairline_strokes_are_charged_per_pixel_of_length() {
    let estimate = |body: &str| {
        let tree = parse(svg(256, 256, body).as_bytes()).unwrap();
        estimate_cost(&tree, 256, 256, u64::MAX / 2)
    };
    let lines = |attributes: &str| {
        let d: String = (0..60)
            .map(|i| format!("M0 {} L256 {} ", 2 + i * 4, 3 + i * 4))
            .collect();
        format!("<path d='{d}' fill='none' stroke='black' {attributes}/>")
    };
    // 60 lines of ~256 px: at least their length at the hairline rate.
    let length = 60.0 * 256.0;
    for attributes in [
        "stroke-width='1'",
        "stroke-width='0.5'",
        "stroke-width='4' transform='scale(1 0.25)' vector-effect='none'",
    ] {
        let cost = estimate(&lines(attributes));
        assert!(
            cost as f64 >= length * HAIRLINE_COST,
            "{attributes}: {cost}"
        );
    }
    let hair = estimate(&lines("stroke-width='1'"));
    for attributes in [
        "stroke-width='1.5'",
        "stroke-width='3'",
        "stroke-width='1' shape-rendering='crispEdges'",
    ] {
        let cost = estimate(&lines(attributes));
        assert!(cost * 4 < hair, "{attributes}: {cost} vs hairline {hair}");
    }
}

/// tiny-skia cuts a dashed stroke into up to 10⁶ dashes per path and
/// strokes each (bug_0205: 16 lines of ~490 000 dashes drew for half a
/// second on an estimate under 1% of the budget). Each dash is charged,
/// so such a document is refused; ordinary dashes still draw.
#[test]
fn dashes_count_toward_the_cost() {
    let lines = |count: usize, dash: &str| {
        let body: String = (0..count)
            .map(|y| {
                format!(
                    "<path d='M0 {y} H4000' stroke='black' stroke-width='1' {dash}/>",
                    y = y * 6 + 2
                )
            })
            .collect();
        svg(4000, 100, &body)
    };
    let result = draw(&lines(16, "stroke-dasharray='0.0041'"));
    assert!(
        matches!(result, Err(SvgError::TooExpensive { .. })),
        "{:?}",
        result.err()
    );
    for document in [
        lines(16, ""),
        lines(16, "stroke-dasharray='4 2'"),
        // Past tiny-skia's dash limit: not dashed, not drawn, charged
        // the limit.
        lines(1, "stroke-dasharray='0.0001'"),
    ] {
        let result = draw(&document);
        assert!(result.is_ok(), "{:?}", result.err());
    }
    // Dashes in the path's own coordinates: a curve's length counts.
    let tree = parse(
        svg(
            64,
            64,
            "<path d='M0 0 C64 0 64 64 0 64' stroke='black' stroke-dasharray='1'/>",
        )
        .as_bytes(),
    )
    .unwrap();
    let usvg::Node::Path(path) = &tree.root().children()[0] else {
        panic!("a path")
    };
    let dashes = dash_count(path, path.stroke().unwrap()).unwrap();
    // The curve is ~112 long, its control polygon 192: one dash per 2.
    assert!((56..=96).contains(&dashes), "{dashes}");
}

/// Ordinary illustrations stay far inside the work budget: the bound
/// over-approximates, but not by enough to refuse real content.
#[test]
fn ordinary_documents_fit_the_work_budget() {
    let work = |body: &str| {
        let source = svg(512, 512, body);
        let document = roxmltree::Document::parse(&source).unwrap();
        svg_bounds::bounds(&document, svg_bounds::MAX_REFERENCES)
            .unwrap()
            .work
    };
    let gradient = "<linearGradient id='g'><stop offset='0' stop-color='red'/><stop offset='0.5' stop-color='gold'/><stop offset='1' stop-color='blue'/></linearGradient>";
    let arrow =
        "<marker id='a' markerWidth='6' markerHeight='6'><path d='M0 0 L6 3 L0 6 Z'/></marker>";
    let icon = "<symbol id='i' viewBox='0 0 24 24'><path d='M12 2 L22 12 L12 22 L2 12 Z'/><circle cx='12' cy='12' r='4'/></symbol>";
    let path: String = (0..200)
        .map(|i| format!(" L{} {}", i % 37, i % 53))
        .collect();
    let cases = [
        (
            "map",
            format!(
                "<defs>{gradient}</defs><g fill='url(#g)' stroke='#333'>{}</g>",
                format!("<path d='M0 0{path} Z'/>").repeat(200)
            ),
        ),
        (
            "diagram",
            format!(
                "<defs>{arrow}</defs><g marker-end='url(#a)' stroke='black'>{}</g>",
                "<line x1='0' y1='0' x2='100' y2='40'/><path d='M0 0 C20 40 60 40 80 0'/>"
                    .repeat(500)
            ),
        ),
        (
            "icons",
            format!(
                "<defs>{icon}</defs>{}",
                "<use href='#i' width='24' height='24'/>".repeat(2000)
            ),
        ),
        (
            "rounded",
            "<rect width='100%' height='100%' rx='2em'/><circle r='45%'/>".repeat(1000),
        ),
        (
            "labels",
            "<text x='4' y='12' font-size='10'>Sector seven gate</text>".repeat(2000),
        ),
        (
            // An editor's export: a class rule per style.
            "classes",
            format!(
                "<style>{}</style>{}",
                (0..200)
                    .map(|i| format!(".st{i}{{fill:#{:06x}}}", i * 1000))
                    .collect::<String>(),
                (0..5000)
                    .map(|i| format!("<rect class='st{}' width='4' height='4'/>", i % 200))
                    .collect::<String>()
            ),
        ),
    ];
    for (name, body) in cases {
        let work = work(&body);
        assert!(
            work < MAX_SVG_WORK / 4,
            "{name}: work {work} of {MAX_SVG_WORK}"
        );
    }
}

/// Generated hostile documents (ADR 0040/0042's guards, bug_0192–0198):
/// whatever the magnitudes, a document loads or is refused — never a
/// panic in usvg, resvg or tiny-skia. Test builds have overflow checks
/// on, so arithmetic overflow panics too.
/// ADR 0051: elements outside the icon subset, and the `filter`
/// property in any spelling, are refused before usvg runs; what the
/// subset allows (and other namespaces' elements) parses.
#[test]
fn everything_outside_the_subset_is_refused() {
    let refused = |body: &str| {
        matches!(
            parse(svg(16, 16, body).as_bytes()),
            Err(SvgError::Unsupported(_))
        )
    };
    for body in [
        "<filter id='f'><feGaussianBlur stdDeviation='1'/></filter>",
        "<feGaussianBlur stdDeviation='1'/>",
        "<mask id='m'><rect width='4' height='4'/></mask>",
        "<pattern id='p' width='4' height='4'/>",
        "<marker id='k'/>",
        "<text>hi</text>",
        "<g><tspan>hi</tspan></g>",
        "<style>rect { fill: red }</style>",
        "<image href='x.png' width='4' height='4'/>",
        "<foreignObject width='4' height='4'/>",
        "<switch><rect width='4' height='4'/></switch>",
        "<script>x</script>",
        "<rect width='4' height='4' filter='url(#f)'/>",
        "<g filter='blur(2px)'><rect width='4' height='4'/></g>",
        "<g style='opacity: 0.5; filter: drop-shadow(1px 1px 1px red)'/>",
    ] {
        assert!(refused(body), "{body}");
    }
    for body in [
        "<g filter='none' style='filter: none'><rect width='4' height='4'/></g>",
        "<title>t</title><desc>d</desc><metadata/>",
        "<a href='#x'><circle cx='8' cy='8' r='4'/></a>",
        "<defs><symbol id='s' viewBox='0 0 4 4'><path d='M0 0h4v4z'/></symbol></defs><use href='#s' width='8' height='8'/>",
        "<linearGradient id='g'><stop offset='0'/></linearGradient><ellipse rx='2' ry='3' fill='url(#g)'/>",
        "<clipPath id='c'><rect width='8' height='8'/></clipPath><polygon points='0,0 8,0 8,8' clip-path='url(#c)'/>",
        "<line x2='8' y2='8' stroke='red'/><polyline points='0,0 4,4 8,0' stroke='red' fill='none'/>",
    ] {
        parse(svg(16, 16, body).as_bytes()).unwrap_or_else(|err| panic!("{body}: {err}"));
    }
    // An editor's own namespace (usvg ignores it).
    parse(
        br#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="8" height="8"><inkscape:grid/><rect width="8" height="8"/></svg>"#,
    )
    .unwrap();
    // Except a `style` element: usvg reads style sheets by local name, in
    // any namespace, and in a document with no SVG root too.
    for source in [
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="http://example.org/x" width="8" height="8"><x:style>rect { fill: red }</x:style><rect width="8" height="8"/></svg>"#,
        r#"<svg xmlns="http://example.org/not-svg"><style>a { fill: red }</style></svg>"#,
    ] {
        assert!(
            matches!(parse(source.as_bytes()), Err(SvgError::Unsupported(what)) if what == "<style>"),
            "{source}"
        );
    }
}

/// The tree check refuses what the cost and extent models don't price,
/// had it got past the document check (here: converted directly).
#[test]
fn the_tree_check_refuses_what_the_models_dont_price() {
    for body in [
        "<filter id='f'><feOffset dx='1'/></filter><rect width='8' height='8' filter='url(#f)'/>",
        "<g style='filter: blur(1px)'><rect width='8' height='8'/></g>",
        "<mask id='m'><rect width='8' height='8' fill='white'/></mask><rect width='8' height='8' mask='url(#m)'/>",
        "<pattern id='p' width='4' height='4' patternUnits='userSpaceOnUse'><rect width='2' height='2'/></pattern><rect width='8' height='8' fill='url(#p)'/>",
        "<clipPath id='c'><rect width='8' height='8'/></clipPath><g clip-path='url(#c)'><g><mask id='m'><rect width='8' height='8' fill='white'/></mask><rect width='8' height='8' mask='url(#m)'/></g></g>",
    ] {
        let tree = usvg::Tree::from_str(&svg(16, 16, body), &options()).unwrap();
        assert!(
            matches!(check_tree(tree.root()), Err(SvgError::Unsupported(_))),
            "{body}"
        );
    }
    let tree = usvg::Tree::from_str(
        &svg(16, 16, "<g opacity='0.5'><rect width='8' height='8'/></g>"),
        &options(),
    )
    .unwrap();
    check_tree(tree.root()).unwrap();
}

/// A stroked path reaching past [`MAX_STROKE_REACH`] in its own
/// coordinates is refused, its stroke counted; the same coordinates
/// filled, or scaled down into reach by a transform, load.
#[test]
fn far_reaching_strokes_are_refused() {
    let far = "M 0 0 C 100000 0 100000 100000 0 100000";
    let refused = |body: &str| {
        matches!(
            parse(svg(16, 16, body).as_bytes()),
            Err(SvgError::StrokeTooFar { .. })
        )
    };
    assert!(refused(&format!(
        "<path d='{far}' fill='none' stroke='black'/>"
    )));
    // The stroke's width counts: inside by coordinates, out by the pad.
    assert!(refused(
        "<path d='M 0 0 L 60000 0' stroke='black' stroke-width='8000'/>"
    ));
    assert!(!refused(
        "<path d='M 0 0 L 60000 0' stroke='black' stroke-width='100'/>"
    ));
    // Not stroked: nothing outlines it.
    parse(svg(16, 16, &format!("<path d='{far}'/>")).as_bytes()).unwrap();
    // The same shape in reach, drawn as large by a transform.
    parse(
        svg(
            16,
            16,
            "<path d='M 0 0 C 10 0 10 10 0 10' transform='scale(10000)' \
             fill='none' stroke='black' stroke-width='0.1'/>",
        )
        .as_bytes(),
    )
    .unwrap();
    let message = parse(svg(16, 16, &format!("<path d='{far}' stroke='red'/>")).as_bytes())
        .unwrap_err()
        .to_string();
    assert!(message.contains("limit 65536"), "{message}");
}

/// Stroked paths inside an isolated group (opacity, clip path) are
/// charged for the outlines its layer's bounds are taken from: as
/// [`stroke_points`] per segment, and only there.
#[test]
fn isolated_strokes_are_charged_for_their_outlines() {
    let path = "<path d='M 0 0 C 4000 0 4000 4000 0 4000' fill='none' stroke='black'/>";
    let cost = |body: &str| {
        let tree = parse(svg(64, 64, body).as_bytes()).unwrap();
        estimate_cost(&tree, 64, 64, u64::MAX)
    };
    let plain = cost(&format!("<g>{path}</g>"));
    let isolated = cost(&format!("<g opacity='0.5'>{path}</g>"));
    let tree = parse(svg(64, 64, path).as_bytes()).unwrap();
    let usvg::Node::Path(node) = &tree.root().children()[0] else {
        panic!("a path");
    };
    let outline = (node.data().len() as f64
        * stroke_points(stroke_reach(node, node.stroke().unwrap()))
        * STROKE_POINT_COST as f64)
        .ceil() as u64;
    // The layer itself (64² × 5 per side at most) is charged too.
    assert!(
        isolated >= plain + outline,
        "{plain} + {outline} > {isolated}"
    );
    let unstroked = cost(&format!(
        "<g opacity='0.5'>{}</g>",
        path.replace(" stroke='black'", "")
    ));
    assert!(
        isolated >= unstroked + outline,
        "no stroke, no outline: {unstroked} + {outline} > {isolated}"
    );
    // A clip path isolates as well.
    let clipped = cost(&format!(
        "<clipPath id='c'><rect width='32' height='32'/></clipPath><g clip-path='url(#c)'>{path}</g>"
    ));
    assert!(
        clipped >= plain + outline,
        "{plain} + {outline} > {clipped}"
    );
}

mod properties {
    use super::*;
    use proptest::prelude::*;

    /// A number from 0 to past `f32::MAX`, either sign, sometimes tiny.
    fn magnitude() -> impl Strategy<Value = String> {
        // Mostly ordinary numbers, so documents reach resvg's drawing;
        // a huge one in about one number of nine.
        prop_oneof![
            1 => Just("0".to_owned()),
            7 => (1u32..10, -1i32..=3, any::<bool>())
                .prop_map(|(m, e, neg)| format!("{}{m}e{e}", if neg { "-" } else { "" })),
            1 => (1u32..10, 4i32..=40, any::<bool>())
                .prop_map(|(m, e, neg)| format!("{}{m}e{e}", if neg { "-" } else { "" })),
        ]
    }

    fn transform() -> impl Strategy<Value = String> {
        prop_oneof![
            2 => Just(String::new()),
            1 => magnitude().prop_map(|m| format!(" transform='scale({m})'")),
            1 => (magnitude(), magnitude())
                .prop_map(|(x, y)| format!(" transform='translate({x} {y})'")),
            1 => (magnitude(), magnitude(), magnitude())
                .prop_map(|(a, d, e)| format!(" transform='matrix({a} 0 0 {d} {e} 0)'")),
        ]
    }

    fn shape() -> impl Strategy<Value = String> {
        prop_oneof![
            (magnitude(), magnitude(), magnitude(), magnitude())
                .prop_map(|(x, y, w, h)| format!("<rect x='{x}' y='{y}' width='{w}' height='{h}'/>")),
            (magnitude(), magnitude(), magnitude())
                .prop_map(|(x, y, r)| format!("<circle cx='{x}' cy='{y}' r='{r}'/>")),
            (magnitude(), magnitude(), magnitude(), magnitude())
                .prop_map(|(a, b, c, d)| format!(
                    "<path d='M{a} {b} L{c} {d} A{a} {d} 0 0 1 {b} {c} Z' stroke='red' stroke-width='{d}'/>"
                )),
        ]
    }

    fn units() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec!["", "userSpaceOnUse", "objectBoundingBox"])
    }

    prop_compose! {
        fn document()(
            view_box in proptest::option::of((magnitude(), magnitude())),
            outer in transform(),
            inner in transform(),
            body in shape(),
            clip_units in units(),
            gradient_units in units(),
            region in (magnitude(), magnitude()),
            effect in 0u8..4,
        ) -> String {
            let units = |name: &str, value: &str| {
                if value.is_empty() { String::new() } else { format!(" {name}='{value}'") }
            };
            let defs = format!(
                "<clipPath id='c'{}><rect x='{}' width='{}' height='1'/></clipPath>\
                 <linearGradient id='g'{} x1='{}' x2='{}'>\
                 <stop offset='0' stop-color='red'/><stop offset='1' stop-color='blue'/>\
                 </linearGradient>",
                units("clipPathUnits", clip_units),
                region.0,
                region.1,
                units("gradientUnits", gradient_units),
                region.0,
                region.1,
            );
            let applied = match effect {
                0 => " clip-path='url(#c)'",
                1 => " fill='url(#g)'",
                2 => " opacity='0.5'",
                _ => "",
            };
            let view_box = view_box
                .map(|(w, h)| format!(" viewBox='0 0 {w} {h}'"))
                .unwrap_or_default();
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'{view_box}>\
                 <defs>{defs}</defs><g{outer}{applied}><g{inner}>{body}</g></g></svg>"
            )
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        #[test]
        fn hostile_magnitudes_never_panic(source in document()) {
            let result = rasterize(source.as_bytes(), 1.0, Limits::DEFAULT);
            prop_assert!(
                !matches!(result, Err(SvgError::Panicked(_))),
                "{source}\n{:?}",
                result.err()
            );
        }

    }
}

/// The parse budgets allow exactly their limit: the conversion work, the
/// deferral threshold and the reference depth.
#[test]
fn parse_budgets_are_inclusive() {
    let doc = svg(100, 50, "<rect width=\"10\" height=\"10\"/>");
    let document = roxmltree::Document::parse(&doc).unwrap();
    let work = svg_bounds::bounds(&document, svg_bounds::MAX_REFERENCES)
        .unwrap()
        .work;
    assert!(parse_within(doc.as_bytes(), work).is_ok());
    assert!(matches!(
        parse_within(doc.as_bytes(), work - 1),
        Err(SvgError::TooLarge { .. })
    ));
    assert!(matches!(
        parse_unguarded(doc.as_bytes(), u64::MAX, work),
        Ok(Some(_))
    ));
    assert!(matches!(
        parse_unguarded(doc.as_bytes(), u64::MAX, work - 1),
        Ok(None)
    ));
    // The root `<svg>` weighs 2, each group 1.
    let nested = |groups: usize| {
        svg(
            10,
            10,
            &format!("{}{}", "<g>".repeat(groups), "</g>".repeat(groups)),
        )
    };
    let deepest = (svg_bounds::MAX_DEPTH - 2) as usize;
    assert!(parse(nested(deepest).as_bytes()).is_ok());
    assert!(matches!(
        parse(nested(deepest + 1).as_bytes()),
        Err(SvgError::TooDeep { .. })
    ));
}

/// The draw budget allows exactly its estimate; a raster exactly at the
/// side limit isn't "downscaled".
#[test]
fn draw_budget_and_side_are_inclusive() {
    let doc = svg(100, 50, "<rect width=\"10\" height=\"10\"/>");
    let cost = estimate_cost(&parse(doc.as_bytes()).unwrap(), 100, 50, u64::MAX);
    let limits = |cost: u64| Limits {
        cost,
        ..Limits::DEFAULT
    };
    assert!(rasterize(doc.as_bytes(), 1.0, limits(cost)).is_ok());
    assert!(matches!(
        rasterize(doc.as_bytes(), 1.0, limits(cost - 1)),
        Err(SvgError::TooExpensive { .. })
    ));
    let tree = parse(svg(64, 32, "").as_bytes()).unwrap();
    assert_eq!(raster_size(&tree, 1.0, 64).unwrap(), (64, 32, false));
    assert_eq!(raster_size(&tree, 1.0, 32).unwrap(), (32, 16, true));
}

/// The cost model's canvas term (cleared, drawn, read back: twice its
/// area) and its layer clamp (a shape counts up to five times the canvas
/// on each side); the stroke point bound `128 + 12·√reach`.
#[test]
fn cost_model_terms() {
    let empty = parse(svg(100, 50, "").as_bytes()).unwrap();
    assert_eq!(
        estimate_cost(&empty, 100, 50, u64::MAX) - estimate_cost(&empty, 40, 30, u64::MAX),
        2 * (100 * 50 - 40 * 30)
    );
    let cost = |body: &str| {
        estimate_cost(
            &parse(svg(100, 50, body).as_bytes()).unwrap(),
            100,
            50,
            u64::MAX,
        )
    };
    assert!(
        cost("<rect width=\"400\" height=\"200\"/>") > cost("<rect width=\"200\" height=\"100\"/>")
    );
    assert_eq!(
        cost("<rect width=\"1000\" height=\"500\"/>"),
        cost("<rect width=\"9000\" height=\"5000\"/>")
    );
    assert_eq!(stroke_points(0.0), 128.0);
    assert_eq!(stroke_points(100.0), 248.0);
    assert_eq!(stroke_points(-5.0), 128.0);
}

/// A stroke's reach pads the extent check on every side.
#[test]
fn stroke_padding_counts_toward_the_extent() {
    let edge = MAX_SVG_EXTENT - 4.0;
    let canvas = tiny_skia::Transform::identity();
    for (x, y) in [(-edge, 0.0), (edge, 0.0), (0.0, -edge), (0.0, edge)] {
        let line = |stroke: &str| {
            // A short path moved out by a transform: its own coordinates
            // stay small (a far stroked path is refused at parse).
            let body =
                format!("<g transform=\"translate({x} {y})\"><path d=\"M0 0 L1 1\" {stroke}/></g>");
            parse(svg(10, 10, &body).as_bytes()).unwrap()
        };
        assert!(
            check_extent(&line("stroke=\"none\""), canvas).is_ok(),
            "{x},{y} unstroked"
        );
        assert!(
            check_extent(&line("stroke=\"red\" stroke-width=\"10\""), canvas).is_err(),
            "{x},{y} stroked"
        );
    }
}

/// Start-tag attribute names: quoted values (either quote, holding the
/// other quote or `>`) are skipped whole; a leading `=` is part of a name;
/// no `>` or an open quote reads nothing.
#[test]
fn start_tag_attribute_names() {
    assert_eq!(
        attribute_names(" =x a=\"q>'r\" b='s\"t' c=v d/>"),
        Some(vec!["=x", "a", "b", "c", "d"])
    );
    assert_eq!(attribute_names(" a = \"1\" b>"), Some(vec!["a", "b"]));
    assert_eq!(attribute_names(" a=\"open"), None);
    assert_eq!(attribute_names(" a b"), None);
}

/// Both loaders claim `.svg`; typed loads go by the extension.
#[test]
fn svg_loaders_and_paths() {
    assert_eq!(SvgLoader.extensions(), ["svg"]);
    assert_eq!(SvgDocumentLoader.extensions(), ["svg"]);
    assert!(is_svg_path(&bevy::asset::AssetPath::from("icons/a.svg")));
    assert!(is_svg_path(&bevy::asset::AssetPath::from("icons/a.SVG")));
    assert!(!is_svg_path(&bevy::asset::AssetPath::from("icons/a.png")));
}

/// The first path in a tree, depth first.
fn first_path(group: &usvg::Group) -> Option<&usvg::Path> {
    group.children().iter().find_map(|child| match child {
        usvg::Node::Path(path) => Some(path.as_ref()),
        usvg::Node::Group(group) => first_path(group),
        _ => None,
    })
}

fn cost_walk(scale: (f64, f64), max_side: (f64, f64), max: u64) -> CostWalk {
    CostWalk {
        total: 0,
        max,
        scale_x: scale.0,
        scale_y: scale.1,
        max_width: max_side.0,
        max_height: max_side.1,
    }
}

/// The cost walk's measures by hand: a path's control polygon in device
/// px (rows per edge, clamped to a layer's height, + 1; its length; its
/// subpaths), layer areas, the budget's edge, and a stroked dashed path's
/// whole charge.
#[test]
fn cost_walk_measures_by_hand() {
    let tree = parse(svg(100, 100, "<path d=\"M10 10 L30 10 L30 20 Z\"/>").as_bytes()).unwrap();
    let path = first_path(tree.root()).unwrap();
    // At 2 × 3: (20, 30) → (60, 30) → (60, 60) → back: rows 1 + 31 + 31,
    // length 40 + 30 + 50.
    let shape = cost_walk((2.0, 3.0), (1000.0, 1000.0), u64::MAX).measure(path);
    assert_eq!((shape.rows, shape.length, shape.subpaths), (63.0, 120.0, 1));
    let shape = cost_walk((2.0, 3.0), (1000.0, 20.0), u64::MAX).measure(path);
    assert_eq!(shape.rows, 1.0 + 21.0 + 21.0, "edges clamped to 20 rows");
    // An infinite length (finite rows) saturates both.
    let shape = cost_walk((f64::MAX / 10.0, 1.0), (1000.0, 1000.0), u64::MAX).measure(path);
    assert_eq!((shape.rows, shape.length), (f64::MAX, f64::MAX));

    let walk = cost_walk((2.0, 3.0), (1000.0, 1000.0), u64::MAX);
    assert_eq!(walk.area(10.0, 20.0), 20.0 * 60.0);
    let walk = cost_walk((2.0, 3.0), (30.0, 100.0), u64::MAX);
    assert_eq!(
        walk.area(0.1, 1000.0),
        1.0 * 100.0,
        "clamped to 1 and the layer"
    );

    let mut walk = cost_walk((1.0, 1.0), (10.0, 10.0), 10);
    assert!(walk.add(10).is_ok(), "the budget itself is within it");
    assert!(walk.add(1).is_err());
    let mut walk = cost_walk((1.0, 1.0), (10.0, 10.0), 10);
    assert!(walk.add(11).is_err());
    let mut walk = cost_walk((1.0, 1.0), (10.0, 10.0), 10);
    assert!(walk.check_depth(MAX_COST_DEPTH).is_ok());
    assert!(walk.check_depth(MAX_COST_DEPTH + 1).is_err());
    assert_eq!(walk.total, 11, "past the depth: over the budget");

    // A 10-unit line scaled 2× by its transform, drawn at 2×: 40 px long,
    // stroked 3 → 12 px wide, one dash (5 5 over 10 units). Node 64,
    // segments 24 each, the dash 32; the band 12 × (40 + 2 contours ×
    // (12 + 4)) = 864; its one row twice at `EDGE_ROW_COST`; the padded
    // bounds (miter 4: pad 6) (-6, -6)–(16, 6) → 44 × 24 → 88 × 48 px,
    // painted once.
    let tree = parse(
        svg(
            100,
            100,
            "<path d=\"M0 0 L10 0\" fill=\"none\" stroke=\"red\" stroke-width=\"3\" \
             stroke-dasharray=\"5 5\" transform=\"scale(2)\"/>",
        )
        .as_bytes(),
    )
    .unwrap();
    let path = first_path(tree.root()).unwrap();
    let mut walk = cost_walk((2.0, 2.0), (1000.0, 1000.0), u64::MAX);
    assert!(walk.path(path).is_ok());
    let segments = path.data().len() as u64;
    assert_eq!(walk.total, 64 + 24 * segments + 32 + 864 + 2 * 12 + 88 * 48);

    // Two dash pairs over a 4-unit interval: 10 units make 5 dashes.
    let tree = parse(
        svg(
            100,
            100,
            "<path d=\"M0 0 L10 0\" stroke=\"red\" stroke-dasharray=\"1 1 1 1\"/>",
        )
        .as_bytes(),
    )
    .unwrap();
    let path = first_path(tree.root()).unwrap();
    assert_eq!(dash_count(path, path.stroke().unwrap()), Some(5));

    // Layers clamp at 5× the canvas: a 100 × 50 canvas tells 400- from
    // 450-wide and 200- from 225-high shapes apart.
    let cost = |body: &str| {
        estimate_cost(
            &parse(svg(100, 50, body).as_bytes()).unwrap(),
            100,
            50,
            u64::MAX,
        )
    };
    assert!(
        cost("<rect width=\"400\" height=\"50\"/>") < cost("<rect width=\"450\" height=\"50\"/>")
    );
    assert!(
        cost("<rect width=\"50\" height=\"200\"/>") < cost("<rect width=\"50\" height=\"225\"/>")
    );
}

/// Every walk's depth bound sits at `MAX_COST_DEPTH`, each nesting level
/// (child groups, clip paths, a clip path's own clip path) one deeper:
/// the deepest level decides where the walk starts to refuse.
#[test]
fn the_walks_count_every_nesting_level() {
    let tree = |body: &str| parse(svg(10, 10, body).as_bytes()).unwrap();
    // The deepest start depth each walk accepts.
    let threshold = |ok: &dyn Fn(u32) -> bool| (0..=MAX_COST_DEPTH).rev().find(|&d| ok(d));
    let nested =
        tree("<g opacity=\"0.5\"><g opacity=\"0.5\"><rect width=\"1\" height=\"1\"/></g></g>");
    let clipped = tree(
        "<clipPath id=\"c\"><rect width=\"1\" height=\"1\"/></clipPath>\
         <rect width=\"2\" height=\"2\" clip-path=\"url(#c)\"/>",
    );
    let clipped_twice = tree(
        "<clipPath id=\"d\"><rect width=\"1\" height=\"1\"/></clipPath>\
         <clipPath id=\"c\" clip-path=\"url(#d)\"><rect width=\"1\" height=\"1\"/></clipPath>\
         <rect width=\"2\" height=\"2\" clip-path=\"url(#c)\"/>",
    );
    let identity = tiny_skia::Transform::identity();
    let extent = |tree: &usvg::Tree, depth: u32| {
        ExtentWalk { extent: 0.0 }
            .group(tree.root(), identity, depth)
            .is_ok()
    };
    let cost = |tree: &usvg::Tree, depth: u32| {
        cost_walk((1.0, 1.0), (50.0, 50.0), u64::MAX)
            .group(tree.root(), depth)
            .is_ok()
    };
    let strokes = |tree: &usvg::Tree, depth: u32| {
        cost_walk((1.0, 1.0), (50.0, 50.0), u64::MAX)
            .layer_strokes(tree.root(), false, depth)
            .is_ok()
    };
    // Root, then two groups.
    assert_eq!(threshold(&|d| extent(&nested, d)), Some(MAX_COST_DEPTH - 2));
    assert_eq!(threshold(&|d| cost(&nested, d)), Some(MAX_COST_DEPTH - 2));
    assert_eq!(
        threshold(&|d| strokes(&nested, d)),
        Some(MAX_COST_DEPTH - 2)
    );
    // Root, the clipped group, its clip path's root.
    assert_eq!(
        threshold(&|d| extent(&clipped, d)),
        Some(MAX_COST_DEPTH - 2)
    );
    assert_eq!(
        threshold(&|d| strokes(&clipped, d)),
        Some(MAX_COST_DEPTH - 2)
    );
    // The cost walk adds the clip itself: root, group, clip, its root.
    assert_eq!(threshold(&|d| cost(&clipped, d)), Some(MAX_COST_DEPTH - 3));
    // And one level more for the clip path's own clip path.
    assert_eq!(
        threshold(&|d| cost(&clipped_twice, d)),
        Some(MAX_COST_DEPTH - 4)
    );
}

/// The loader refuses a `style` attribute longer than `MAX_STYLE_BYTES`
/// before reading its declarations (the subset check is the first to read
/// them: the refusal wins over the `filter` it holds), and draws one at
/// the limit.
#[test]
fn long_style_attributes_are_refused_unread() {
    let max = crate::svg_bounds::MAX_STYLE_BYTES;
    let style =
        |len: usize, tail: &str| format!("fill:red;{}{tail}", " ".repeat(len - 9 - tail.len()));
    let shape = |style: String| {
        svg(
            8,
            8,
            &format!("<rect width='8' height='8' style='{style}'/>"),
        )
    };
    assert!(draw(&shape(style(max, ""))).is_ok());
    assert!(matches!(
        draw(&shape(style(max, "filter:blur(1)"))),
        Err(SvgError::Unsupported(_))
    ));
    match draw(&shape(style(max + 1, "filter:blur(1)"))) {
        Err(SvgError::StyleTooLong { len, max: limit }) => assert_eq!((len, limit), (max + 1, max)),
        other => panic!("{:?}", other.map(|raster| raster.cost)),
    }
}

/// The loader bounds what DTD entities can expand to before the XML parse:
/// an editor's URI entities load (and resolve), a document whose entities
/// could expand past `MAX_SVG_ENTITY_EXPANSION` fails at once.
#[test]
fn entity_expansion_is_bounded_before_parsing() {
    let editor = "<!DOCTYPE svg [<!ENTITY ns_svg \"http://www.w3.org/2000/svg\">]>\
                  <svg xmlns=\"&ns_svg;\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\"/></svg>";
    assert_eq!(entity_expansion_bound(editor), 256 * 26);
    assert!(draw(editor).is_ok());
    assert_eq!(entity_expansion_bound(&svg(8, 8, "")), 0);
    // 20 references of a 1 KB value: 20 × 256 × 1000 = 5.1 MB, over 4 MiB.
    let wide = format!(
        "<!DOCTYPE svg [<!ENTITY e \"{}\">]><svg xmlns='http://www.w3.org/2000/svg'><desc>{}</desc></svg>",
        "a".repeat(1000),
        "&e;".repeat(20)
    );
    let started = std::time::Instant::now();
    match draw(&wide) {
        Err(SvgError::EntityExpansion { bound, max }) => {
            assert_eq!((bound, max), (20 * 256 * 1000, MAX_SVG_ENTITY_EXPANSION));
        }
        other => panic!("{:?}", other.map(|raster| raster.cost)),
    }
    assert!(started.elapsed() < std::time::Duration::from_millis(50));
    // An unclosed value counts to the end of the text.
    assert!(entity_expansion_bound("<!ENTITY e \"abc & &") >= 2 * 256 * 5);
}

/// The XML parse takes a document at exactly the entity bound and refuses
/// one reference more; and it stops at `MAX_XML_NODES` nodes (roxmltree
/// has no limit of its own).
#[test]
fn xml_limits_allow_their_maximum() {
    // 16 references × 256 × a 1,024-byte value = 2²² bytes, the maximum.
    let entities = |references: usize| {
        format!(
            "<!DOCTYPE svg [<!ENTITY e \"{}\">]><svg xmlns='http://www.w3.org/2000/svg'><desc>{}</desc></svg>",
            "a".repeat(1024),
            "&e;".repeat(references)
        )
    };
    let at_limit = entities(16);
    assert_eq!(entity_expansion_bound(&at_limit), MAX_SVG_ENTITY_EXPANSION);
    assert!(parse_xml(&at_limit).is_ok());
    assert!(matches!(
        parse_xml(&entities(17)),
        Err(SvgError::EntityExpansion { .. })
    ));
    let groups = |n: usize| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg'>{}</svg>",
            "<g/>".repeat(n)
        )
    };
    assert!(parse_xml(&groups(1000)).is_ok());
    assert!(matches!(
        parse_xml(&groups(MAX_XML_NODES as usize)),
        Err(SvgError::Parse(_))
    ));
}

/// The entity bound's scan is linear: a text of declarations whose values
/// never open (no quote after them) scanned to its end once per
/// declaration (bug_0273: 8 KB of `<!ENTITY e [` took ~35 ms in the fuzz
/// build). N vs 4N declarations, best of three, at most 8× (16× before).
#[test]
fn entity_expansion_bound_stays_linear() {
    use std::time::{Duration, Instant};
    let text = |count: usize| format!("<!DOCTYPE svg [{}&", "<!ENTITY e184PE7g [".repeat(count));
    let best = |text: &str| -> Duration {
        (0..3)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(entity_expansion_bound(std::hint::black_box(text)));
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let (small, large) = (text(5_000), text(20_000));
    let (small_time, large_time) = (best(&small), best(&large));
    assert!(
        large_time < small_time * 8 + Duration::from_millis(2),
        "{small_time:?} for {} bytes, {large_time:?} for {}",
        small.len(),
        large.len()
    );
}

/// The linear scan computes the bound the per-declaration scan did: every
/// text of up to six pieces from declarations, both quotes, references and
/// plain text.
#[test]
fn entity_expansion_bound_matches_the_model() {
    fn model(text: &str) -> u64 {
        const DECLARATION: &str = "<!ENTITY";
        let mut longest = 0;
        let mut rest = text;
        while let Some(at) = rest.find(DECLARATION) {
            rest = &rest[at + DECLARATION.len()..];
            let length = match rest.find(['"', '\'']) {
                Some(open) => {
                    let quote = rest.as_bytes()[open] as char;
                    let value = &rest[open + 1..];
                    value.find(quote).unwrap_or(value.len())
                }
                None => rest.len(),
            };
            longest = longest.max(length);
        }
        let references = text.bytes().filter(|&b| b == b'&').count() as u64;
        references * 256 * longest as u64
    }
    const PIECES: [&str; 6] = ["<!ENTITY", "\"", "'", "&", "ab", "<!ENTITY x '"];
    let mut checked = 0;
    for length in 0..=6u32 {
        for mut index in 0..PIECES.len().pow(length) {
            let mut text = String::new();
            for _ in 0..length {
                text.push_str(PIECES[index % PIECES.len()]);
                index /= PIECES.len();
            }
            assert_eq!(entity_expansion_bound(&text), model(&text), "{text:?}");
            checked += 1;
        }
    }
    assert_eq!(checked, (0..=6).map(|n| 6usize.pow(n)).sum::<usize>());
}
