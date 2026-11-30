//! The benchmark harness shared by the criterion (`pipeline`) and divan
//! (`pipeline-divan`) targets: the same synthetic documents, stylesheets
//! and headless app composition, so the two harnesses measure the same
//! thing and their numbers corroborate each other (ADR 0018/0019).

// One shared harness for two bench targets: some helpers serve only one
// of them (the interaction benches are divan-only), so the module allows
// dead code instead of per-target cfgs.
#![allow(dead_code)]

/// The SVG benches' documents and workloads (`svg`, `svg-divan`).
pub(crate) mod svg;

use bevy::asset::AssetMetaCheck;
use bevy::asset::uuid::Uuid;
use bevy::camera::{ComputedCameraValues, RenderTarget, RenderTargetInfo};
use bevy::image::{CompressedImageFormats, ImageLoader};
use bevy::prelude::*;
use bevy::text::DEFAULT_FONT_DATA;
use bevy::window::{PrimaryWindow, WindowEvent, WindowRef};
use bevy_markup::html::{HtmlUi, TemplateContext};
use bevy_markup::prelude::*;
use std::marker::PhantomData;
use std::sync::LazyLock;

/// The document sizes 0009's method used.
pub(crate) const SIZES: [usize; 2] = [120, 600];

/// Viewport for the headless layout (the test harness's size).
pub(crate) const VIEWPORT: UVec2 = UVec2::new(1280, 800);

/// The frame bench's stylesheet: a kitchen sink of the CSS subset's
/// mapping arms (fonts, grid, flex, `var()`/`calc()`, a transition,
/// positioning, a `border-image` frame over the `frame.png` fixture) — the
/// cascade exercises them on every re-collect.
pub(crate) const CSS: &str = r#"
html {
  color: #ffffff;
  font-family: Spectral;
  font-size: 16px;
  border-image: url("frame.png") 4 fill stretch;
  border-width: 4px;
  padding: 10px;
}
header { display: flex; flex-direction: row; gap: 8px; padding: var(--pad) }
header > .chip { background-color: #1a1a1a; flex-grow: 1 }
.grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 4px;
}
.grid > .cell { background-color: #101010; padding: 2px }
.counter {
  color: #000000;
  font-size: calc(var(--base) + 4px);
  transition: color 0.2s linear;
  position: relative;
  top: calc(var(--pad) * 2);
}
.counter.active { color: #ffffff }
p.row { margin: 2px 0 }
"#;

/// The markup prelude for the `frame` workloads: a kitchen-sink shell —
/// a flex header, a grid, and a counter whose class and color are
/// templated (per-frame change with a transition attached: the advance
/// system's active path).
pub(crate) const SHELL_PRELUDE: &str = r#"<header><span class="chip">a</span><span class="chip">b</span></header>
<div class="grid">{% for i in range(8) %}<span class="cell">cell {{ i }}</span>{% endfor %}</div>
<p class="counter {% if n % 2 == 1 %}active{% endif %}" style="color: rgb({{ n % 255 }}, 0, 0)">{{ n }}</p>
"#;

/// The markup for the `frame` workloads: the shell around N paragraphs.
/// `counter_only`: the paragraphs are static (the `changing` workload —
/// one templated value in the shell); otherwise every paragraph templates
/// the context (the `rebuilding` workload).
pub(crate) fn shell_template(elements: usize, counter_only: bool) -> String {
    let line = if counter_only {
        "item {{ i }} of the list"
    } else {
        "item {{ i }} of {{ n }}"
    };
    format!(
        r#"{prelude}{{% for i in range({elements}) %}}<p class="row">{line}</p>
{{% endfor %}}"#,
        prelude = SHELL_PRELUDE
    )
}

/// The `localized` workload's markup: every paragraph localized, args
/// changing per frame.
pub(crate) fn localized_template(elements: usize) -> String {
    format!(
        "{{% for i in range({elements}) %}}\
         <p class=\"row\" data-l10n-id=\"row\" data-l10n-args='{{\"i\": {{{{ i }}}}, \"n\": {{{{ n }}}}}}'>fallback</p>\n\
         {{% endfor %}}"
    )
}

/// First-class Fluent in `tpl` (ADR 0053): same N rows rendered directly via
/// `{{ t("row-n", i=i, n=n) }}` in the Render stage (interpolating `$n` so
/// every frame produces new translated HTML without per-row JSON
/// `data-l10n-args` parsing in Localize).
pub(crate) fn localized_tpl_template(elements: usize) -> String {
    format!(
        "{{% for i in range({elements}) %}}\
         <p class=\"row\">{{{{ t(\"row-n\", i=i, n=n) }}}}</p>\n\
         {{% endfor %}}"
    )
}

/// Componentized multi-template set (`extends` + `block` + `from … import` +
/// `macro`/`call`/`caller()` + `include`) for benchmarking compiled ADR 0053
/// rendering beyond plain loops.
pub(crate) fn compiled_macros(elements: usize) -> bevy_markup::tpl::TemplateSet {
    let mut set = bevy_markup::tpl::TemplateSet::new();
    set.add(
        "base.html",
        "<main>{% block header %}<h1>List</h1>{% endblock %}<section>{% block body %}{% endblock %}</section></main>",
    )
    .unwrap();
    set.add(
        "ui.html",
        "{% macro badge(kind) %}<span class=\"badge {{ kind }}\">{{ caller() }}</span>{% endmacro %}\
         {% macro row(i, n) %}<p class=\"row\">{% call badge(kind=\"info\") %}#{{ i }}{% endcall %} item {{ i }} of {{ n }}</p>{% endmacro %}",
    )
    .unwrap();
    set.add("footer.html", "<footer>total: {{ n }}</footer>")
        .unwrap();
    let page = format!(
        "{{% extends \"base.html\" %}}\
         {{% from \"ui.html\" import row %}}\
         {{% block body %}}\
         {{% for i in range({elements}) %}}{{{{ row(i=i, n=n) }}}}{{% endfor %}}\
         {{% include \"footer.html\" %}}\
         {{% endblock %}}"
    );
    set.add("page.html", &page).unwrap();
    set
}

/// Alternate theme stylesheet matching [`CSS`]'s selectors with different
/// values, for full-tree in-place restyle (`DefaultStylesheet` swap).
pub(crate) const CSS_ALT: &str = r#"
html {
  color: #e8eef5;
  font-family: Spectral;
  font-size: 17px;
  border-image: url("frame.png") 4 fill stretch;
  border-width: 6px;
  padding: 12px;
}
header { display: flex; flex-direction: row; gap: 12px; padding: calc(var(--pad) + 2px) }
header > .chip { background-color: #263240; flex-grow: 1 }
.grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 6px;
}
.grid > .cell { background-color: #182028; padding: 4px }
.counter {
  color: #ffd166;
  font-size: calc(var(--base) + 6px);
  transition: color 0.2s linear;
  position: relative;
  top: calc(var(--pad) * 2);
}
.counter.active { color: #06d6a0 }
p.row { margin: 3px 0; color: #cfd8e3 }
"#;

/// Realistic ~240-rule stylesheet exercising the breadth of ADR 0048's CSS
/// parser (colors, grids, flex, `calc()`, `var()`, borders/radii/shadows/
/// transforms/transitions, `:is()`/`:where()`/`:not()`, sibling combinators,
/// `:nth-child`, and `data-*` attribute selectors).
pub(crate) fn large_css() -> String {
    let mut css = String::from(
        r#"
:root { --bg: #0f172a; --fg: oklch(95% 0.02 250); --accent: color(display-p3 0.2 0.6 1.0); --gap: 8px; }
html { color: var(--fg); background-color: var(--bg); font-family: Spectral, sans-serif; font-size: 16px; padding: 12px 16px; }
.layout {
  display: grid;
  grid-template-columns: 240px repeat(3, minmax(120px, 1fr)) auto;
  grid-template-rows: auto 1fr auto;
  grid-template-areas: "nav head head head head" "nav main main main side" "nav foot foot foot foot";
  gap: 12px 16px;
}
.panel {
  display: flex; flex-direction: column; justify-content: space-between; align-items: stretch;
  border: 2px solid rgba(255, 255, 255, 0.15); border-radius: 8px 12px 8px 12px;
  box-shadow: 0 4px 12px hsla(220, 40%, 5%, 0.5);
  transition: background-color 180ms ease-out, border-color 180ms ease-out;
}
.badge:is(.ok, .warn, .err):not(:hover) { padding: 2px 6px; transform: translate(1px, -1px) scale(1.02); }
:where(.list, .table) > li:nth-child(2n+1) { background-color: lab(15% 2 -5 / 80%); }
li[data-kind^="item"] + li[data-state="active"] { color: hsl(45deg 90% 60%); }
li.pinned ~ li.normal { opacity: 0.85; }
"#,
    );
    for k in 0..80 {
        css.push_str(&format!(
            ".card-{k} {{ padding: {}px {}px; margin: {}px auto; background-color: #{:02x}{:02x}{:02x}; border-radius: {}px; }}\n\
             .card-{k} > .title:hover {{ color: rgb({}, {}, {}); font-size: calc(14px + {}px); }}\n\
             .grid-{k} {{ display: grid; grid-template-columns: repeat({}, minmax(0, 1fr)); gap: {}px; }}\n",
            4 + k % 8,
            8 + k % 12,
            k % 6,
            (k * 3) & 0xff,
            (k * 5 + 40) & 0xff,
            (k * 7 + 80) & 0xff,
            2 + k % 10,
            (k * 9) & 0xff,
            (k * 4 + 100) & 0xff,
            220 - (k % 80),
            k % 5,
            2 + k % 4,
            2 + k % 8,
        ));
    }
    css
}

/// The `markdown` workload's template: a `.md` document (the Markdown
/// loader by extension) whose Fluent values are Markdown too.
pub(crate) fn markdown_template(elements: usize) -> String {
    format!(
        "{{% for i in range({elements}) %}}\
         ## Section {{{{ i }}}}\n\
         A *markdown* paragraph with `code`, some **emphasis** and a data-l10n-id line:\n\
         <p class=\"row\" data-l10n-id=\"row\" data-l10n-args='{{\"i\": {{{{ i }}}}, \"n\": {{{{ n }}}}}}'>fallback</p>\n\n\
         {{% endfor %}}"
    )
}

/// The locale manifest + messages for the localized and markdown
/// workloads; `markdown` opts the values into Markdown conversion.
pub(crate) fn locale_files(markdown: bool) -> Vec<(String, String)> {
    let markdown_line = if markdown {
        "\n    markdown: true,"
    } else {
        ""
    };
    let rows = (0..600)
        .map(|_| {
            format!(
                "row-n = Item {{ $i }} of **{{ $n }}** things.\nrow = Item {{ $i }} of the list.\n"
            )
        })
        .collect::<Vec<_>>()
        .concat();
    vec![
        (
            "locales/en-US/main.ftl.ron".into(),
            format!("(\n    locale: \"en-US\",\n    resources: [\"ui.ftl\"],{markdown_line}\n)\n"),
        ),
        ("locales/en-US/ui.ftl".into(), rows),
    ]
}

/// The context: the one value the workloads change.
pub(crate) fn context(n: i64) -> TemplateContext {
    TemplateContext::new().with("n", &n)
}

/// `source` compiled as `page.html` (autoescaped, as the loader does).
pub(crate) fn compiled(source: &str) -> bevy_markup::tpl::TemplateSet {
    let mut set = bevy_markup::tpl::TemplateSet::new();
    set.add("page.html", source).unwrap();
    set
}

/// One render of a compiled `page.html` with `limits`.
pub(crate) fn render(
    set: &bevy_markup::tpl::TemplateSet,
    context: &TemplateContext,
    limits: bevy_markup::tpl::RenderLimits,
) -> String {
    set.render("page.html", &context.0, None, limits, true)
        .unwrap()
}

/// Compile and render at once (the old Tera `one_off`).
pub(crate) fn one_off(source: &str, context: &TemplateContext) -> String {
    render(
        &compiled(source),
        context,
        bevy_markup::tpl::RenderLimits::default(),
    )
}

/// The rendered HTML for the parse benchmarks.
pub(crate) fn rendered(source: &str) -> String {
    one_off(source, &context(0))
}

/// Fake font ids, served from Bevy's embedded font (the test harness's
/// trick): the cascade resolves families and weights against them, and
/// text measurement has real glyphs.
pub(crate) fn font(id: u128) -> Handle<Font> {
    Handle::Uuid(Uuid::from_u128(id), PhantomData)
}

pub(crate) static SPECTRAL: LazyLock<[Handle<Font>; 4]> =
    LazyLock::new(|| [font(1), font(2), font(3), font(4)]);

/// The frame bench's fixture frame image (the tests' 32×24 PNG), for the
/// `border-image`.
pub(crate) static FRAME_PNG: &[u8] = include_bytes!("../../tests/fixtures/frame.png");

/// A headless app over a temp asset root with `files`, laid out against a
/// fixed-size camera — the `tests/common` layout composition, without
/// schedule shuffling (a bench wants a pinned order) or the build
/// counters. Returns the app and the `HtmlUi` root.
pub(crate) fn bench_app(files: &[(&str, &str)]) -> (App, Entity) {
    bench_app_loading(files, "page.html")
}

/// [`bench_app`](Self), loading `template` as the UI's template (the
/// Markdown workload's is a `.md` file).
pub(crate) fn bench_app_loading(files: &[(&str, &str)], template: &str) -> (App, Entity) {
    let template = template.to_owned();
    let dir = std::env::temp_dir().join(format!(
        "bevy_markup-bench-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("frame.png"), FRAME_PNG).unwrap();
    for (path, contents) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            file_path: dir.to_string_lossy().into_owned(),
            meta_check: AssetMetaCheck::Never,
            ..default()
        },
        ImagePlugin::default(),
        BevyMarkupPlugin,
        // The layout harness's composition: `UiPlugin` lays roots out
        // against their camera's hand-set target size; its picking and
        // focus systems need the input, window, picking and texture-atlas
        // resources.
        bevy::input::InputPlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            exit_condition: bevy::window::ExitCondition::DontExit,
            ..default()
        },
        bevy::text::TextPlugin::default(),
        bevy::ui::UiPlugin::default(),
        bevy::picking::DefaultPickingPlugins,
        bevy::image::TextureAtlasPlugin,
    ));
    // bevy_render normally registers the image loader.
    app.register_asset_loader(ImageLoader::new(CompressedImageFormats::empty()));
    // The CSS's `font-family: Spectral` resolves to the fake faces, served
    // from the embedded font (real glyphs for measurement).
    let mut fonts = app.world_mut().resource_mut::<Assets<Font>>();
    for handle in SPECTRAL.iter() {
        fonts
            .insert(handle.id(), Font::from_bytes(DEFAULT_FONT_DATA.to_vec()))
            .expect("fresh id");
    }
    drop(fonts);
    app.world_mut().resource_mut::<FontFamilies>().insert(
        "Spectral",
        FontFaces::new(SPECTRAL[0].clone())
            .with_bold(SPECTRAL[1].clone())
            .with_italic(SPECTRAL[2].clone())
            .with_bold_italic(SPECTRAL[3].clone()),
    );

    app.world_mut().spawn((
        Camera2d,
        Camera {
            computed: ComputedCameraValues {
                target_info: Some(RenderTargetInfo {
                    physical_size: VIEWPORT,
                    scale_factor: 1.0,
                }),
                ..default()
            },
            ..default()
        },
        RenderTarget::None { size: VIEWPORT },
        bevy::ui::IsDefaultUiCamera,
    ));

    // Spawn the UI; run to a steady state (the assets load and the first
    // build lands; a few frames past it for the layout to settle).
    let server = app.world().resource::<AssetServer>();
    let template = server.load(&template);
    let sheet = server.load("style.css");
    let locale = server.load("locales/en-US/main.ftl.ron");
    let root = app
        .world_mut()
        .spawn((
            HtmlUi::new(template),
            HtmlStylesheet(sheet),
            TemplateContext::new()
                .with("n", &0)
                .with("--pad", "8px")
                .with("--base", "12px"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                ..default()
            },
        ))
        .id();
    app.world_mut().resource_mut::<ActiveLocale>().set(locale);
    for _ in 0..60 {
        app.update();
    }
    (app, root)
}

/// The context mutation the frame workloads do per iteration.
pub(crate) fn set_n(app: &mut App, root: Entity, n: i64) {
    app.world_mut()
        .get_mut::<TemplateContext>(root)
        .unwrap()
        .insert("n", &n);
}

/// Owned (String, String) pairs as borrowed (path, contents).
pub(crate) fn borrowed(files: &[(String, String)]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|(path, contents)| (path.as_str(), contents.as_str()))
        .collect()
}

/// The `selectors` workload's stylesheet (ADR 0034's trial): every kind
/// of selector the cascade supports — descendant and child combinators,
/// `+`/`~` next to the subject, the structural pseudo-classes, `data-*`
/// attribute tests, `:not()`, `:hover`, `:focus-within` — plus 40
/// near-miss rules per card class, so most rules fail part-way the way a
/// large real sheet's do. Only the grammar both matchers support.
pub(crate) fn selector_css() -> String {
    let mut css = String::from(
        r#"
html { color: #ffffff; font-size: 16px; padding: 4px }
.list > li:nth-child(odd) { background-color: #111111 }
.list > li:nth-child(3n+1) .label { color: #ff0000 }
.list li:first-child, .list li:last-child { padding: 2px }
.list li:nth-of-type(2n) > span.value { color: #00ff00 }
li[data-kind="a"] .label { color: #0000ff }
li[data-kind] + li .value { color: #eeeeee }
li.done ~ li.todo { margin: 1px 0 }
section.card p:not(.muted) { color: #dddddd }
section.card > header + p { font-size: 18px }
.card .list li:not(:hover) .label { color: #cccccc }
.card li:hover > .value { color: #ffff00 }
main section:nth-child(even) .list > li:last-of-type { padding: 4px }
span:empty { padding: 1px }
li:focus-within { background-color: #222222 }
"#,
    );
    for k in 0..40 {
        css.push_str(&format!(
            ".card.c{k} .list > li:nth-child({}) .label {{ color: #{:02x}0000 }}
             .card.c{k} li.todo + li[data-kind=\"b\"] > .value {{ padding: {}px }}\n",
            k % 5 + 1,
            k * 6,
            k % 4
        ));
    }
    css
}

/// The `selectors` workload's markup: cards of ten-item lists (~43
/// elements per card, `size / 40` cards), every value templated, so each
/// frame re-collects the whole document and runs the cascade per element.
pub(crate) fn selectors_template(size: usize) -> String {
    let cards = (size / 40).max(1);
    format!(
        r#"<main>{{% for s in range({cards}) %}}<section class="card c{{{{ s % 40 }}}}"><header>Card {{{{ s }}}}</header><p class="{{% if s % 3 == 0 %}}muted{{% endif %}}">{{{{ n }}}}</p><ul class="list">{{% for i in range(10) %}}<li class="{{% if i < 3 %}}done{{% else %}}todo{{% endif %}}" data-kind="{{% if i % 2 == 0 %}}a{{% else %}}b{{% endif %}}"><span class="label">L{{{{ i }}}}</span><span class="value">{{{{ n + i }}}}</span><span></span></li>{{% endfor %}}</ul></section>{{% endfor %}}</main>"#
    )
}

/// `selectors-deep`: 24 nested `div`s per repeat (classes cycling
/// `l0`…`l5`) over a templated leaf, so every frame re-collects ~25
/// elements per repeat with ancestor chains up to 25 long.
pub(crate) fn deep_template(size: usize) -> String {
    let repeats = (size / 25).max(1);
    let open: String = (0..24)
        .map(|k| format!("<div class=\"l{}\">", k % 6))
        .collect();
    let close = "</div>".repeat(24);
    format!(
        "<main>{{% for s in range({repeats}) %}}{open}<span class=\"leaf\">{{{{ n + s }}}}</span>{close}{{% endfor %}}</main>"
    )
}

/// `selectors-deep`'s sheet: long descendant chains, most of them
/// near-misses that fail at the leftmost compound, after walking the whole
/// chain (the backtracking the matcher bounds).
pub(crate) fn deep_css() -> String {
    let mut css = String::from(
        "html { color: #ffffff; font-size: 16px }
.l0 .l1 .l2 span.leaf { color: #ff0000 }
main .l2 > .l3 .leaf { padding: 1px }
.l0 .l0 .l0 .l0 .l0 .leaf { color: #00ff00 }
.l5 .l4 .l3 .l2 .l1 .l0 span { padding: 2px }
div > div > div > div > .leaf { margin: 1px 0 }\n",
    );
    for k in 0..60 {
        css.push_str(&format!(
            ".l{} .l{} .l{} .l{} .miss{k} {{ color: #0000{:02x} }}\n.nope{k} .l{} span.leaf {{ padding: {}px }}\n",
            k % 6,
            (k + 1) % 6,
            (k + 3) % 6,
            (k + 5) % 6,
            k * 4,
            k % 6,
            k % 4
        ));
    }
    css
}

/// `selectors-siblings`: lists of 60 items with interleaved `p`s, every
/// item templated (sibling lists, positions, `~` scans).
pub(crate) fn siblings_template(size: usize) -> String {
    let lists = (size / 72).max(1);
    format!(
        "<main>{{% for s in range({lists}) %}}<ul class=\"list\">{{% for i in range(60) %}}<li class=\"{{% if i % 7 == 0 %}}mark{{% endif %}}\" data-n=\"{{{{ i }}}}\">{{{{ n + i }}}}</li>{{% if i % 5 == 0 %}}<p>x</p>{{% endif %}}{{% endfor %}}</ul>{{% endfor %}}</main>"
    )
}

/// `selectors-siblings`' sheet: `+`/`~` next to the subject, the
/// positional pseudo-classes, attribute prefixes; near-miss `~` rules.
pub(crate) fn siblings_css() -> String {
    let mut css = String::from(
        "html { color: #ffffff; font-size: 16px }
li.mark ~ li { color: #ff0000 }
li.mark + li { padding: 1px }
p ~ li:nth-of-type(3n) { color: #00ff00 }
li:nth-last-child(-n+5) { margin: 1px 0 }
li:first-of-type, li:last-of-type { padding: 2px }
p + li:nth-child(odd) { color: #0000ff }
li[data-n^=\"1\"] { color: #eeeeee }
li[data-n$=\"9\"] + p { padding: 3px }
ul > li:not(.mark):nth-child(4n+2) { color: #cccccc }\n",
    );
    for k in 0..40 {
        css.push_str(&format!(
            "li.mark{k} ~ li {{ color: #{:02x}0000 }}\nli[data-n=\"{}\"] + li.mark {{ padding: {}px }}\n",
            k * 6,
            k + 100,
            k % 4
        ));
    }
    css
}

/// `selectors-functional`'s sheet over the `selectors` cards: `:is()`,
/// `:where()` and `:not()` with lists and (within the budget of 64)
/// combinators inside.
pub(crate) fn functional_css() -> String {
    let mut css = String::from(
        "html { color: #ffffff; font-size: 16px; padding: 4px }
:is(.card, .other) :is(li.todo, li.done) > :where(.label, .value) { color: #ff0000 }
section:not(.muted, .x) p:not(.muted) { color: #dddddd }
li:is([data-kind=\"a\"], .done):not(:hover) .value { padding: 1px }
:is(section .list, aside) li .value { color: #00ff00 }
:where(main > section) header { padding: 2px }
li:not(:first-child, :last-child):is(.todo) .label { color: #0000ff }
:is(.card li, .other li):not(.done) span:empty { padding: 1px }\n",
    );
    for k in 0..40 {
        css.push_str(&format!(
            ":is(.card.c{k}, .x{k}) :is(li.todo, li.miss{k}) > :where(.label) {{ color: #{:02x}0000 }}\n:not(.c{k}) > :is(.miss{k}, .nope{k}) {{ padding: {}px }}\n",
            k * 6,
            k % 4
        ));
    }
    css
}

/// The frame workloads' file lists: `workload` ∈ idle/changing/
/// changing-nested/rebuilding —
/// the same documents at the given size (the `changing` one differs only in
/// the counter paragraph; `rebuilding` templates every paragraph).
pub(crate) fn frame_files(size: usize, workload: &str) -> Vec<(String, String)> {
    let page = match workload {
        "changing" => shell_template(size, true),
        // The same page inside one container: the changing counter makes
        // the container unclean, and its unchanged children must still
        // reuse (bug_0150: they re-collected — reuse worked only for
        // top-level siblings, which is all `changing` exercised).
        "changing-nested" => format!("<main>{}</main>", shell_template(size, true)),
        "selectors" | "selectors-functional" => selectors_template(size),
        "selectors-deep" => deep_template(size),
        "selectors-siblings" => siblings_template(size),
        _ => shell_template(size, false),
    };
    let css = match workload {
        "selectors" => selector_css(),
        "selectors-deep" => deep_css(),
        "selectors-siblings" => siblings_css(),
        "selectors-functional" => functional_css(),
        _ => CSS.to_owned(),
    };
    vec![
        ("page.html".to_owned(), page),
        ("style.css".to_owned(), css),
        (
            "locales/en-US/main.ftl.ron".to_owned(),
            r#"(locale: "en-US", resources: ["ui.ftl"])"#.to_owned(),
        ),
        (
            "locales/en-US/ui.ftl".to_owned(),
            "row = Item {{ $i }} of the list.\n".to_owned(),
        ),
    ]
}

/// The specialized workloads' file lists: the localized paragraphs
/// (`data-l10n-id` or first-class `{{ t(...) }}`) or the Markdown document at
/// the given size, with their bundle.
pub(crate) fn specialized_files(size: usize, workload: &str) -> Vec<(String, String)> {
    let (path, page, markdown) = match workload {
        "markdown" => ("page.md", markdown_template(size), true),
        "localized-tpl" => ("page.html", localized_tpl_template(size), false),
        _ => ("page.html", localized_template(size), false),
    };
    let mut files = vec![
        (path.to_owned(), page),
        ("style.css".to_owned(), CSS.to_owned()),
    ];
    files.extend(locale_files(markdown));
    files
}

/// The workload's template path (`page.md` for the Markdown one).
pub(crate) fn template_path(workload: &str) -> &'static str {
    if workload == "markdown" {
        "page.md"
    } else {
        "page.html"
    }
}

/// The template contents for a workload at a size.
pub(crate) fn workload_page(size: usize, workload: &str) -> String {
    match workload {
        "changing" => shell_template(size, true),
        _ => shell_template(size, false),
    }
}

/// The interactive workloads' markup: N bound rows (`data-on-click` makes
/// them focusable and hover-bound); two carry tooltips, and the counter
/// paragraph too. For the hover and focus benches.
pub(crate) fn hover_template(elements: usize) -> String {
    format!(
        r#"{prelude}
{{% for i in range({elements}) %}}<p class="row" data-on-click="ping" data-tooltip="tip" data-l10n-args='{{"i": {{{{ i }}}}}}'>item {{{{ i }}}} of {{{{ n }}}}</p>
{{% endfor %}}"#,
        prelude = SHELL_PRELUDE
    )
}

/// The tooltips' template (the menu's shape: the Fluent message the
/// `data-tooltip` key names).
pub(crate) const TOOLTIP_TEMPLATE: &str = r#"<html class="tooltip"><p class="tooltip-text" data-l10n-id="{{ key }}">{{ key }}</p></html>"#;

/// [`bench_app_loading`], plus a primary window and the camera targeting
/// it — the `tests/common` `with_pointer` composition: real picking input
/// runs (`WindowEvent`s drive the full backend → `HoverMap` chain).
pub(crate) fn bench_app_pointer(files: &[(&str, &str)], template: &str) -> (App, Entity) {
    let (mut app, root) = bench_app_loading(files, template);
    app.world_mut().spawn((
        Window {
            resolution: bevy::window::WindowResolution::new(VIEWPORT.x, VIEWPORT.y),
            ..default()
        },
        PrimaryWindow,
    ));
    let mut target = app
        .world_mut()
        .query_filtered::<&mut RenderTarget, With<bevy::ui::IsDefaultUiCamera>>()
        .single_mut(app.world_mut())
        .expect("the bench camera");
    *target = RenderTarget::Window(WindowRef::Primary);
    (app, root)
}

/// Writes a `CursorMoved` window event (what winit would send) and runs
/// one frame — the pointer path the hover benches drive per iteration.
pub(crate) fn move_pointer(app: &mut App, position: Vec2) {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world_mut())
        .expect("primary window");
    app.world_mut()
        .resource_mut::<Messages<WindowEvent>>()
        .write(WindowEvent::CursorMoved(bevy::window::CursorMoved {
            window,
            position,
            delta: None,
        }));
    app.update();
}

/// Full-tree theme swap (`DefaultStylesheet` swap -> in-place restyle,
/// `HtmlUiRestyled`, 0 spawns/despawns).
pub(crate) fn bench_app_theme_swap(size: usize) -> (App, Handle<Stylesheet>, Handle<Stylesheet>) {
    let mut files = frame_files(size, "idle");
    files.push(("style_alt.css".to_owned(), CSS_ALT.to_owned()));
    let (mut app, root) = bench_app(&borrowed(&files));
    // Remove per-entity HtmlStylesheet override so DefaultStylesheet drives styling.
    app.world_mut().entity_mut(root).remove::<HtmlStylesheet>();
    let server = app.world().resource::<AssetServer>();
    let theme_a: Handle<Stylesheet> = server.load("style.css");
    let theme_b: Handle<Stylesheet> = server.load("style_alt.css");
    // Ensure both stylesheets finish loading before the benchmark loop begins.
    app.world_mut().resource_mut::<DefaultStylesheet>().0 = Some(theme_b.clone());
    for _ in 0..20 {
        app.update();
    }
    app.world_mut().resource_mut::<DefaultStylesheet>().0 = Some(theme_a.clone());
    for _ in 0..20 {
        app.update();
    }
    (app, theme_a, theme_b)
}

/// Row counts for the `HtmlWindowed` virtualized scrolling benchmarks.
pub(crate) const WINDOWED_ROWS: usize = 2_000;

/// A tall scrollable `HtmlWindowed` document (ADR 0031): 2,000 fixed-height
/// rows in a 400px viewport.
pub(crate) fn bench_app_windowed(rows: usize) -> (App, Entity) {
    let page = format!(
        "{{% for i in range({rows}) %}}<p class=\"row\">Row {{{{ i }}}} — windowed virtualized item</p>\n{{% endfor %}}"
    );
    let css = "html { color: #ffffff; font-size: 16px }\np.row { height: 24px; margin: 2px 0; padding: 2px 6px }\n";
    let files = [
        ("page.html", page.as_str()),
        ("style.css", css),
        (
            "locales/en-US/main.ftl.ron",
            r#"(locale: "en-US", resources: ["ui.ftl"])"#,
        ),
        ("locales/en-US/ui.ftl", "row = Row.\n"),
    ];
    let (mut app, root) = bench_app(&files);
    app.world_mut().entity_mut(root).insert((
        Node {
            width: Val::Percent(100.0),
            height: Val::Px(400.0),
            flex_direction: FlexDirection::Column,
            overflow: Overflow {
                x: OverflowAxis::Visible,
                y: OverflowAxis::Scroll,
            },
            ..default()
        },
        ScrollPosition::default(),
        HtmlWindowed::default(),
    ));
    for _ in 0..20 {
        app.update();
    }
    (app, root)
}

pub(crate) fn set_scroll_y(app: &mut App, root: Entity, y: f32) {
    app.world_mut()
        .entity_mut(root)
        .insert(ScrollPosition(Vec2::new(0.0, y)));
}

/// Marker counts for the `HtmlWorldAnchor` HUD projection benchmarks.
pub(crate) const WORLD_ANCHOR_COUNTS: [usize; 2] = [50, 200];

/// `count` world-space target entities each tracked by an `HtmlWorldAnchor` UI
/// root (`place_world_anchored`).
pub(crate) fn bench_app_world_anchored(count: usize) -> (App, Vec<Entity>) {
    let files = frame_files(1, "idle");
    let (mut app, _root) = bench_app(&borrowed(&files));
    let mut targets = Vec::with_capacity(count);
    for i in 0..count {
        let frac = (i as f32 + 0.5) / count as f32;
        let pos = Vec3::new(frac * 1.6 - 0.8, ((i % 7) as f32 / 7.0) * 1.2 - 0.6, 0.0);
        let target = app
            .world_mut()
            .spawn((
                Transform::from_translation(pos),
                GlobalTransform::from_translation(pos),
                Visibility::Inherited,
            ))
            .id();
        app.world_mut().spawn((
            Node {
                position_type: PositionType::Absolute,
                width: Val::Px(60.0),
                height: Val::Px(20.0),
                ..default()
            },
            HtmlWorldAnchor::new(target).with_offset(Vec3::new(0.0, 0.05, 0.0)),
        ));
        targets.push(target);
    }
    for _ in 0..10 {
        app.update();
    }
    (app, targets)
}

/// Moves every world-anchored target slightly so `place_world_anchored`
/// re-projects and writes insets for all overlays each frame.
pub(crate) fn nudge_world_targets(app: &mut App, targets: &[Entity], phase: f32) {
    let count = targets.len() as f32;
    let world = app.world_mut();
    for (i, &target) in targets.iter().enumerate() {
        let frac = (i as f32 + 0.5) / count;
        let dx = (phase + frac * 6.28).sin() * 0.05;
        let dy = (phase + frac * 3.14).cos() * 0.05;
        let pos = Vec3::new(
            frac * 1.6 - 0.8 + dx,
            ((i % 7) as f32 / 7.0) * 1.2 - 0.6 + dy,
            0.0,
        );
        world.entity_mut(target).insert((
            Transform::from_translation(pos),
            GlobalTransform::from_translation(pos),
        ));
    }
}

/// Canvas counts for steady-state `sync_canvases` benchmarks.
pub(crate) const CANVAS_COUNTS: [usize; 2] = [4, 16];

/// `count` `<canvas data-canvas="…">` elements mixing live camera viewports,
/// shared-camera image copies, and static image sources (ADR 0041).
pub(crate) fn bench_app_canvases(count: usize) -> App {
    let mut html = String::from("<div class=\"grid\">");
    for i in 0..count {
        let name = match i % 3 {
            0 => format!("cam{}", i / 3),
            1 => format!("cam{}", i / 3), // shared camera copy -> stretched ImageNode
            _ => format!("img{}", i / 3),
        };
        html.push_str(&format!(
            "<canvas data-canvas=\"{name}\" width=\"128\" height=\"96\"></canvas>\n"
        ));
    }
    html.push_str("</div>");
    let css = "html { padding: 8px }\n.grid { display: grid; grid-template-columns: repeat(4, 128px); gap: 8px }\ncanvas { border: 2px solid #444444; border-radius: 6px }\n";
    let files = [
        ("page.html", html.as_str()),
        ("style.css", css),
        (
            "locales/en-US/main.ftl.ron",
            r#"(locale: "en-US", resources: ["ui.ftl"])"#,
        ),
        ("locales/en-US/ui.ftl", "row = Row.\n"),
    ];
    let (mut app, _root) = bench_app(&files);
    let groups = count.div_ceil(3);
    for g in 0..groups {
        let cam_img =
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::new_target_texture(
                    64,
                    48,
                    bevy::render::render_resource::TextureFormat::Bgra8UnormSrgb,
                    None,
                ));
        let cam = app
            .world_mut()
            .spawn(RenderTarget::Image(cam_img.into()))
            .id();
        app.world_mut()
            .resource_mut::<HtmlCanvases>()
            .insert(format!("cam{g}"), CanvasSource::Camera(cam));

        let still = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                64,
                48,
                bevy::render::render_resource::TextureFormat::Bgra8UnormSrgb,
                None,
            ));
        app.world_mut()
            .resource_mut::<HtmlCanvases>()
            .insert(format!("img{g}"), CanvasSource::Image(still));
    }
    for _ in 0..10 {
        app.update();
    }
    app
}
