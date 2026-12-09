//! Fuzzing harnesses, behind the `fuzzing` cargo feature (used by the
//! `fuzz/`, `honggfuzz/`, `fuzzcheck/` and `test-fuzz/` drivers).
//! `#[doc(hidden)]` and not covered by semver: these call internal glue
//! directly, because the public API reaches it only through a full Bevy app,
//! which is far too slow per fuzz iteration.
//!
//! Contract for every function: arbitrary `&str` inputs may produce `Err` or
//! arbitrary output, but must never panic, hang, or abort.

use bevy::asset::RenderAssetUsages;
use bevy::image::Image;
use bevy::prelude::*;

use crate::build::{BoxStyle, Styler, element_tag, root_style};
use crate::cascade::{
    HtmlStyles, Pseudo, custom_image_urls, image_urls, nesting_over_limit, var_names,
};
use crate::fonts::FontFamilies;
use crate::html::HtmlElement;
use crate::l10n::LocalizedText;
use crate::style::Stylesheet;
use crate::template::HtmlTemplate;

/// A stand-in `frame.png`: 32×24 RGBA, so `%` slices resolve to the same
/// arithmetic as the test fixture.
fn fake_frame() -> Image {
    Image::new_fill(
        wgpu_types::Extent3d {
            width: 32,
            height: 24,
            depth_or_array_layers: 1,
        },
        wgpu_types::TextureDimension::D2,
        &[255; 4],
        wgpu_types::TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    )
}

/// Template compile + render with a JSON context, then `tl` parse + outline +
/// entity decoding: the whole Render stage on arbitrary sources. The same
/// bytes also run through the Markdown path (ADR 0014): the conversion and
/// its parse must not panic either.
pub fn render_html(source: &str, context_json: &str) -> Result<String, String> {
    let name = "fuzz/template.html";
    let html_path = bevy::asset::AssetPath::from(name);
    let _ = crate::template::resolve_references(&html_path, source, false);
    // Tighter limits for fuzzing iterations (ADR 0053): same bounds, fast
    // per-iteration budget.
    let defaults = crate::template::HtmlTemplateLimits::default();
    let limits = crate::tpl::RenderLimits {
        max_steps: (defaults.max_steps / 16).max(1),
        max_output_bytes: 1 << 20,
        max_depth: defaults.max_depth,
    };
    let mut set = crate::tpl::TemplateSet::new();
    set.add(name, source).map_err(|err| err.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(context_json).map_err(|err| err.to_string())?;
    let context = crate::html::TemplateContext::from_serialize(&value);
    let template = HtmlTemplate {
        set,
        name: name.to_owned(),
        limits,
        autoescape: true,
    };
    let document = template.render(&context).map_err(|err| err.to_string())?;
    let outline = document.outline(&LocalizedText::default());
    if template.uses_fluent() {
        let _ = template
            .render_source_with_locale(&context, Some(&FuzzFluent))
            .and_then(|html| {
                let _ = crate::template::HtmlDocument::parse(html);
                Ok(())
            });
    }

    let md_name = "fuzz/template.md";
    // The `.md` path: the load-time Markdown conversion (`to_html_template`,
    // ADR 0020) runs on the same bytes, then the converted template renders.
    let md_source = crate::md::to_html_template(source);
    let mut set = crate::tpl::TemplateSet::new();
    set.add(md_name, &md_source)
        .map_err(|err| err.to_string())?;
    let template = HtmlTemplate {
        set,
        name: md_name.to_owned(),
        limits,
        autoescape: true,
    };
    let document = template.render(&context).map_err(|err| err.to_string())?;
    let _ = document.outline(&LocalizedText::default());

    Ok(outline)
}

/// Full Markdown template pipeline: load-time `resolve_references` (which runs
/// `md::template_code_ranges`), `md::to_html_template` (dedent + separate
/// statements + `pulldown-cmark` CommonMark/GFM + raw HTML blocks), template
/// compile + render (with `FuzzFluent` when `uses_fluent()`), `tl` parse +
/// outline, plus the plain `md::to_html` path used by `markdown: true` Fluent
/// bundles.
pub fn render_md(source: &str, context_json: &str) -> Result<String, String> {
    let md_path = bevy::asset::AssetPath::from("fuzz/template.md");
    // Exercise the Markdown reference scanner (`md::template_code_ranges` +
    // raw/comment/code protection); remote/unapproved errors are fine.
    let _ = crate::template::resolve_references(&md_path, source, false);

    // Plain Markdown → HTML path (used by `l10n.rs` `markdown: true` bundles).
    let plain_html = crate::md::to_html(source);
    let _ = crate::template::HtmlDocument::parse(plain_html);

    // Load-time Markdown template conversion (dedent + pulldown-cmark + HTML
    // blocks, template syntax preserved).
    let md_source = crate::md::to_html_template(source);
    let defaults = crate::template::HtmlTemplateLimits::default();
    let limits = crate::tpl::RenderLimits {
        max_steps: (defaults.max_steps / 16).max(1),
        max_output_bytes: 1 << 20,
        max_depth: defaults.max_depth,
    };
    let name = "fuzz/template.md";
    let mut set = crate::tpl::TemplateSet::new();
    set.add(name, &md_source).map_err(|err| err.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(context_json).map_err(|err| err.to_string())?;
    let context = crate::html::TemplateContext::from_serialize(&value);
    let template = HtmlTemplate {
        set,
        name: name.to_owned(),
        limits,
        autoescape: true,
    };
    let document = template.render(&context).map_err(|err| err.to_string())?;
    let outline = document.outline(&LocalizedText::default());
    if template.uses_fluent() {
        let _ = template
            .render_source_with_locale(&context, Some(&FuzzFluent))
            .and_then(|html| {
                let _ = crate::template::HtmlDocument::parse(html);
                Ok(())
            });
    }
    Ok(outline)
}

/// Minimal `FluentLookup` for fuzzing first-class `{{ t(...) }}` / `{% t %}`
/// calls when a fuzzed template contains them.
struct FuzzFluent;

impl crate::tpl::FluentLookup for FuzzFluent {
    fn format(&self, id: &str, args: &[(&str, crate::tpl::FluentArg<'_>)]) -> Option<String> {
        use std::sync::OnceLock;
        static BUNDLE: OnceLock<crate::ftl::Bundle> = OnceLock::new();
        let bundle = BUNDLE.get_or_init(|| {
            let locale: unic_langid::LanguageIdentifier = "en-US".parse().unwrap();
            let mut bundle = crate::ftl::Bundle::new(&locale);
            let (resource, _) =
                crate::ftl::parse("k = <b>{ $a }</b> { $n }\nhp = { $who }: { $hp }\n").unwrap();
            bundle.add_resource(std::sync::Arc::new(resource));
            bundle
        });
        let pattern = bundle.message(id)?.value.as_ref()?;
        let mut fargs = crate::ftl::Args::new();
        for &(k, v) in args {
            match v {
                crate::tpl::FluentArg::Str(s) => fargs.set(k, s),
                crate::tpl::FluentArg::Int(n) => fargs.set(k, n as f64),
                crate::tpl::FluentArg::Float(f) if f.is_finite() => fargs.set(k, f),
                crate::tpl::FluentArg::Float(_) => return None,
                crate::tpl::FluentArg::Bool(b) => fargs.set(k, if b { "true" } else { "false" }),
            }
        }
        bundle
            .format(pattern, (!args.is_empty()).then_some(&fargs))
            .ok()
    }
}

/// The CSS parse + cascade over synthetic elements + the `html` root
/// box, with every `url()` bound to the fake frame image (exercises slice
/// arithmetic and the style cache). Errors are values, not crashes.
pub fn cascade(css: &str) -> Result<String, String> {
    // The loader's pre-scan, so the harness parses what an app would
    // (bug_0179: without it, corpus inputs nested ~500 deep overflowed
    // the 2 MB replay threads and nested functions timed the fuzzer out,
    // on inputs every app rejects).
    if nesting_over_limit(css) {
        return Err("stylesheet nests too deeply".into());
    }
    let sheet = crate::css::sheet::parse_sheet(css)?;
    // The load-time scans: untrusted CSS, must not panic or hang. The
    // url → handle map mirrors the loader's (skipped URLs get no entry).
    let mut images = bevy::platform::collections::HashMap::new();
    let mut assets = Assets::<Image>::default();
    for url in custom_image_urls(&sheet)
        .into_iter()
        .chain(image_urls(&sheet))
    {
        images.insert(url, assets.add(fake_frame()));
    }
    let stylesheet = Stylesheet {
        var_names: var_names(&sheet),
        compiled: crate::cascade::CompiledSheet::from_sheet(&sheet),
        images,
    };

    let styles = HtmlStyles::from_compiled(stylesheet.compiled());
    let fonts = FontFamilies::default();
    let font_budget = std::cell::RefCell::new(crate::fonts::FontSizeBudget::default());
    let root = root_style(
        &styles,
        &fonts,
        &assets,
        None,
        &element_tag("html"),
        None,
        Some(&font_budget),
    );
    let styler = Styler {
        styles: &styles,
        fonts: &fonts,
        root_size: root.size,
        sheet: Some(&stylesheet),
        images: &assets,
        server: None,
        template: None,
        #[cfg(feature = "svg")]
        inline_svgs: None,
        font_sizes: Some(&font_budget),
    };

    let elements = [
        HtmlElement {
            tag: "html".into(),
            id: None,
            classes: vec![],
            ..Default::default()
        },
        HtmlElement {
            tag: "p".into(),
            id: None,
            classes: vec![],
            ..Default::default()
        },
        HtmlElement {
            tag: "p".into(),
            id: Some("lead".into()),
            classes: vec!["note".into()],
            ..Default::default()
        },
        HtmlElement {
            tag: "div".into(),
            id: None,
            classes: vec!["panel".into(), "wide".into()],
            ..Default::default()
        },
        HtmlElement {
            tag: "li".into(),
            id: None,
            classes: vec![],
            ..Default::default()
        },
        HtmlElement {
            tag: "pre".into(),
            id: None,
            classes: vec![],
            ..Default::default()
        },
    ];
    let mut out = String::new();
    // Ancestor chains for the combinator matching: descendants of the
    // elements (nearest first), plus pseudo states on them. Exercises the
    // `A B`/`A > B` paths, which the old harness passed no ancestors for.
    let chains: Vec<(Vec<crate::cascade::Ancestor>, Pseudo)> = vec![
        // The no-ancestor case (the element's own pseudo only).
        (vec![], Pseudo::default()),
        (
            vec![
                crate::cascade::Ancestor {
                    tag: "section".into(),
                    id: None,
                    classes: vec!["page".into()],
                    submit: false,
                    pseudo: Pseudo::default(),
                    ..Default::default()
                },
                crate::cascade::Ancestor {
                    tag: "div".into(),
                    id: None,
                    classes: vec!["panel".into()],
                    submit: false,
                    pseudo: Pseudo {
                        hover: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            Pseudo::default(),
        ),
        (
            vec![crate::cascade::Ancestor {
                tag: "ul".into(),
                id: None,
                classes: vec![],
                submit: false,
                pseudo: Pseudo::default(),
                ..Default::default()
            }],
            Pseudo {
                focus_visible: true,
                ..Default::default()
            },
        ),
    ];
    // Structural states (ADR 0028): none, and a middle child with
    // preceding siblings (the structural pseudo-classes, `+`/`~`).
    let sibling = |tag: &str, classes: &[&str]| crate::cascade::Ancestor {
        tag: tag.into(),
        id: None,
        classes: classes.iter().map(|class| (*class).into()).collect(),
        submit: false,
        pseudo: Pseudo {
            hover: true,
            ..Default::default()
        },
        dataset: Some(std::rc::Rc::new(std::collections::BTreeMap::from([(
            "mode".to_owned(),
            "dark".to_owned(),
        )]))),
        position: crate::cascade::Position {
            tag_index: 1,
            tag_count: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    let states = [
        crate::cascade::ElementState::default(),
        crate::cascade::ElementState {
            tag_index: 3,
            tag_count: 5,
            type_index: 2,
            type_count: 3,
            focus_within: true,
            empty: false,
            previous_siblings: Some(crate::cascade::Siblings::of(vec![
                sibling("h1", &["title"]),
                sibling("p", &[]),
            ])),
        },
    ];
    // One hit per element (with and without ancestors), then a repeat:
    // exercises the cascade's match cache.
    for round in 0..2 {
        for element in &elements {
            for ((ancestors, pseudo), state) in chains
                .iter()
                .flat_map(|chain| states.iter().map(move |state| (chain, state)))
            {
                let style = styler.style_of(element, &root, *pseudo, None, ancestors, &state);
                let boxed: BoxStyle = styler.box_of(element, *pseudo, None, ancestors, &state);
                std::fmt::write(
                    &mut out,
                    format_args!(
                        "round {round} {}#{}{:?}: color={:?} family={:?} size={} bold={} italic={} \
                     border={:?} padding={:?} bg={:?} image={} gap={:?}\n",
                        element.tag,
                        element.id.as_deref().unwrap_or(""),
                        element.classes,
                        style.color,
                        style.family,
                        style.size,
                        style.bold,
                        style.italic,
                        boxed.border,
                        boxed.padding,
                        boxed.background,
                        boxed.image.as_ref().map_or(0, |_| 1),
                        boxed.row_gap,
                    ),
                )
                .ok();
            }
        }
    }
    Ok(out)
}

/// Fluent bundle compilation + `translate` with arbitrary message ids and
/// `data-l10n-args` JSON: parse failures and missing messages are values.
pub fn translate(ftl: &str, id: &str, args_json: &str) -> Result<String, String> {
    // Unparsable FTL is skipped: this fluent version drops the partial
    // resource, so there is no recovery path to fuzz. The loader's safety check (ADR 0045): what it refuses never reaches
    // fluent-syntax.
    let (resource, errors) = crate::ftl::parse(ftl).map_err(|err| err.to_string())?;
    if !errors.is_empty() {
        return Err(format!("{errors:?}"));
    }
    let locale: unic_langid::LanguageIdentifier = "en".parse().map_err(|err| format!("{err:?}"))?;
    let mut bundle = crate::ftl::Bundle::new(&locale);
    let duplicates = bundle.add_resource(std::sync::Arc::new(resource));
    if !duplicates.is_empty() {
        return Err(format!("{duplicates:?}"));
    }
    let text = crate::l10n::translate(&bundle, id, Some(args_json))?;
    // The `markdown: true` path (ADR 0020): the same source builds the
    // cache, and the formatted value substitutes into the converted HTML.
    let _ = crate::l10n::markdown_fuzz(ftl, id, args_json);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cascade harness itself: untrusted CSS through the load-time
    /// scans (`var_names`, the URL lists — never fuzzed before) and the
    /// element/ancestor sweep must terminate with no panic.
    #[test]
    fn cascade_harness_is_safe_on_adversarial_css() {
        for css in [
            "p { --a: var(--a, 1px) var(--a, 1px); width: var(--a) }",
            concat!(
                "p { --v0: 1px; ",
                "--v1: var(--v0); --v999: var(--v998); width: var(--v999) }"
            ),
            "p { --icon: url(\"data:image/svg+xml,<svg/>\"); border-image: var(--icon) 4 }",
            "p { grid-template-columns: repeat(40000, [a] 1fr); border-image: url(\"x.png\") 4 }",
        ] {
            let _ = cascade(&format!("{css} NONSENSE {css}"));
            let out = cascade(css).unwrap_or_default();
            assert!(!out.is_empty(), "the harness output nothing for: {css}");
        }
    }

    /// bug_0005, found by honggfuzz (`ftl` target): fluent-syntax 0.11.1
    /// quotes an invalid `\U` escape plus the character that ended it, sliced
    /// one byte past the escape — inside that character if it's multi-byte.
    /// bevy_markup's parser (ADR 0054) makes it a syntax error; this must
    /// never panic.
    #[test]
    fn broken_unicode_escape_after_multibyte_char_does_not_panic() {
        let ftl = "u={\"\\U\u{fffd}";
        assert!(translate(ftl, "", "").is_err());
    }

    /// bug_0015: expressions nested far beyond `MAX_FTL_NESTING` are refused
    /// by the parser at the limit, even on a 2 MB thread, where unbounded
    /// debug builds overflowed between 200 and 400 levels. Both recursion
    /// paths: placeables and call arguments.
    #[test]
    fn deeply_nested_expressions_are_an_error_not_a_stack_overflow() {
        let placeables = format!("x = {}\"a\"{}\n", "{".repeat(100_000), "}".repeat(100_000));
        let calls = format!(
            "x = {{ {}1{} }}\n",
            "F(".repeat(100_000),
            ")".repeat(100_000)
        );
        for ftl in [placeables, calls] {
            let result = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || translate(&ftl, "x", "{}"))
                .unwrap()
                .join()
                .expect("no stack overflow");
            assert!(result.is_err(), "{result:?}");
        }
    }

    /// Nesting up to the limit still parses and formats; one more level is
    /// refused (the whole resource).
    #[test]
    fn nesting_up_to_the_limit_still_works() {
        let limit = crate::ftl::parser::MAX_FTL_NESTING;
        let nested = |depth: usize| format!("{}\"a\"{}", "{".repeat(depth), "}".repeat(depth));
        assert_eq!(
            translate(&format!("x = {}\n", nested(limit)), "x", "{}"),
            Ok("a".to_owned())
        );
        let deeper = translate(
            &format!("deep = {}\nok = fine\n", nested(limit + 1)),
            "ok",
            "{}",
        );
        assert!(deeper.is_err_and(|err| err.contains("MAX_FTL_NESTING")));
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// The cascade's per-element style cache is transparent: the second
        /// round over the same elements (all cache hits) reports exactly
        /// what the first computed, for stylesheets built from selectors
        /// matching the harness elements and every mapped property. Catches
        /// a cache key missing a part (id/classes) or a cached value that
        /// depends on the first caller's inherited style.
        #[test]
        fn style_cache_is_transparent(
            rules in proptest::collection::vec(
                (
                    proptest::sample::select(&["html", "p", "p#lead", ".note", "div.panel.wide", ".wide", "*", "li", "pre"][..]),
                    proptest::sample::select(&[
                        "color: #123456", "font-size: 1.5em", "font-size: 2rem", "font-size: 12px",
                        "font-weight: bold", "font-style: italic", "padding: 3px 4px", "border-width: 2px",
                        "background-color: red", "gap: 5px", "font-family: serif",
                        r#"border-image: url("f.png") 25% fill round"#,
                    ][..]),
                    proptest::bool::ANY,
                ),
                1..8,
            )
        ) {
            let css: String = rules
                .iter()
                .map(|(selector, declaration, important)| {
                    format!("{selector} {{ {declaration}{} }}\n", if *important { " !important" } else { "" })
                })
                .collect();
            let out = cascade(&css).unwrap();
            let (first, second): (Vec<&str>, Vec<&str>) = out.lines().partition(|line| line.starts_with("round 0 "));
            proptest::prop_assert_eq!(first.len(), second.len());
            for (a, b) in first.iter().zip(&second) {
                proptest::prop_assert_eq!(&a["round 0 ".len()..], &b["round 1 ".len()..], "css:\n{}", css);
            }
        }
    }

    /// bug_0178: the html target's crash (honggfuzz, 2026-10-26), minimized
    /// with `cargo fuzz tmin` to these 9 bytes (also a seed in
    /// fuzz/seeds/html). The `.md` path's conversion panicked inside
    /// pulldown-cmark 0.13.4 (UPSTREAM.md U13); this must never panic.
    #[test]
    fn a_refdef_list_item_crash_from_honggfuzz_does_not_panic() {
        let bytes = b"+\t[<]:\xda\n\x0b";
        let text = String::from_utf8_lossy(bytes);
        let _ = render_html(&text, "{}");
    }

    /// bug_0179: the harness applies the loader's nesting pre-scan. The
    /// nightly coverage replay aborted on a CI corpus input nested 505
    /// deep (the 2 MB test thread overflowed inside lightningcss), and the
    /// css target timed out on nested `light-dark(` (seeds in fuzz/seeds/css).
    /// Runs on the test harness's ordinary 2 MB thread, as the replay does.
    #[test]
    fn deep_and_exponential_css_is_rejected_like_the_loader_does() {
        let start = std::time::Instant::now();
        for css in [
            format!("a{{width:{}1px{}}}", "calc(".repeat(3000), ")".repeat(3000)),
            format!("a{{x:{}", "[".repeat(505)),
            format!("a{{color:{}", "light-dark(".repeat(30)),
            // bug_0183: after a name that only ends in `url`.
            format!("a{{color:\0url({}", "light-dark(".repeat(30)),
        ] {
            assert!(cascade(&css).is_err(), "rejected: {}", &css[..20]);
        }
        assert!(start.elapsed().as_secs() < 5);
        assert!(cascade("a{width:calc(min(100%, max(10px, 2em)) - 4px)}").is_ok());
    }

    /// bug_0180: the css target's crash (2026-10-28, a 3-minute local run
    /// once the light-dark timeouts stopped masking it), minimized with
    /// `cargo fuzz tmin` to these 8 bytes (also a seed in fuzz/seeds/css).
    /// `Compound::parse` sliced a U+FFFD apart; this must never panic.
    #[test]
    fn a_structural_pseudo_crash_from_cargo_fuzz_does_not_panic() {
        let bytes = b":not\0(){";
        let _ = cascade(&String::from_utf8_lossy(bytes));
    }
}

/// The conversion budget of the `svg` target, scaled down from
/// [`crate::svg::MAX_SVG_WORK`] like its render cost: the target times each
/// input, so what the budget lets through must convert in milliseconds
/// even under ASan (a slow input means the work bound missed a cost).
pub const SVG_FUZZ_WORK: u64 = crate::svg::MAX_SVG_WORK / 16;

/// The limits the `svg` target draws within: a 256 px side, the render
/// cost scaled to that area, [`SVG_FUZZ_WORK`].
fn svg_limits() -> crate::svg::Limits {
    let side = 256;
    let full = u64::from(crate::svg::MAX_SVG_SIDE).pow(2);
    crate::svg::Limits {
        side,
        cost: crate::svg::MAX_SVG_COST / (full / u64::from(side).pow(2)),
        work: SVG_FUZZ_WORK,
    }
}

/// One pass of [`svg`], per stage: its time and what the models said.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SvgSample {
    /// Bytes parsed (the inline text, then the source).
    bytes: u64,
    /// `svg_bounds`' work of what was parsed, without its `style` part
    /// (none where the bounds refused).
    work: u64,
    /// The `style` part of the work: reading declarations, which the
    /// instrumentation slows far more than converting elements.
    style: u64,
    /// The cost estimate of what was drawn (none where nothing was).
    cost: u64,
    /// The XML parse, the subset and bounds checks, usvg's conversion.
    parse: std::time::Duration,
    /// The size, the cost estimate, the extent check, resvg's draw.
    draw: std::time::Duration,
}

impl SvgSample {
    /// The faster of two passes over the same input, stage by stage.
    fn fastest(self, other: SvgSample) -> SvgSample {
        SvgSample {
            parse: self.parse.min(other.parse),
            draw: self.draw.min(other.draw),
            ..self
        }
    }
}

/// The loader's path on `bytes`, timed into `sample`.
fn svg_stages(
    bytes: &[u8],
    limits: crate::svg::Limits,
    sample: &mut SvgSample,
) -> Result<crate::svg::Raster, String> {
    sample.bytes += bytes.len() as u64;
    let started = std::time::Instant::now();
    // The bounds' work on a parse of its own (the loader doesn't return
    // it), timed with the stage: a slow check is a miss too.
    if let Ok(text) = std::str::from_utf8(bytes) {
        // What DTD entities can expand to is parsed too: the loader's
        // bound on it (`MAX_SVG_ENTITY_EXPANSION` caps it) counts as bytes.
        let expansion = crate::svg::entity_expansion_bound(text);
        if expansion <= crate::svg::MAX_SVG_ENTITY_EXPANSION {
            sample.bytes += expansion;
        }
        if let Ok(document) = crate::svg::parse_xml(text) {
            match crate::svg_bounds::bounds(&document, crate::svg_bounds::MAX_REFERENCES) {
                Ok(bounds) => {
                    let work = bounds.work.min(limits.work);
                    let style = bounds.style_work.min(work);
                    sample.work += work - style;
                    sample.style += style;
                }
                // A long `style` is refused before any is read.
                Err(crate::svg::SvgError::StyleTooLong { .. }) => {}
                // Refused later (a cycle, too many references): the checks
                // have read each `style`, once.
                Err(_) => sample.style += crate::svg_bounds::style_read_work(&document),
            }
        }
    }
    let tree = crate::svg::parse_within(bytes, limits.work);
    sample.parse += started.elapsed();
    let tree = tree.map_err(|err| err.to_string())?;
    let started = std::time::Instant::now();
    let raster =
        crate::svg::raster_size(&tree, 1.0, limits.side).and_then(|(width, height, downscaled)| {
            crate::svg::draw(&tree, width, height, limits).map(|(image, cost)| crate::svg::Raster {
                image,
                width,
                height,
                downscaled,
                cost,
            })
        });
    sample.draw += started.elapsed();
    let raster = raster.map_err(|err| err.to_string())?;
    sample.cost += raster.cost;
    Ok(raster)
}

/// [`svg`], timed into `sample`.
fn svg_pass(source: &[u8], sample: &mut SvgSample) -> Result<String, String> {
    let limits = svg_limits();
    // The inline-`<svg>` path too (ADR 0038 §4): the same bytes as an
    // element's source text, prepared (namespaces, the cascade color).
    let started = std::time::Instant::now();
    let prepared = std::str::from_utf8(source)
        .ok()
        .and_then(|text| crate::svg::prepare_inline(text, Some([255, 0, 0, 255])));
    sample.parse += started.elapsed();
    if let Some(prepared) = prepared {
        let _ = svg_stages(prepared.as_bytes(), limits, sample);
    }
    let raster = svg_stages(source, limits, sample)?;
    Ok(format!(
        "{}x{} cost {}",
        raster.width, raster.height, raster.cost
    ))
}

/// The `svg` loader's whole path on arbitrary bytes: usvg parse (with the
/// refusing image resolver), the size cap, the render-cost estimate, and
/// the resvg draw when the estimate allows it. Drawn within a 256 px side
/// and a budget scaled to that area, so one input stays fast; the fuzz
/// target times the call against what the models predict for it.
/// `Ok` carries the size and the estimate.
pub fn svg(source: &[u8]) -> Result<String, String> {
    svg_pass(source, &mut SvgSample::default())
}

/// How far past its prediction a stage may run: the models' error across
/// shapes, and the instrumentation slowing stages unevenly (ADR 0040's
/// work and the probe report's cost are calibrated in release).
const SVG_SLACK: f64 = 10.0;
/// Time any stage may take beyond its allowance: a scheduler pause.
const SVG_FLOOR: std::time::Duration = std::time::Duration::from_millis(25);
/// Passes over a suspect input; the fastest counts.
const SVG_PASSES: usize = 3;

/// This process's time per unit of each model (ns), measured on reference
/// documents by [`svg_rates`]: whatever slows the input (the fuzz
/// build's instrumentation, the machine, its load) slowed them too.
#[derive(Clone, Copy, Debug)]
struct SvgRates {
    /// An empty document's parse and draw.
    base_parse: f64,
    base_draw: f64,
    /// Per byte parsed.
    byte: f64,
    /// Per unit of `svg_bounds` work (conversion; also charged to the draw
    /// stage: its estimate and the draw walk every converted instance).
    work: f64,
    /// Per unit of its `style` part.
    style: f64,
    /// Per unit of the render-cost estimate.
    cost: f64,
}

/// What a stage of `sample` was predicted to take, and its time, when it
/// ran past `SVG_SLACK` × the prediction + `SVG_FLOOR`.
fn svg_overrun(rates: &SvgRates, sample: &SvgSample) -> Option<String> {
    let work = sample.work as f64 * rates.work;
    let stages = [
        (
            "parse",
            sample.parse,
            rates.base_parse
                + sample.bytes as f64 * rates.byte
                + work
                + sample.style as f64 * rates.style,
        ),
        (
            "draw",
            sample.draw,
            rates.base_draw + sample.cost as f64 * rates.cost + work,
        ),
    ];
    stages.into_iter().find_map(|(stage, took, predicted)| {
        let predicted = std::time::Duration::from_nanos(predicted as u64);
        let allowed = predicted.mul_f64(SVG_SLACK) + SVG_FLOOR;
        (took > allowed).then(|| {
            format!(
                "the {stage} took {took:?}, predicted {predicted:?} (allowed {allowed:?}; \
                 {} bytes, work {}, style {}, cost {})",
                sample.bytes, sample.work, sample.style, sample.cost
            )
        })
    })
}

/// The fastest of [`SVG_PASSES`] passes over `source`.
fn svg_fastest(source: &[u8]) -> SvgSample {
    (0..SVG_PASSES)
        .map(|_| {
            let mut sample = SvgSample::default();
            let _ = svg_pass(source, &mut sample);
            sample
        })
        .reduce(SvgSample::fastest)
        .expect("at least one pass")
}

/// Measures [`SvgRates`] on references: an empty document, one of bytes
/// alone (a long attribute), one of conversion work (a `<use>` fan-out of
/// rects, drawn at 8 px), one of `style` work (a long `style` on a rect
/// copied by `<use>`), two of drawing (large stroked circles, plain and
/// under group opacity). Each takes ~0.1–0.3 s in the fuzz build.
fn svg_rates() -> SvgRates {
    let doc = |side: u32, body: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='{side}' height='{side}'>{body}</svg>"
        )
    };
    let positive = |ns: f64, units: u64| (ns / units.max(1) as f64).max(0.01);
    let ns = |duration: std::time::Duration| duration.as_nanos() as f64;

    let empty = svg_fastest(doc(8, "").as_bytes());
    let (base_parse, base_draw) = (ns(empty.parse), ns(empty.draw));

    let bytes = svg_fastest(doc(8, &format!("<g data-x='{}'/>", "x".repeat(60_000))).as_bytes());
    let byte = positive(ns(bytes.parse) - base_parse, bytes.bytes);

    let rects = "<rect width='4' height='4'/>".repeat(16);
    let uses = |of: &str, n: usize| format!("<use href='#{of}'/>").repeat(n);
    let fan_out = doc(
        8,
        &format!(
            "<defs><g id='a'>{rects}</g><g id='b'>{}</g></defs>{}",
            uses("a", 16),
            uses("b", 2)
        ),
    );
    let work = svg_fastest(fan_out.as_bytes());
    let work_rate = positive(
        ns(work.parse) - base_parse - byte * work.bytes as f64,
        work.work,
    );

    // A `style` at the length cap of what costs most to read (unitless
    // numbers), copied four times.
    let declarations = format!("fill:red{}", " +".repeat(1_000));
    let styled = svg_fastest(
        doc(
            8,
            &format!(
                "<defs><g id='s'><rect width='1' height='1' style='{declarations}'/></g></defs>{}",
                uses("s", 4)
            ),
        )
        .as_bytes(),
    );
    let style = positive(
        ns(styled.parse) - base_parse - byte * styled.bytes as f64 - work_rate * styled.work as f64,
        styled.style,
    );

    // Two drawings, pooled: plain fills and strokes, and an isolated
    // layer (group opacity); each about a fifth of the cost budget.
    let circle = |cx: u32| {
        format!("<circle cx='{cx}' cy='64' r='55' fill='#48c' stroke='#000' stroke-width='5'/>")
    };
    let drawings = [
        doc(128, &format!("<g>{}{}</g>", circle(50), circle(53))),
        doc(128, &format!("<g opacity='0.5'>{}</g>", circle(50))),
    ]
    .map(|source| svg_fastest(source.as_bytes()));
    let drawn: f64 = drawings
        .iter()
        .map(|drawing| ns(drawing.draw) - base_draw - work_rate * drawing.work as f64)
        .sum();
    let cost = positive(drawn, drawings.iter().map(|drawing| drawing.cost).sum());
    SvgRates {
        base_parse,
        base_draw,
        byte,
        work: work_rate,
        style,
        cost,
    }
}

static SVG_RATES: std::sync::OnceLock<SvgRates> = std::sync::OnceLock::new();

/// Whether some stage of `sample` took longer than `SVG_FLOOR`: every
/// allowance is at least that, so a sample within it never overruns,
/// whatever the rates.
fn svg_may_overrun(sample: &SvgSample) -> bool {
    sample.parse > SVG_FLOOR || sample.draw > SVG_FLOOR
}

/// The `svg` fuzz target, shared by every driver: [`svg`] on inputs up to
/// 64 KiB, each stage timed against what the bounds' work and the cost
/// estimate predict for this input at this process's measured rates
/// ([`SvgRates`], calibrated once, the first time a stage takes longer
/// than `SVG_FLOOR`: below it no stage can overrun, so most inputs never
/// wait for the ~1 s calibration — AFL, test-fuzz's driver, runs each
/// input in a fresh process). A stage past `SVG_SLACK` × its
/// prediction (fastest of `SVG_PASSES`) means a model missed a cost (or a
/// step is superlinear) and panics here instead of passing as a refusal.
/// Instrumentation and load slow the references alike, so a slow build
/// or machine doesn't fail an input; libFuzzer's `-timeout` still catches
/// hangs.
pub fn svg_target(data: &[u8]) {
    if data.len() > 64 * 1024 {
        return;
    }
    let mut sample = SvgSample::default();
    let outcome = svg_pass(data, &mut sample);
    if !svg_may_overrun(&sample) {
        return;
    }
    let rates = *SVG_RATES.get_or_init(svg_rates);
    for _ in 1..SVG_PASSES {
        if svg_overrun(&rates, &sample).is_none() {
            return;
        }
        let mut again = SvgSample::default();
        let _ = svg_pass(data, &mut again);
        sample = sample.fastest(again);
    }
    if let Some(overrun) = svg_overrun(&rates, &sample) {
        panic!(
            "svg: {overrun} ({outcome:?}; rates {rates:?}): the depth check, the work bound or \
             the cost estimate missed a cost"
        );
    }
}

/// The `svg` loader's size and cost estimate at its default limits, without
/// drawing: `(width, height, estimate)`. For calibrating the estimate
/// against resvg's real render time (probe report §7).
pub fn svg_estimate(source: &[u8]) -> Result<(u32, u32, u64), String> {
    let tree = crate::svg::parse(source).map_err(|err| err.to_string())?;
    let (width, height, _) = crate::svg::raster_size(&tree, 1.0, crate::svg::MAX_SVG_SIDE)
        .map_err(|err| err.to_string())?;
    Ok((
        width,
        height,
        crate::svg::estimate_cost(&tree, width, height, u64::MAX),
    ))
}

/// A parsed SVG, for the benchmarks' stage measurements
/// (`benches/svg.rs`, `benches/svg-divan.rs`).
pub struct SvgTree(resvg::usvg::Tree);

impl SvgTree {
    /// The intrinsic size the loader draws at (scale 1).
    pub fn intrinsic(&self) -> (u32, u32) {
        let (width, height, _) = crate::svg::raster_size(&self.0, 1.0, crate::svg::MAX_SVG_SIDE)
            .unwrap_or((1, 1, false));
        (width, height)
    }
}

/// The loader's parse: roxmltree, the recursion-depth bound, usvg.
pub fn svg_parse(source: &[u8]) -> Result<SvgTree, String> {
    crate::svg::parse(source)
        .map(SvgTree)
        .map_err(|err| err.to_string())
}

/// Only the XML parse and the depth and work bounds (what the check adds
/// before usvg runs): the depth.
pub fn svg_depth(source: &str) -> Result<u32, String> {
    let document = crate::svg::parse_xml(source).map_err(|err| err.to_string())?;
    crate::svg_bounds::bounds(&document, crate::svg_bounds::MAX_REFERENCES)
        .map(|bounds| bounds.depth)
        .map_err(|err| err.to_string())
}

/// The depth and work bounds of `source` (ADR 0040): `(depth, work)`.
pub fn svg_work(source: &str) -> Result<(u32, u64), String> {
    let document = crate::svg::parse_xml(source).map_err(|err| err.to_string())?;
    crate::svg_bounds::bounds(&document, crate::svg_bounds::MAX_REFERENCES)
        .map(|bounds| (bounds.depth, bounds.work))
        .map_err(|err| err.to_string())
}

/// usvg's conversion with the work bound off (the depth bound stays): for
/// calibrating the bound against real conversion time.
pub fn svg_convert_unbounded(source: &[u8]) -> Result<SvgTree, String> {
    crate::svg::parse_within(source, u64::MAX)
        .map(SvgTree)
        .map_err(|err| err.to_string())
}

/// The render-cost estimate at `width`×`height`.
pub fn svg_cost(tree: &SvgTree, width: u32, height: u32) -> u64 {
    crate::svg::estimate_cost(&tree.0, width, height, u64::MAX)
}

/// The budgeted draw at `width`×`height` (the loader's and the redraw's
/// work), returning the image's byte count.
pub fn svg_draw(tree: &SvgTree, width: u32, height: u32) -> Result<usize, String> {
    crate::svg::draw(&tree.0, width, height, crate::svg::Limits::DEFAULT)
        .map(|(image, _)| image.data.map_or(0, |data| data.len()))
        .map_err(|err| err.to_string())
}

/// An inline `<svg>`'s preparation (namespaces, the cascade color).
pub fn svg_prepare_inline(raw: &str) -> Option<String> {
    crate::svg::prepare_inline(raw, Some([255, 0, 0, 255]))
}

#[cfg(test)]
mod svg_tests {
    use super::{SVG_FLOOR, SVG_SLACK, SvgRates, SvgSample, svg_may_overrun, svg_overrun};
    use std::time::Duration;

    fn svg(body: &str) -> String {
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'>{body}</svg>")
    }

    /// Each stage is allowed `SVG_SLACK` × its prediction + `SVG_FLOOR`,
    /// inclusive: parse = base + bytes + work + style, draw = base + cost +
    /// work.
    #[test]
    fn a_stage_overruns_past_slack_times_its_prediction() {
        let rates = SvgRates {
            base_parse: 1_000.0,
            base_draw: 2_000.0,
            byte: 1.0,
            work: 10.0,
            style: 1_000.0,
            cost: 100.0,
        };
        let sample = |parse_ns: u64, draw_ns: u64| SvgSample {
            bytes: 4_000,
            work: 500,
            style: 3,
            cost: 300,
            parse: Duration::from_nanos(parse_ns),
            draw: Duration::from_nanos(draw_ns),
        };
        // Parse: 1000 + 4000 + 5000 + 3000 = 13 µs; draw: 2000 + 30000 + 5000
        // = 37 µs (the style is read in the parse only).
        let parse = Duration::from_nanos(13_000).mul_f64(SVG_SLACK) + SVG_FLOOR;
        let draw = Duration::from_nanos(37_000).mul_f64(SVG_SLACK) + SVG_FLOOR;
        let ns = |d: Duration| d.as_nanos() as u64;
        assert_eq!(svg_overrun(&rates, &sample(ns(parse), ns(draw))), None);
        let over = svg_overrun(&rates, &sample(ns(parse) + 1, 0)).expect("parse over");
        assert!(over.starts_with("the parse took"), "{over}");
        let over = svg_overrun(&rates, &sample(0, ns(draw) + 1)).expect("draw over");
        assert!(over.starts_with("the draw took"), "{over}");
    }

    /// A sample whose stages all finish within `SVG_FLOOR` never overruns,
    /// at any rates (so the target skips calibrating for it); one past it
    /// may.
    #[test]
    fn samples_within_the_floor_never_overrun() {
        let slowest = SvgRates {
            base_parse: 0.0,
            base_draw: 0.0,
            byte: 0.0,
            work: 0.0,
            style: 0.0,
            cost: 0.0,
        };
        let within = SvgSample {
            bytes: 1 << 16,
            work: 1 << 20,
            style: 1 << 20,
            cost: 1 << 20,
            parse: SVG_FLOOR,
            draw: SVG_FLOOR,
        };
        assert!(!svg_may_overrun(&within));
        assert_eq!(svg_overrun(&slowest, &within), None);
        for past in [
            SvgSample {
                parse: SVG_FLOOR + Duration::from_nanos(1),
                ..within
            },
            SvgSample {
                draw: SVG_FLOOR + Duration::from_nanos(1),
                ..within
            },
        ] {
            assert!(svg_may_overrun(&past));
            assert!(svg_overrun(&slowest, &past).is_some());
        }
    }

    /// The references measure every rate: none falls back to the minimum,
    /// and the fastest of two samples keeps each stage's faster time.
    #[test]
    fn the_rates_are_measured_on_their_references() {
        let rates = super::svg_rates();
        for (name, rate) in [
            ("byte", rates.byte),
            ("work", rates.work),
            ("style", rates.style),
            ("cost", rates.cost),
        ] {
            assert!(rate > 0.01, "{name}: {rate} ({rates:?})");
        }
        let a = SvgSample {
            parse: Duration::from_millis(1),
            draw: Duration::from_millis(9),
            ..SvgSample::default()
        };
        let b = SvgSample {
            parse: Duration::from_millis(5),
            draw: Duration::from_millis(2),
            ..SvgSample::default()
        };
        assert_eq!(
            a.fastest(b),
            SvgSample {
                parse: Duration::from_millis(1),
                draw: Duration::from_millis(2),
                ..SvgSample::default()
            }
        );
    }

    /// Text is outside the icon subset (ADR 0051): the harness reaches its
    /// refusal, never a text path (bug_0204's pattern on text, bug_0221).
    #[test]
    fn the_harness_refuses_text() {
        let label = super::svg(svg("<text y='40' font-size='32'>A</text>").as_bytes());
        assert!(
            label.as_ref().is_err_and(|err| err.contains("subset")),
            "{label:?}"
        );
    }

    /// The inputs behind U24 and the CSS panics (U45, U49) are refused
    /// before the code that panicked on them runs; the input behind U20
    /// (an `feTurbulence` filter) is outside the subset.
    #[test]
    fn known_upstream_panics_are_refused() {
        // One pair: enough to pass the extent. The harness's budget refuses
        // its edges' rows first (bug_0230); the loader's reaches the extent.
        let arcs = "A1e9 1e9 0 1 1 1e9 0 A1e9 1e9 0 1 1 0 0 ";
        let u24 = svg(&format!("<path d='M0 0 {arcs}'/>"));
        let err = super::svg(u24.as_bytes()).expect_err("U24");
        assert!(err.contains("too expensive"), "U24: {err}");
        let err = crate::svg::rasterize(u24.as_bytes(), 1.0, crate::svg::Limits::DEFAULT)
            .map(|raster| raster.cost)
            .expect_err("U24 at the loader's limits")
            .to_string();
        assert!(err.contains("too far outside the image"), "U24: {err}");
        let u20 = svg(
            "<filter id='f'><feTurbulence baseFrequency='1e20'/></filter><rect width='64' height='64' filter='url(#f)'/>",
        );
        let err = super::svg(u20.as_bytes()).expect_err("U20");
        assert!(err.contains("subset"), "U20: {err}");
        // bevy_markup's CSS parser (ADR 0048) refuses the inputs that
        // panicked lightningcss (U45, U49): no panic, the declaration drops.
        for css in [
            "p { color: hsl(1e39 50% 50%) }",
            "p { opacity: min(1, NaN) }",
        ] {
            assert!(super::cascade(css).is_ok(), "{css}");
        }
    }
}
