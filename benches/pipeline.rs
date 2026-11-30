//! Pipeline benchmarks (ADR 0018): where a content change spends its
//! time. Criterion measures three things:
//!
//! - **render**: Tera rendering the synthetic document (the crate's
//!   `HtmlTemplate::render` is a pass-through over this for `.html` —
//!   render, then the Markdown branch skipped — so `tera` is measured
//!   directly; `HtmlTemplate` has no public constructor);
//! - **parse**: `HtmlDocument::parse` (the `tl` stage);
//! - **frame** workloads: one `app.update()` per iteration over a headless
//!   app (the `tests/common` layout composition, without schedule
//!   shuffling):
//!   - `idle` — the render is identical: skipped (0009's "nothing
//!     changing" column);
//!   - `changing` — one templated value and one templated color differ:
//!     the whole render/parse/cascade runs, the diff is one paragraph, and
//!     the color change keeps a transition entry advancing every frame;
//!   - `rebuilding` — every paragraph templated: the whole document
//!     re-collected;
//!   - `localized` — every paragraph is a `data-l10n-id` message whose
//!     arg changes per frame (the Fluent stage);
//!   - `markdown` — a `.md` template with Markdown `markdown: true` Fluent
//!     values (the pulldown-cmark stage, per frame).
//!
//! The markup and stylesheet are a kitchen sink (fonts via registered
//! families, a grid, a flex row, `var()` + `calc()`, a transition,
//! positioning, a `border-image` frame) so the cascade's mapping arms run.
//! The same suite runs under Divan as `benches/pipeline-divan.rs` (ADR
//! 0019, allocation counts) — both measure `benches/shared.rs`.
//!
//! These are 0009's throwaway-benchmark method, formalized — the numbers
//! 0017 has to beat.
//!
//! Run: `cargo bench` (or `cargo bench --bench pipeline`). Criterion saves
//! per-benchmark baselines under `target/criterion/` (gitignored) and
//! flags regressions on the next run.

use bevy_markup::prelude::{DefaultStylesheet, Stylesheet};
use bevy_markup::template::HtmlDocument;
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;

mod shared;

use shared::{
    CANVAS_COUNTS, SIZES, WINDOWED_ROWS, WORLD_ANCHOR_COUNTS, bench_app, bench_app_canvases,
    bench_app_loading, bench_app_theme_swap, bench_app_windowed, bench_app_world_anchored,
    nudge_world_targets, rendered, set_n, set_scroll_y,
};

fn render_and_parse(c: &mut Criterion) {
    let mut group = c.benchmark_group("render");
    for size in SIZES {
        let source = shared::workload_page(size, "rebuilding");
        group.throughput(Throughput::Elements(size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, _| {
            b.iter(|| black_box(shared::one_off(&source, &shared::context(0))))
        });
    }
    group.finish();

    // ADR 0053: the per-frame cost — compiled once, rendered per iteration —
    // with the default step/output limits.
    let mut group = c.benchmark_group("render-compiled");
    let limits = bevy_markup::tpl::RenderLimits::default();
    for size in SIZES {
        let source = shared::workload_page(size, "rebuilding");
        let context = shared::context(0);
        group.throughput(Throughput::Elements(size as u64));
        let set = shared::compiled(&source);
        group.bench_with_input(BenchmarkId::new("bounded", size), &size, |b, _| {
            b.iter(|| black_box(shared::render(&set, &context, limits)))
        });
        let macro_set = shared::compiled_macros(size);
        group.bench_with_input(BenchmarkId::new("macros", size), &size, |b, _| {
            b.iter(|| black_box(shared::render(&macro_set, &context, limits)))
        });
    }
    group.finish();

    let mut group = c.benchmark_group("parse");
    for size in SIZES {
        let html = rendered(&shared::workload_page(size, "rebuilding"));
        group.throughput(Throughput::Elements(size as u64));
        group.bench_with_input(BenchmarkId::from_parameter(size), &size, |b, _| {
            // `parse` takes the string; the clone is excluded with a batch.
            b.iter_batched(
                || html.clone(),
                |html| black_box(HtmlDocument::parse(html)),
                criterion::BatchSize::SmallInput,
            );
        });
    }
    group.finish();

    // ADR 0048: CSS stylesheet parser on a ~240-rule modern sheet.
    let css = shared::large_css();
    let mut group = c.benchmark_group("css_parse");
    group.throughput(Throughput::Bytes(css.len() as u64));
    group.bench_function("large_sheet", |b| {
        b.iter(|| black_box(Stylesheet::check(&css).unwrap()))
    });
    group.finish();
}

fn frames(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");

    // The kitchen-sink workloads at both sizes; the specialized ones at
    // 600 (the largest document, where per-frame cost matters).
    for size in SIZES {
        // Idle: nothing changes — the render is identical, everything
        // skipped (0009's "nothing changing" column).
        let idle_files = shared::frame_files(size, "idle");
        let files = shared::borrowed(&idle_files);
        let (mut app, _root) = bench_app(&files);
        group.throughput(Throughput::Elements(size as u64));
        group.bench_function(BenchmarkId::new("idle", size), |b| {
            b.iter(|| black_box(app.update()))
        });

        // Changing: one value and one templated color differ — full
        // render/parse/cascade, a tiny diff, a transition entry advancing
        // every frame (0009's method: "one templated value changing per
        // frame", plus the advance system's active path).
        let changing_files = shared::frame_files(size, "changing");
        let files = shared::borrowed(&changing_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("changing", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // Changing, nested: the same inside one container (bug_0150).
        let nested_files = shared::frame_files(size, "changing-nested");
        let files = shared::borrowed(&nested_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("changing-nested", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // Rebuilding: every paragraph templated — a whole-document diff.
        let rebuilding_files = shared::frame_files(size, "rebuilding");
        let files = shared::borrowed(&rebuilding_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("rebuilding", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // Selectors (ADR 0034): a selector-heavy sheet over nested cards,
        // the whole document re-collected — the matcher's workload.
        let selector_files = shared::frame_files(size, "selectors");
        let files = shared::borrowed(&selector_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("selectors", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // The matcher under specific loads (ADR 0050): long ancestor
        // chains of near-misses, long sibling lists, functional
        // pseudo-classes.
        for workload in [
            "selectors-deep",
            "selectors-siblings",
            "selectors-functional",
        ] {
            let workload_files = shared::frame_files(size, workload);
            let files = shared::borrowed(&workload_files);
            let (mut app, root) = bench_app(&files);
            let mut n = 0_i64;
            group.bench_function(BenchmarkId::new(workload, size), |b| {
                b.iter(|| {
                    n += 1;
                    set_n(&mut app, root, n);
                    black_box(app.update())
                })
            });
        }
    }

    // Localized (the Fluent stage) and markdown (the pulldown-cmark
    // stage): every paragraph a data-l10n-id message whose arg changes per
    // frame — at both sizes.
    for size in SIZES {
        let localized_files = shared::specialized_files(size, "localized");
        let files = shared::borrowed(&localized_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("localized", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // First-class Fluent in `tpl` (ADR 0053): same N rows rendered via
        // `{{ t("row", i=i, n=n) }}` in Render instead of `data-l10n-id` + JSON
        // `data-l10n-args` in Localize.
        let localized_tpl_files = shared::specialized_files(size, "localized-tpl");
        let files = shared::borrowed(&localized_tpl_files);
        let (mut app, root) = bench_app(&files);
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("localized_tpl", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // Markdown: a `.md` template (converted at render) whose Fluent
        // values are Markdown too (converted at localize, `markdown: true`).
        let markdown_files = shared::specialized_files(size, "markdown");
        let files = shared::borrowed(&markdown_files);
        let (mut app, root) = bench_app_loading(&files, shared::template_path("markdown"));
        let mut n = 0_i64;
        group.bench_function(BenchmarkId::new("markdown", size), |b| {
            b.iter(|| {
                n += 1;
                set_n(&mut app, root, n);
                black_box(app.update())
            })
        });

        // Theme swap: swap `DefaultStylesheet` between two loaded sheets every
        // frame — full-tree in-place restyle (`HtmlUiRestyled`, 0 spawns).
        let (mut app, theme_a, theme_b) = bench_app_theme_swap(size);
        let mut flip = false;
        group.bench_function(BenchmarkId::new("theme_swap", size), |b| {
            b.iter(|| {
                flip = !flip;
                app.world_mut().resource_mut::<DefaultStylesheet>().0 = Some(if flip {
                    theme_b.clone()
                } else {
                    theme_a.clone()
                });
                black_box(app.update())
            })
        });
    }

    // Windowed / virtualized scrolling (ADR 0031) over 2,000 fixed-height rows:
    // steady micro-scroll inside the margin vs boundary-crossing scroll.
    {
        let (mut app, root) = bench_app_windowed(WINDOWED_ROWS);
        set_scroll_y(&mut app, root, 200.0);
        for _ in 0..5 {
            app.update();
        }
        let mut step = 0_u32;
        group.bench_function(BenchmarkId::new("windowed_steady", WINDOWED_ROWS), |b| {
            b.iter(|| {
                step = step.wrapping_add(1);
                set_scroll_y(&mut app, root, 200.0 + (step % 2) as f32);
                black_box(app.update())
            })
        });

        let (mut app, root) = bench_app_windowed(WINDOWED_ROWS);
        let mut y = 0.0_f32;
        group.bench_function(BenchmarkId::new("windowed_scroll", WINDOWED_ROWS), |b| {
            b.iter(|| {
                y = (y + 200.0) % 40_000.0;
                set_scroll_y(&mut app, root, y);
                black_box(app.update())
            })
        });
    }

    // World-anchored HUD markers (`HtmlWorldAnchor` / `place_world_anchored`).
    for count in WORLD_ANCHOR_COUNTS {
        let (mut app, targets) = bench_app_world_anchored(count);
        let mut phase = 0.0_f32;
        group.bench_function(BenchmarkId::new("world_anchored", count), |b| {
            b.iter(|| {
                phase += 0.1;
                nudge_world_targets(&mut app, &targets, phase);
                black_box(app.update())
            })
        });
    }

    // Multi-canvas steady-state `sync_canvases` (ADR 0041).
    for count in CANVAS_COUNTS {
        let mut app = bench_app_canvases(count);
        group.bench_function(BenchmarkId::new("canvases", count), |b| {
            b.iter(|| black_box(app.update()))
        });
    }

    group.finish();
}

criterion_group!(benches, render_and_parse, frames);
criterion_main!(benches);
