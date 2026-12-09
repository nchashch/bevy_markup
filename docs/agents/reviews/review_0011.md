# review_0011 — Performance profiling & optimization review 2026-12-09

| Field | Value |
|---|---|
| ID | review_0011 |
| Commit reviewed | `a7136b4dc1200c3fe7265e5e36243205e94cc6e3` |
| Reviewer | Gemini |
| Toolchain | rustc 1.99.1 (58cf8f9c3 2026-10-13), Linux 7.2.14-arch1-1 x86_64 |
| Scope | End-to-end performance profiling of asset load time (`.html`/`.md` templates, `.css` stylesheets, `.ftl.ron` Fluent bundles, `.svg` icons/sheets) and runtime frame execution (`render_templates`, `localize`, `build_html_ui`, `pair_trees_into`, `collect_items`, `HtmlStyles`, `update_children`, `tpl::eval`, and Bevy layout/text interaction) |
| Result | Eleven confirmed optimization opportunities (`P01`–`P07`, `P09`–`P12`: seven high-impact, four medium-impact) and one disproved hypothesis (`P08`) |
| Changes | Report + Block 1 (`P01`–`P04`), Block 2 (`P05`–`P07`), and Block 3 (`P09`–`P12`) implemented and verified with before/after measurements (all 11 confirmed opportunities) |

## Coverage and method

Measured release-mode CPU time and heap allocations across four complementary tools to corroborate every bottleneck before making changes:

1. **Divan benchmarks with `AllocProfiler`** (`cargo bench --bench pipeline-divan` and `cargo bench --features fuzzing --bench svg-divan`): wall-clock median/mean plus per-iteration allocations (`alloc` on calling thread and `dealloc` across dropped worker-thread allocations).
2. **Hotpath timing and `hotpath-alloc`** (`examples/testbench` across 9 scenarios and `examples/demo`, release, `--features hotpath,svg` and `--features hotpath-alloc,svg`, `--no-render`): exact per-function execution time and exclusive allocation bytes in the real Bevy multi-threaded frame loop.
3. **Linux `perf record -e cpu-clock:u`** (flat user-space samples at 999 Hz on `big-document`, `all-dirty`, and `localized` — `kernel.perf_event_paranoid = 2` disallows `-g` call graphs): symbol-level CPU attribution separating Bevy (`taffy`, `parley`, `fontique`) from `bevy_markup` and its dependencies (`tl`, `htmlize`, `pulldown_cmark`, `serde_json`, `Sip13Rounds`, `hashbrown`).
4. **Isolated release load-time and micro-stage benchmarks** (temporary unit test harness run under `cargo test --release --lib`, deleted after measurement): timed every `AssetLoader` sub-stage and suspected hot function in isolation.

## Baseline measurements (`a7136b4`)

### Asset load time

| Asset type & fixture | Sub-stage | Median | P95 | Notes |
|---|---|---:|---:|---|
| **CSS** `menu/style.css` (3.4 KB) | `nesting_over_limit` | 9.62 µs | 11.57 µs | 25% of CSS load |
| | `parse_sheet` | 29.44 µs | 32.67 µs | 74% of CSS load |
| | `image_urls` + `custom_image_urls` + `var_names` | 0.37 µs | 0.38 µs | 1% |
| | `HtmlStyles::from_sheet` *(currently per-build)* | 2.25 µs | 2.46 µs | |
| **CSS** `selector_css` (95 rules, 5.7 KB) | `nesting_over_limit` | 26.91 µs | 28.54 µs | 21% of CSS load |
| | `parse_sheet` | 103.88 µs | 121.82 µs | 79% of CSS load |
| | `HtmlStyles::from_sheet` *(currently per-build)* | 3.30 µs | 3.34 µs | |
| **CSS** `large_css` (248 rules, 22.6 KB) | `nesting_over_limit` | 99.38 µs | 107.25 µs | 22% of CSS load |
| | `parse_sheet` | 343.38 µs | 350.08 µs | 77% (Divan total: **452.3 µs**, **4,351 allocs / 358 KB**) |
| | `image_urls` + `custom_image_urls` + `var_names` | 2.00 µs | 2.04 µs | |
| | `HtmlStyles::from_sheet` *(currently per-build)* | 12.58 µs | 12.71 µs | |
| **HTML** `grid.html` (6.0 KB) | `resolve_references` / `TemplateSet::add` | 4.00 µs / 31.58 µs | 4.03 µs / 33.60 µs | ~350 MB/s |
| **HTML** 200-row static (23.2 KB) | `resolve_references` / `TemplateSet::add` | 10.37 µs / 56.75 µs | 10.39 µs / 58.50 µs | |
| **Markdown** `reader.md` (1.1 KB) | `resolve_references` (`code_ranges`) | 14.81 µs | 15.31 µs | **46%** of load |
| | `md::to_html_template` / `TemplateSet::add` | 15.48 µs / 1.62 µs | 16.15 µs / 1.75 µs | 49% / 5% |
| **Markdown** indented 100 sections (17.3 KB) | `resolve_references` (`code_ranges`) | 467.99 µs | 529.43 µs | **40%** of load |
| | `md::to_html_template` / `TemplateSet::add` | 649.30 µs / 65.81 µs | 813.13 µs / 66.90 µs | 55% / 5% |
| **Markdown** indented 500 sections (88.1 KB) | `resolve_references` (`code_ranges`) | 2.34 ms | 2.36 ms | **39%** of load |
| | `md::to_html_template` / `TemplateSet::add` | 3.33 ms / 329.59 µs | 3.81 ms / 344.27 µs | 55% / 6% |
| **Fluent** `demo ui.ftl` (3.3 KB) | `ftl::parse` / `Bundle` / `markdown: true` cache | 6.37 µs / 1.99 µs / 16.92 µs | 7.32 µs / 2.12 µs / 18.26 µs | cache = 67% |
| **Fluent** 200 messages (15.2 KB) | `ftl::parse` / `Bundle` / `markdown: true` cache | 69.72 µs / 13.85 µs / 157.29 µs | 76.05 µs / 14.44 µs / 161.97 µs | cache = 65% |
| **Fluent** 1,000 messages (77.0 KB) | `ftl::parse` / `Bundle` / `markdown: true` cache | 359.78 µs / 76.28 µs / 741.24 µs | 423.46 µs / 83.17 µs / 747.35 µs | cache = 63% |
| **SVG** `icon` (`svg-divan`) | `depth` / `parse` / `draw_1x` / `draw_2x` | 1.41 / 3.02 / 7.34 / 24.62 µs | — | |
| **SVG** `illustration` (`svg-divan`) | `depth` / `parse` / `draw_1x` / `draw_2x` | 34.46 µs / 121.5 µs / 2.65 ms / 8.37 ms | — | `draw` = 94–98% |
| **SVG** `sheet` (`svg-divan`) | `depth` / `parse` / `draw_1x` / `draw_2x` | 654 µs / 1.83 ms / 8.74 ms / 30.46 ms | — | `draw_1x` = 13.9 MB, `draw_2x` = 45.2 MB |

*(Note: disk-backed `load_template` under `hotpath-alloc` reports ~8.0 MB per file vs ~0 KB on `MemoryAssetReader`; that 8 MiB allocation is Bevy's `FileAssetReader` / `blocking::Unblock` pipe buffer, not `bevy_markup`.)*

### Runtime execution — Divan (`pipeline-divan`)

| Benchmark | Size 120 (median) | Size 600 (median) | Notes |
|---|---:|---:|---|
| `render_compiled_bounded` | 4.52 µs | 20.91 µs | 5 allocs / 530 B at 600 |
| `render_compiled_macros` | 26.04 µs | **128.2 µs** | **3,007 allocs / 442.4 KB** at 600 (5 allocs/row) |
| `parse` (`HtmlDocument::parse`) | 9.33 µs | 39.96 µs | 7 allocs / 41.1 KB at 600 |
| `css_parse` (`large_css`) | — | **452.3 µs** | **4,351 allocs / 358 KB** |
| `idle` | 113.1 µs | 193.9 µs | Bevy baseline |
| `changing` (1 counter changes) | 481.8 µs | **1.529 ms** | |
| `changing_nested` (wrapped in 1 `<div>`) | 675.3 µs | **2.406 ms** | **+877 µs** over `changing` for one container |
| `rebuilding` (all rows change) | 1.999 ms | **9.484 ms** | 5,609 deallocs / 2.41 MB/frame |
| `selectors` | 1.211 ms | **5.241 ms** | |
| `selectors_deep` | 1.035 ms | **4.989 ms** | |
| `selectors_functional` | 1.260 ms | **5.327 ms** | |
| `selectors_siblings` | 1.254 ms | **7.870 ms** | |
| `localized` | 799.3 µs | **3.358 ms** | 12,735 deallocs / 3.15 MB/frame |
| `localized_tpl` | 2.783 ms | **13.86 ms** | Uses `row-n` (interpolates `$n` → Parley re-shapes 600 bold rows) |
| `markdown` | 3.651 ms | **18.91 ms** | |
| `theme_swap` | 1.993 ms | **9.601 ms** | |
| `windowed_steady` / `windowed_scroll` | 106.7 µs | 3.363 ms | 2,000 rows |
| `hover_stable` / `hover_flicker` | 245.7 / 245.7 µs | 451 / 456 µs | |
| `focus_navigation` / `anchored` | 119.4 / 132.6 µs | 226.8 / 229.1 µs | |
| `world_anchored` (50 / 200) | 115.6 µs | 169.5 µs | |
| `canvases` (4 / 16) | 95.0 µs | 105.5 µs | |

### Runtime execution — Hotpath (`testbench`, release, `--no-render`)

| Scenario | `build_html_ui` | `pair_trees_into` | `collect_items` | `HtmlStyles::get_with` | `update_children` | `render_templates` | `localize` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `big-document` (1,000 rows, 1% churn, 98% reused) | **2.40 ms** (2.0 MB excl.) | **889 µs** (1.3 MB) | **740 µs** (5.8 MB) | 527 ns × 91/f | 237 µs (450 KB) | 327 µs (3.0 MB) | 44 µs |
| `all-dirty` (500 rows, 1,500 els) | **4.26 ms** (4.0 MB excl.) | — | **2.84 ms** (9.2 MB) | **327 ns × 3,000/f** (4.6 MB) | 288 µs (447 KB) | 189 µs (1.5 MB) | 27 µs |
| `restyle-storm` (500 rows, 1,500 els) | **4.22 ms** | — | **2.96 ms** | **325 ns × 3,000/f** | 301 µs | 187 µs | 23 µs |
| `localized` (500 rows, `markdown: true`) | **5.85 ms** (3.4 MB excl.) | — | **4.88 ms** (15.2 MB) | **214 ns × 5,000/f** (4.5 MB) | 94 µs | 213 µs (1.7 MB) | **1.16 ms** (`md::to_html` 8.0 MB) |
| `many-uis` (500 UIs, 1 updates/f) | **166 µs** (152 KB) | 5.4 µs | 18.5 µs | 510 ns | 1.8 µs | 13 µs | 4.9 µs |
| `selector-list` (500 rows, 98% reused) | **1.57 ms** | **552 µs** | **645 µs** | 728 ns | 121 µs | 274 µs | 25 µs |
| `markdown` (500 rows, 2,001 els) | **1.97 ms** (3.2 MB excl.) | **815 µs** (1.3 MB) | **674 µs** (5.9 MB) | 404 ns | 88 µs | 277 µs (3.0 MB) | 37 µs |
| `calc-layout` (500 rows) | **856 µs** | 304 µs | 354 µs | 399 ns | 43 µs | 147 µs | 16 µs |

### Micro-stage baselines (600 rows, release)

| Operation | Median | P95 |
|---|---:|---:|
| `normalize_self_closing` (65.8 KB HTML) | 18.56 µs | 19.33 µs |
| `HtmlDocument::parse` (65.8 KB HTML) | 74.13 µs | 77.01 µs |
| `decode_attribute` × 600 (plain / with `&quot;`) | 1.85 µs / 54.12 µs | 1.85 µs / 55.82 µs |
| `HtmlStyles::get` × 600 (cache HIT) | **61.72 µs** (103 ns/hit) | 63.07 µs |
| `HtmlStyles::get` × 600 (cache MISS, 248 rules) | **1.14 ms** (1.90 µs/miss) | 1.15 ms |
| `ftl::Bundle::format` × 600 (reusing `Args`) | 83.57 µs | 86.96 µs |
| `ftl::Bundle::format` + `md::to_html` × 600 | 537.14 µs | 543.39 µs |
| `serde_json::from_str` × 600 (`data-l10n-args`) | 44.44 µs | 46.24 µs |
| `tpl::render` (600 rows) | 23.85 µs | 23.96 µs |

---

## Findings

Findings use stable IDs `P01`–`P12`, ordered by expected impact within each category.

### P01 · high · Runtime · Unconditional `sibling_positions`, `sibling_list`, `sibling_states`, and `sibling_change` work

**Location:** `src/build/collect.rs:492-493`, `:553-677`, `:1154-1155`, `:1174-1175`; `src/build/text.rs:132`, `:146`, `:402`, `:416`; `src/build/skeleton.rs:419-424`.

At every container level (document root, every container element, and every translated fragment) and inside every text block (`push_content_runs`, `push_runs`), the collector unconditionally runs:
1. `sibling_positions(&children, ctx)` — allocates `tags: Vec`, `names: Vec<String>` (a heap-allocated lowercase tag name per sibling), and three `HashMap`s (`totals`, `seen`, `out`).
2. `sibling_list(&children, &positions, ctx)` — calls `element_of(tag)` on **every** sibling (parsing `id`, `class`, and all `data-*` attributes via `htmlize`) and wraps them in `Rc<SiblingList>` (hashing prefix hashes with SipHash).

This runs even when:
- the stylesheet has **no** sibling combinators (`!reads.siblings()`),
- the stylesheet has **no** structural pseudo-classes (`!reads.subject_position && !reads.context_position`),
- a `<p>` element has **zero** element children (only raw text), or
- 98% of the siblings will immediately hit `try_reuse_cached` and skip collection.

Similarly, in `skeleton::pair_node`, `sibling_change(...)` runs `tag_equal` on every child a second time even when `!reads.sibling_dependent()`, only for `unclean_siblings` to return immediately on `Task::Complete`.

**Evidence:** `changing/600` (1.53 ms) → `changing_nested/600` (2.41 ms) adds **+877 µs** solely from wrapping 600 reused rows in one `<div>`; `big-document` spends **740 µs and 5.8 MB/frame** in `collect_items` despite 98% reuse and only 48 µs/frame in `HtmlStyles::get_with`; `perf` shows `sibling_positions` (0.31%), `SiblingList::new` (0.12%), `sibling_list` (0.10%), and `element_of` (0.42%) among the top `bevy_markup` symbols.

**Fix direction:**
- Extend `SelectorReads` with `empty` and `focus_within` bits (or track all `Position`-reading selectors) so we know precisely when `Position` fields are read.
- Only build `sibling_list` when `reads.siblings()` is true (passing `None` otherwise — `ElementState::previous_siblings` is already `Option`).
- Only build `sibling_positions` when `reads.needs_position()` is true (or skip when there are no element children; even when needed, skip allocating `Vec<String>` for lowercase names when `type_index`/`type_count` are not read, or store `Cow`/lowercase only once).
- In `text.rs`, skip `sibling_states` entirely when a node's children contain no `tl::Node::Tag` (the common case for `<p>text</p>`).
- In `skeleton::pair_node`, skip `sibling_change` (returning `SiblingChange::Same`) whenever `!reads.sibling_dependent()`.

---

### P02 · high · Runtime · Duplicate `HtmlStyles::get_with` per element, allocating cache hits, SipHash-1-3, and 5-Vec inline-style path

**Location:** `src/build/style.rs:283-372`, `:421-446`, `:475-600`; `src/build/collect.rs`; `src/cascade.rs:1312`, `:1417-1545`.

Four compounding costs in the cascade lookup:
1. **Called 2× per element:** `collect_node` calls `styler.style_of(...)` (which calls `styles.get_with(...)` and discards `ElementStyle`), then immediately calls `styler.box_of(...)` (which calls `styles.get_with(...)` a second time on the exact same element). Hotpath confirms `599,342` `get_with` calls vs `299,657` `style_of` calls on `all-dirty` (exact 2:1 ratio). Inline runs/images do the same via `run_extras` and `image_size`.
2. **Cache hits allocate and clone:** `HtmlStyles::get` builds an owned tuple key `(element.tag.clone(), element.id.clone(), element.classes.clone(), pseudo, ancestor_hash, state_hash)` **before** probing the cache, and clones the entire `ElementStyle` (`LayoutDecl` + `Vec`s) on every hit (`61.7 µs` per 600 cache hits = **103 ns/hit**; **4.6 MB/frame** in `all-dirty`).
3. **SipHash-1-3 re-hashes the full ancestor chain on every child:** `HtmlStyles::get` creates a fresh `std::collections::hash_map::DefaultHasher::new()` (SipHash-1-3) **per ancestor** on every element lookup, plus another for `state`. `Sip13Rounds::write` is the **#1 `bevy_markup` CPU symbol** in `perf` (**1.87%** of total app CPU in `localized`, **0.78%** in `all-dirty`).
4. **Inline `style="..."` allocates 5 temporary `Vec`s:** `HtmlStyles::get_with` collects `matching: Vec`, partitions into `(important, normal)`, then flattens each into two more `Vec`s — even though `self.rules` is already sorted with `rank.0 == false` (normal) before `rank.0 == true` (`!important`).

**Fix direction:**
- Return `Rc<ElementStyle>` from `HtmlStyles::get` / `get_with` (refcount bump on hit instead of cloning `ElementStyle` / `LayoutDecl`).
- Add a combined `Styler::resolve_declared` (or pass `&ElementStyle` into `style_from_declared` / `box_from_declared` / `run_extras_from_declared` / `image_size_from_declared`) so each element calls `get_with` **once** instead of 2–3×.
- Probe `HtmlStyles::cache` using a zero-allocation borrowed lookup key (via `hashbrown::HashTable` or a custom `CacheKey` + `Equivalent` / manual hash lookup) so cache hits allocate **0 bytes**.
- Replace `std::collections::hash_map::DefaultHasher` in `cascade.rs` (and `SiblingList`) with `bevy_platform::hash::FixedHasher` (foldhash), and precompute/cache each ancestor's hash (or cumulative chain hash) once when pushing onto `chain` rather than re-hashing every ancestor on every child.
- In `get_with` (inline style path), partition the sorted `self.rules` slice at the first `!important` rule (`partition_point(|r| !r.rank.0)`) and iterate normal rules → `&block.normal` → important rules → `&block.important` with **0 allocations**.

---

### P03 · high · Runtime · Duplicate `HtmlDocument::parse` in `queue_skeleton_update`, `Vec<usize>` paths in `spec_table`, and `pair_trees_into` overhead

**Location:** `src/build/skeleton.rs:25-48`, `:111-152`, `:159-198`, `:307-489`, `:500-598`, `:618-665`; `src/html.rs:58-70`, `:364-374`; `src/build/mod.rs`.

1. **Duplicate HTML parse every content frame:** `queue_skeleton_update` clones the full rendered HTML `String` and calls `HtmlDocument::parse(s)` a **second time** (`normalize_self_closing` + `tl::parse_owned` — **74 µs** on 600 rows, ~130 µs on 1,000 rows) just to store the previous document in `Skeleton`, because `HtmlDocument` wasn't shared via `Arc`.
2. **3,000 `Vec<usize>` allocations per frame in `spec_table`:** `spec_table(&specs)` allocates a heap `Vec<usize>` path for every node in the spec tree and inserts into an un-sized `HashMap`, even though `SpecNode` already wraps `Arc<NodeSpec>`.
3. **`pair_trees_into` takes 889 µs/frame (37% of `build_html_ui`) on `big-document`:**
   - `tag_equal` calls `attributes.iter().count()` and `attributes.iter().all(...)` (each allocating a `Box<dyn Iterator>` in `tl`).
   - Identical subtrees (`old_tag.raw().as_bytes() == fresh_tag.raw().as_bytes()`) still run full attribute comparison.
   - `align_siblings` allocates a `Vec` even when `old.len() == fresh.len()`.
   - `pairing`, `reverse`, `clean`, and `spec_table` start at capacity 0 and rehash repeatedly (`0.40%` total app CPU in `RawTable::reserve_rehash`).

**Fix direction:**
- Share `HtmlDocument` via `Arc<HtmlDocument>` (keeping `RenderedHtml::Ready(Arc<HtmlDocument>)` or storing `Arc` inside `HtmlDocument` so public `HtmlDocument` stays `Clone`-friendly without breaking the public API!). Wait: keeping `RenderedHtml::Ready(HtmlDocument)` unchanged and storing `Arc<HtmlDocumentInner>` inside `HtmlDocument` preserves 100% public API compatibility AND makes cloning `HtmlDocument` into `Skeleton` a single atomic refcount bump!
- Change `Skeleton::table` from `HashMap<tl::NodeHandle, Vec<usize>>` to `HashMap<tl::NodeHandle, Arc<NodeSpec>>`, eliminating all `Vec<usize>` allocations and path traversal.
- Pre-size `pairing`, `reverse`, `clean`, and `table` from the previous `skeleton.table.len()`.
- Short-circuit `tag_equal` with `old.raw().as_bytes() == fresh.raw().as_bytes()` (and avoid calling `attributes.iter().count()` separately where possible); avoid allocating a `Vec` in `align_siblings` when `old.len() == fresh.len()`.

---

### P04 · high · Runtime + Load · Rebuilding `HtmlStyles` per build/restyle and linear rule scan on cache misses

**Location:** `src/cascade.rs:1328-1403`, `:1470-1479`, `:1521-1542`; `src/style.rs:230-260`, `:317-356`; `src/build/mod.rs:417-420`.

- `HtmlStyles::from_sheet(&sheet)` runs from scratch on **every build or restyle of every `HtmlUi`** (12.6 µs on `large_css`), re-validating selectors through `Selector::from_parsed`, cloning every `--custom-property` into a fresh `HashMap`, sorting `rules`, and recomputing `pseudo_rules` and `reads`.
- On every cache miss, `HtmlStyles::get` linearly tests **every rule** in `self.rules` (`HtmlStyles::get` × 600 cache misses on `large_css`'s 248 rules takes **1.14 ms** = 1.90 µs/element).

**Fix direction:**
- Precompile the sorted `Rule` table, `variables`, `pseudo_rules`, `reads`, and subject-selector index buckets (`by_id`, `by_class`, `by_tag`, `universal`) **once** inside `StylesheetLoader::load` and store it on `Stylesheet` (keeping `Selector`'s flat `Simple::Combinator` representation).
- Each `HtmlStyles` created per build then borrows `&CompiledSheet` in O(1) with zero setup work or allocations, and cache misses only test candidate rules from the element's matching `id` / `classes` / `tag` / `universal` buckets (sorted by `rank` when merging buckets).

---

### P05 · high · Runtime · `localized` / `markdown: true` allocations (`md::to_html`, `strip_isolates`, DOM scan when no `data-l10n-id`, double `data-l10n-args` decoding)

**Location:** `src/l10n.rs:311-355`, `:439-469`, `:790-844`; `src/md.rs:83`; `src/custom_elements.rs:94-104`.

- `md::to_html` instantiates a fresh `pulldown_cmark::Parser` allocating **16.6 KB per call** (**805 MB / 100 frames** on `localized` for 30-byte strings).
- `strip_isolates` allocates a new `String` and iterates char-by-char on every formatted message even though ADR 0054's formatter never inserts U+2068/U+2069.
- `resolve_all` walks the entire 3,000-node DOM on every frame even when the template contains no `data-l10n-id` attributes (**44.5 µs/frame** wasted on `big-document`), and allocates an owned `String` for `id` via `.into_owned()`.
- `custom_elements::dataset` decodes `data-l10n-args` with `htmlize` a second time during `element_of`, contributing to `htmlize` taking **1.32% of total app CPU** in `localized`.

**Fix direction:** Fast-path `strip_isolates` when `!text.contains(['\u{2068}', '\u{2069}'])`; fast-path `md::to_html` for plain strings containing no Markdown syntax characters; skip `resolve_all` when `!document.source().contains("data-l10n-id")` (using `memmem`/substring check); borrow `id` as `Cow<str>` in `resolve_all`.

---

### P06 · high · Load Time · Double Markdown compilation in `.md` template loader (~40% of load time)

**Location:** `src/template.rs:481-485`, `:653-663`; `src/md.rs:94-96`, `:118-128`.

Loading any `.md` template runs `dedent_blocks` + `separate_statements` + `pulldown-cmark` twice: first in `resolve_references` (via `md::template_code_ranges`), and immediately again in `load_template` (via `md::to_html_template`). On `indented-500.md`, this wastes **2.34 ms out of 6.00 ms (39%)**.

**Fix direction:** Skip `md::template_code_ranges` in `resolve_references` unless a fast opener scan finds a candidate `{% include`/`extends`/`import`/`from` tag (and when one is found, reuse the dedented/separated text rather than recomputing it in `to_html_template`).

---

### P07 · high · Load Time · Double CSS tokenization in `nesting_over_limit` (~22%) and per-declaration `to_ascii_lowercase` allocation

**Location:** `src/cascade.rs:1768-1796`; `src/css/sheet.rs:201-205`.

`nesting_over_limit` runs a full `cssparser` pass over the stylesheet before `parse_sheet` parses it (**99.4 µs / 22%** on `large_css`). Inside `Body::parse_value`, `name.to_ascii_lowercase()` allocates a `String` on every CSS declaration (~1,000 allocs on `large_css`).

**Fix direction:** Pre-scan raw bytes `{`/`}`/`(`/`)`/`[`/`]` for an upper bound on nesting depth and only invoke `cssparser` when raw depth exceeds `MAX_CSS_PAREN_NESTING` (handles strings/comments accurately while skipping the second tokenization on 99.9% of stylesheets). Lowercase property names into a stack buffer (or borrow directly when already lowercase ASCII).

---

### P08 · disproved · Load Time · Double XML parsing in SVG loader (`svg_bounds` + `usvg`)

**Location:** `src/svg.rs:480-498`.

**Correction:** Initial inspection of `svg-divan` (`depth` = 26–32% of `depth + parse`: `654 µs` vs `1.83 ms` on `sheet`, `1.41 µs` vs `3.02 µs` on `icon`) hypothesized double XML parsing between `svg_bounds::bounds` and `usvg`. Checking `parse_unguarded` (`src/svg.rs:480-498`) disproves this: it already calls `parse_xml(text)` once and passes the shared `&roxmltree::Document` to both `svg_bounds::bounds(&document, ...)` and `usvg::Tree::from_xmltree(&document, &options())`. The 26–32% `svg_bounds` share is `svg_bounds`'s own graph construction and path-segment analysis, not redundant XML parsing (the remaining SVG load cost is overwhelmingly CPU rasterization in `resvg` at 94–98% of `draw`). No double-parse change applies.

---

### P09 · medium · Runtime · Per-call `Vec` allocations in `tpl` macro and `caller()` evaluation

**Location:** `src/tpl/eval.rs:478-490`, `:793-826`.

`render_compiled_macros/600` performs **3,007 allocs / 442 KB (128 µs)** vs `render_compiled_bounded/600`'s **5 allocs / 530 B (21 µs)**: each macro call allocates `positional`, `named`, and `frame.bindings`, and each `caller()` allocates via `self.scopes.split_off(caller.scope_depth)`.

**Fix direction:** Use reusable scratch buffers and a flat binding stack with base offsets on `Evaluator` to reach zero per-row allocations for macro/call templates.

---

### P10 · medium · Runtime · `build_html_ui` per-frame overhead over idle `HtmlUi`s

**Location:** `src/build/mod.rs:293-378`.

With 500 `HtmlUi`s where only 1 updates (`many-uis`), `build_html_ui` still hashes `context_vars_hash` (SipHash) for all 500, pushes all 500 into `decisions: Vec`, calls `parents.iter_ancestors().count()` on all 500, and sorts all 500 (~90 µs/frame wasted).

**Fix direction:** Skip pushing `Decision::Skip`/`Wait` into `decisions`, sort only when `decisions.len() > 1`, and only recompute `context_vars_hash` when `context` or the sheet changed (and switch its hasher to `FixedHasher`).

---

### P11 · medium · Runtime · Unconditional `HashMap` allocations in `diff::update_children`

**Location:** `src/build/diff.rs:352-391`.

Every container level allocates `current`, `owned`, `nested`, `counts: HashMap<String, (usize, usize)>`, `keyed: HashMap<String, Entity>`, `unkeyed`, and `kept: HashSet<Entity>`, and clones `element.id` twice per child, even when no child or spec has an `id`.

**Fix direction:** Fast-path containers where no child/spec carries an `id` (skip `counts` and `keyed` completely, borrow `&str` keys when `id`s are present).

---

### P12 · medium · Runtime · Multi-pass attribute parsing in `element_of`

**Location:** `src/build/style.rs:650-665`.

`element_of` calls `attributes.get("id")`, `attributes.get("class")` (allocating an intermediate `String` only to `split_whitespace`), and `custom_elements::dataset` (`attributes.iter()` allocating `Box<dyn Iterator>`).

**Fix direction:** Parse `id`, `class` (splitting borrowed `Cow<str>` directly), and `data-*` in a single pass over attributes.

---

## Implementation log & before/after results

### Block 1 (`P01`–`P04`) — Implemented & measured

**Changes landed:**
- **P01 (`src/build/collect.rs`, `src/build/text.rs`, `src/build/skeleton.rs`):** Gated `sibling_positions`, `sibling_list`, `sibling_states`, and `skeleton::sibling_change` on `SelectorReads` (`reads.sibling_dependent()` / `reads.siblings()`) and presence of tag children; borrowed `dom.children()` and `tag.children().top().as_slice()` instead of cloning `Vec`s at every container/text walk.
- **P02 (`src/cascade.rs`, `src/build/style.rs`, `src/build/collect.rs`, `src/build/text.rs`, `src/build/mod.rs`):** Added `HtmlStyles::get_rc` / `get_with_rc` returning `Rc<ElementStyle>` with zero-allocation cache probing (`StyleCacheLookup` + `Equivalent`), `Styler::declared` + `*_from_declared` helpers so each element queries the cascade once instead of 2×, replaced `std::collections::hash_map::DefaultHasher` (SipHash-1-3) with `bevy::platform::hash::FixedHasher` (foldhash), precomputed `Ancestor::identity_hash`, skipped ancestor/state hashing when selectors don't read them, eliminated the 5 temporary `Vec`s on the inline `style="..."` path via `important_start`, and omitted `Pseudo::default()` entries in `collect_dom_states`.
- **P03 (`src/template.rs`, `src/build/skeleton.rs`, `src/build/mod.rs`):** Wrapped `HtmlDocument` internals in `Arc<HtmlDocumentInner>` (keeping `HtmlDocument` public API unchanged and adding cached `has_l10n()` via SIMD `str::find("10")`), eliminated the duplicate `HtmlDocument::parse` in `queue_skeleton_update`, replaced `Skeleton::table`'s per-node `Vec<usize>` paths with a flat packed `SpecTable { entries: HashMap<NodeHandle, (u32, u16)>, pool: Vec<usize> }`, pre-sized `pairing`/`reverse`/`clean` maps, added reusable `PairScratch` buffers, raw-bytes lockstep fast-path (`pair_identical_subtree`) for unchanged non-l10n subtrees, and allocation-free `same_count` zip in `pair_node`/`pair_trees_into`.
- **P04 (`src/cascade/selector.rs`, `src/cascade.rs`, `src/style.rs`, `src/build/mod.rs`):** Precompiled `CompiledSheet` (sorted `CompiledRule`s with `Arc<[Declaration]>`, `important_start`, `variables`, `pseudo_rules`, `reads`, `reads_ancestors`, and subject-selector buckets `by_id` / `by_class` / `by_tag` / `universal`) once inside `StylesheetLoader::load`; `build_html_ui` borrows it in O(1) via `HtmlStyles::from_compiled`.

#### Before vs. after — Divan (`pipeline-divan`, medians)

| Benchmark | Size 120 before | Size 120 after | Δ (120) | Size 600 before | Size 600 after | Δ (600) |
|---|---:|---:|---:|---:|---:|---:|
| `windowed_scroll` *(2,000 rows)* | — | — | — | 3.363 ms | **1.651 ms** | **-50.9%** |
| `changing` | 481.8 µs | **316.1 µs** | **-34.4%** | 1.529 ms | **1.006 ms** | **-34.2%** |
| `markdown` | 3.651 ms | **2.605 ms** | **-28.6%** | 18.91 ms | **13.57 ms** | **-28.2%** |
| `localized` | 799.3 µs | **597.0 µs** | **-25.3%** | 3.358 ms | **2.427 ms** | **-27.7%** |
| `changing_nested` | 675.3 µs | **523.1 µs** | **-22.5%** | 2.406 ms | **1.811 ms** | **-24.7%** |
| `selectors_deep` | 1.035 ms | **760.7 µs** | **-26.5%** | 4.989 ms | **3.780 ms** | **-24.2%** |
| `theme_swap` | 1.993 ms | **1.726 ms** | **-13.4%** | 9.601 ms | **7.909 ms** | **-17.6%** |
| `selectors` | 1.211 ms | **1.014 ms** | **-16.3%** | 5.241 ms | **4.481 ms** | **-14.5%** |
| `selectors_functional` | 1.260 ms | **1.064 ms** | **-15.6%** | 5.327 ms | **4.667 ms** | **-12.4%** |
| `rebuilding` | 1.999 ms | **1.782 ms** | **-10.9%** | 9.484 ms | **8.705 ms** | **-8.2%** |
| `localized_tpl` | 2.783 ms | **2.596 ms** | **-6.7%** | 13.86 ms | **12.72 ms** | **-8.2%** |
| `selectors_siblings` | 1.254 ms | **1.139 ms** | **-9.2%** | 7.870 ms | **7.425 ms** | **-5.7%** |
| `anchored` / `idle` / `windowed_steady` | 132.6 / 113.1 / 106.7 µs | 112.8 / 110.9 / 99.0 µs | -2% to -15% | 229.1 / 193.9 µs | 217.1 / 182.7 µs | -5% to -6% |
| `parse` *(after SIMD `contains_l10n_id`)* | 9.33 µs | 9.11 µs | -2.4% | 39.96 µs *(mean 42.56)* | 41.67 µs *(mean 42.40)* | ~0% |
| `css_parse` (`large_css`) | — | — | — | 452.3 µs | 415.1 µs | -8.2% *(noise/layout)* |

*(Divan full-frame timings include Bevy's Taffy layout and Parley text shaping, so a 25–51% full-frame reduction corresponds to a 40–62% reduction inside `bevy_markup` itself.)*

#### Before vs. after — Hotpath timing (`testbench`, release, `--features hotpath,svg`, `--no-render`)

| Scenario | `build_html_ui` avg (before → after) | `pair_trees_into` avg (before → after) | `collect_items` avg (before → after) | `HtmlStyles::get_with*` total (before → after) |
|---|---|---|---|---|
| `big-document` (1,000 rows, 300f) | 2.40 ms → **1.03 ms (-57.1%)** | 888.7 µs → **114.7 µs (-87.1%, 7.7×)** | 739.5 µs → **332.3 µs (-55.1%)** | 14.41 ms (27.3k) → **4.95 ms (13.1k, -65.6%)** |
| `all-dirty` (500 rows, 200f) | 4.26 ms → **2.56 ms (-39.9%)** | — | 2.84 ms → **1.50 ms (-47.2%)** | 196.18 ms (599k) → **34.27 ms (301k, -82.5%, 5.7×)** |
| `restyle-storm` (500 rows, 200f) | 4.22 ms → **2.53 ms (-40.0%)** | — | 2.96 ms → **1.55 ms (-47.6%)** | 195.90 ms (602k) → **34.15 ms (301k, -82.6%, 5.7×)** |
| `localized` (500 rows, 200f) | 5.85 ms → **3.20 ms (-45.3%)** | — | 4.88 ms → **2.51 ms (-48.6%)** | 214.04 ms (1.0M) → **14.50 ms (497k, -93.2%, 14.8× — 29 ns/call)** |
| `many-uis` (500 UIs, 200f) | 165.7 µs → **144.5 µs (-12.8%)** | 5.43 µs → **3.22 µs (-40.7%)** | 18.49 µs → **11.44 µs (-38.1%)** | 4.08 ms (8.0k) → **1.53 ms (4.0k, -62.5%)** |
| `selector-list` (500 rows, 200f) | 1.57 ms → **880.4 µs (-43.9%)** | 551.7 µs → **63.7 µs (-88.5%, 8.7×)** | 644.9 µs → **533.4 µs (-17.3%)** | 9.52 ms (13.1k) → **4.25 ms (6.5k, -55.4%)** |
| `markdown` (500 rows, 200f) | 1.97 ms → **783.1 µs (-60.3%, 2.5×)** | 815.4 µs → **136.4 µs (-83.3%, 6.0×)** | 674.0 µs → **305.2 µs (-54.7%)** | 6.42 ms (15.9k) → **1.30 ms (7.9k, -79.8%)** |
| `calc-layout` (500 rows, 200f) | 856.0 µs → **329.7 µs (-61.5%, 2.6×)** | 304.1 µs → **28.0 µs (-90.8%, 10.9×)** | 354.2 µs → **162.5 µs (-54.1%)** | 4.00 ms (10.0k) → **1.36 ms (5.0k, -66.0%)** |

#### Before vs. after — Hotpath allocations (`testbench`, release, `--features hotpath-alloc,svg`, 100 frames)

| Scenario | Tracked total (before → after) | `pair_trees_into` (before → after) | `HtmlStyles::get_with*` (before → after) | `collect_items` (before → after) | `testbench::main` / command queue (before → after) |
|---|---|---|---|---|---|
| `big-document` (1,000 rows) | 1.9 GB → **1.4 GB (-26%)** | 126.5 MB → **<0.3 MB (-99.8%)** | 22.7 MB → **3.9 MB (-82.8%)** | 653.0 MB → **577.6 MB (-11.5%)** | 319.6 MB → **48.6 MB (-84.8%)** |
| `all-dirty` (500 rows) | 2.4 GB → **1.7 GB (-29%)** | 1.3 MB → **<0.3 MB** | 457.7 MB → **72.8 MB (-84.1%)** | 1.0 GB → **921.4 MB (-11%)** | 172.2 MB → **35.2 MB (-79.6%)** |
| `localized` (500 rows) | 3.8 GB → **2.8 GB (-26%)** | 568 KB → **<0.3 MB** | **451.5 MB → 1.1 MB (-99.8%, P95 0 B)** | 1.6 GB → **1.2 GB (-25%)** | 172.8 MB → **31.4 MB (-81.8%)** |
| `markdown` (500 rows) | 1.8 GB → **1.3 GB (-28%)** | **129.0 MB → 250.6 KB (-99.8%, 527×)** | 13.7 MB → **1.4 MB (-89.8%)** | 644.0 MB → **576.3 MB (-10.5%)** | 309.7 MB → **41.3 MB (-86.7%)** |

#### Verification
- `RUSTFLAGS='-D warnings' cargo check --lib` (default, `text-input`, `svg`, `fuzzing`, `hotpath`): **pass**
- `RUSTFLAGS='-D warnings' cargo test --lib --tests` (350 unit tests + integration/property/stateful/selector/windowing/signals/source_lint/grid-names): **pass**
- `RUSTFLAGS='-D warnings' cargo test --lib --features fuzzing` (428 passed, 0 failed): **pass**
- `RUSTFLAGS='-D warnings' cargo test --features text-input --lib --test signals` (348 lib + 39 signals passed): **pass**
- `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`: **pass**
- `testbench` twin equivalence checks (`reuse-vs-fresh`, `selectors-vs-fresh`, `restyle-vs-full`, `order-independence`): **all 4 pass (3 match, 0 mismatch)**; `big-document` and `selector-list` reuse checks pass (`1000/1020`, `502/513`, strike 0).

---

### Block 2 (`P05`–`P07`) — Implemented & measured

**Changes landed:**
- **P05 (`src/l10n.rs`, `src/md.rs`, `src/ftl/mod.rs`):**
  - Skipped `l10n::resolve_all` in `localize` whenever `!document.has_l10n()` (clearing `localized.0` only if non-empty).
  - Added `md::is_plain_paragraph` fast path in `md::to_html` (emits `\n<p class="markdown">{source}</p>\n` directly without instantiating `pulldown_cmark::Parser`'s 16.6 KB state), plus streamed `convert(_, false)` without collecting an intermediate `Vec<Event>`.
  - Rewrote `l10n::parse_args` with a direct `serde::de::Visitor` that borrows unescaped JSON keys and string values directly as `Cow<'a, str>` into `ftl::Args` (now inline up to 4 entries before spilling to `BTreeMap`, zero heap allocs for typical calls).
  - Eliminated unnecessary allocations in `resolve_all` (borrowed `id` as `Cow<str>`), `translate_with` (single message lookup), `strip_isolates` / `restore_inert` / `escape_html` / `inert_markdown` (ASCII / fast-path passthrough), `substitute` (stack-formatted marker, no `values: Vec<String>`), and `FluentLookup::format`.
- **P06 (`src/template.rs`, `src/md.rs`):**
  - Added sound `has_candidate_reference` pre-scan in `resolve_references_inner` (checks every `"{%"` occurrence directly without skipping over closers), skipping `md::template_code_ranges` completely on `.md` templates without `include`/`extends`/`import`/`from`.
  - When a `.md` template does contain a candidate reference that turns out to sit inside code/raw/comments (no rewrites), `load_template` reuses the already dedented & statement-separated text via `md::convert_prepared_template`.
  - Added an early exit in `md::dedent_level` when a slice has no own-line `BlockTag::Open` + `BlockTag::Close`, eliminating every redundant leaf `pulldown_cmark` parse during `dedent_blocks`.
- **P07 (`src/cascade.rs`, `src/css/mod.rs`, `src/css/sheet.rs`, `src/css/value.rs`, `src/css/color.rs`, `src/css/select.rs`, `src/css/grid.rs`, `src/css/property.rs`):**
  - Added `nesting_fast_safe` single-pass byte pre-scan in `cascade::nesting_over_limit`, falling back to `nesting_over_limit_cssparser` on any escape, unclosed string/comment, ambiguous `url(...)`, mismatched closer, or depth past the limits.
  - Added `css::lowercase_ascii` (`Cow<str>`) and `css::LowerStr` (`CowRcStr`-backed) and updated `parse_keyword` to use `eq_ignore_ascii_case`, removing per-declaration / per-unit / per-keyword `to_ascii_lowercase()` heap allocations across the CSS parser.

#### Before vs. after — Asset load time (isolated release benchmarks & Divan `css_parse`)

| Asset & stage | Baseline (`a7136b4`) | After Block 2 | Δ |
|---|---:|---:|---:|
| **MD** `indented-500.md` — `resolve_references` | 2.34 ms | **22.68 µs** | **-99.0% (103×)** |
| **MD** `indented-500.md` — `md::to_html_template` | 3.33 ms | **2.68 ms** | **-19.5%** |
| **MD** `indented-500.md` — **total load** *(resolve + convert + lex/parse)* | 6.00 ms | **3.04 ms** | **-49.3% (2.0×)** |
| **MD** `indented-100.md` — `resolve_references` | 468.0 µs | **4.48 µs** | **-99.0% (104×)** |
| **MD** `indented-100.md` — `md::to_html_template` | 649.3 µs | **519.5 µs** | **-20.0%** |
| **MD** `indented-100.md` — **total load** | 1.18 ms | **599 µs** | **-49.3% (2.0×)** |
| **HTML** `grid.html` / `static-200-rows.html` — `resolve_references` | 4.00 / 10.37 µs | **1.52 / 3.40 µs** | **-62% / -67%** |
| **CSS** `menu.css` — `nesting_over_limit` / `parse_sheet` | 9.62 / 29.44 µs | **3.07 / 27.71 µs** | **-68.1% / -5.9%** |
| **CSS** `selector_css` — `nesting_over_limit` / `parse_sheet` | 26.91 / 103.88 µs | **6.19 / 99.46 µs** | **-77.0% / -4.3%** |
| **CSS** `large_css` — `nesting_over_limit` / `parse_sheet` | 99.38 / 343.38 µs | **26.51 / 329.72 µs** | **-73.3% / -4.0%** |
| **CSS** Divan `css_parse` (`large_css`) — median & allocs | 452.3 µs (4,351 allocs) | **365.4 µs (2,206 allocs)** | **-19.2% time, -49.3% allocs** |

#### Before vs. after — Runtime (`localized` & non-localized scenarios)

| Metric | Baseline (`a7136b4`) | After Block 1 | After Block 2 | Δ (B1 → B2 / vs baseline) |
|---|---:|---:|---:|---|
| Divan `localized/120` | 799.3 µs | 597.0 µs | **566.6 µs** | -5.1% / **-29.1%** |
| Divan `localized/600` | 3.358 ms | 2.427 ms | **2.284 ms** | -5.9% / **-32.0%** |
| Divan `changing/600` | 1.529 ms | 1.006 ms | **974.8 µs** | -3.1% / **-36.2%** |
| Hotpath `localized` — `l10n::localize` avg | 1.16 ms | 1.15 ms | **656.2 µs** | **-43.0% / -43.4%** |
| Hotpath `localized` — `l10n::resolve_all` avg | 1.08 ms | 1.09 ms | **608.1 µs** | **-44.2% / -43.7%** |
| Hotpath `localized` — `md::to_html` (99.7k calls) | 514 ns (48.9 ms) | 514 ns (51.0 ms) | **44 ns (4.43 ms)** | **-91.3% (11.7×)** |
| Hotpath `big-document` — `l10n::localize` avg | 44.5 µs | 37.7 µs | **<4 µs** *(0 `resolve_all`)* | **-90%+** |
| Hotpath `all-dirty` / `markdown` — `l10n::localize` avg | 27.0 / 37.3 µs | 23.4 / 34.0 µs | **3.80 / 2.61 µs** | **-84% / -92%** |
| Hotpath-alloc `localized` — `md::to_html` (100f) | 804.9 MB (16.6 KB/call) | 804.9 MB | **2.7 MB (57 B/call, P95 47 B)** | **-99.7% (298×)** |
| Hotpath-alloc `localized` — `l10n::resolve_all` (100f) | 172.6 MB | 172.6 MB | **32.7 MB** | **-81.1% (5.3×)** |
| Hotpath-alloc `localized` — **tracked total (100f)** | 3.8 GB | 2.8 GB | **1.9 GB** | **-32% / -50.0%** |

#### Verification
- Added differential unit tests `md::tests::plain_paragraph_fast_path_matches_pulldown` (32 edge cases + 2,000 generated ASCII/Unicode/PUA strings) and `cascade::tests::nesting_fast_prescan_matches_cssparser_oracle` (21 edge cases + 3,000 generated adversarial CSS strings).
- `RUSTFLAGS='-D warnings' cargo check --lib` (default, `text-input`, `svg`, `fuzzing`, `hotpath`) & `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`: **pass**.
- All unit, integration, property, stateful, `fuzzing`, and `text-input` tests: **pass (0 failed)**.
- All 4 `testbench` twin equivalence checks (`reuse-vs-fresh`, `selectors-vs-fresh`, `restyle-vs-full`, `order-independence`): **pass (3 match, 0 mismatch)**.

---

### Block 3 (`P09`–`P12`) — Implemented & measured

**Changes landed:**
- **P09 (`src/tpl/eval.rs`):** Replaced per-frame heap-allocated `ScopeFrame` (`bindings`/`imports`/`imported_macros` `Vec`s) with flat stacks on `Evaluator` indexed by compact `u32` `ScopeMeta` ranges and `parent: Option<u32>` links. `Node::EmitCaller` now switches to `caller.caller_scope` in O(1) via `push_scope(Some(caller.caller_scope))` without `scopes.split_off(...)`. Added reusable scratch buffers (`pos_scratch`, `named_scratch`, `fluent_args_scratch`) for `invoke_macro` and `Node::Fluent`, eliminating per-call heap allocations in macro and Fluent loops.
- **P10 (`src/build/mod.rs`, `src/rebuild.rs`):** Added cached `vars_checked`, `vars_sheet`, `vars_had_context`, and `is_idle()` on `RebuildState`, changed `contexts` to `Query<Ref<TemplateContext>>`, and hoisted per-frame checks (`default_phase`, `default_sheet_id`, `fonts_changed`, non-empty `loaded_images`/`removed_sheets`/`removed_outlines`/`state_restyle`) outside the UI loop. Idle UIs skip `context_vars_hash` and `rebuild.decide` (avoiding spurious `DerefMut` ticks), only active `Build`/`Restyle` entities are pushed into `decisions`, and `decisions` is sorted only when `len() > 1`.
- **P11 (`src/build/diff.rs`):** Borrowed `current: &[Entity]` directly from `tree` (no `to_vec()`), avoided splitting `current` into `owned`/`nested` `Vec`s when no nested UIs exist, skipped `counts`/`keyed` `HashMap`s and `unkeyed` `Vec` when no child or spec has an `id`, borrowed `&str` keys (0 `String` clones) when `id`s are present, added a zero-alloc in-place fast path when all children match in place (deferring `desired`/`kept` and `levels` work), and replaced finalization `remaining: Vec<Entity>` / `nested_set: HashSet` allocations with direct iterator comparison when `nested.is_empty()`.
- **P12 (`src/build/style.rs`, `src/custom_elements.rs`):** Read `id` and `class` directly from `tl::Attributes::id()` / `class()` (O(1) fields) and split the decoded `Cow<str>` directly into `Vec<String>` without an intermediate `String` allocation; fast-pathed empty `attrs.unstable_raw()` in `custom_elements::dataset` and iterated `unstable_raw()` directly instead of `tl::Attributes::iter()`'s boxed/chained iterator.

#### Before vs. after — Divan (`P09` `tpl` macros)

| Benchmark | Baseline (`a7136b4`) | After Block 3 | Δ |
|---|---:|---:|---|
| `render_compiled_macros/120` | 26.04 µs (607 allocs / 89.2 KB) | **22.87 µs (8 allocs / 972 B)** | **-12.2% time, -98.7% allocs, -98.9% bytes** |
| `render_compiled_macros/600` | 128.2 µs (3,007 allocs / 442.4 KB) | **111.2 µs (8 allocs / 972 B)** | **-13.3% time, -99.7% allocs, -99.8% bytes** |
| `render_compiled_bounded/120` | 4.52 µs (5 allocs / 530 B) | **4.63 µs (4 allocs / 330 B)** | ~0% time, **-38% bytes** |
| `render_compiled_bounded/600` | 20.91 µs (5 allocs / 530 B) | **21.42 µs (4 allocs / 330 B)** | ~0% time, **-38% bytes** |

#### Before vs. after — Hotpath timing & allocations (`P10`–`P12`, `testbench`, release, `--no-render`)

| Scenario | Metric | Baseline (`a7136b4`) | Before B3 (B1/B2) | After Block 3 | Δ (vs pre-B3 / vs baseline) |
|---|---|---:|---:|---:|---|
| `many-uis` (500 UIs, 200f) | `build::build_html_ui` avg | 165.7 µs | 144.5 µs | **81.38 µs** | **-43.7% / -50.9% (2.0×)** |
| `many-uis` (500 UIs, 100f) | `build::build_html_ui` alloc | 15.0 MB | — | **7.2 MB** | **-52.0% (2.1×)** |
| `big-document` (1,000 rows) | `diff::update_children` avg / alloc | 237.2 µs / 49.2 MB | 219.6 µs | **153.5 µs / 25.1 MB** | **-30.1% / -35.3% time, -49.0% alloc** |
| `all-dirty` (500 rows) | `diff::update_children` avg / alloc | 288.3 µs / 49.8 MB | 275.3 µs | **151.9 µs / 16.4 MB** | **-44.8% / -47.3% time, -67.1% alloc (3.0×)** |
| `restyle-storm` (500 rows) | `diff::update_children` avg | 300.8 µs | 284.6 µs | **151.6 µs** | **-46.7% / -49.6% (2.0×)** |
| `selector-list` (500 keyed rows) | `diff::update_children` avg | 121.3 µs | 113.2 µs | **59.9 µs** | **-47.1% / -50.6% (2.0×)** |
| `localized` (500 rows) | `diff::update_children` avg / alloc | 94.1 µs / 13.7 MB | 98.0 µs | **74.8 µs / 3.8 MB** *(P95 9.4 KB vs 108 KB)* | **-23.7% / -20.5% time, -72.3% alloc (3.6×)** |
| `markdown` (500 rows) | `diff::update_children` avg / alloc | 87.7 µs / 14.8 MB | 73.2 µs | **58.4 µs / 4.8 MB** *(P95 9.4 KB vs 103 KB)* | **-20.2% / -33.4% time, -67.6% alloc (3.1×)** |
| `calc-layout` (500 rows) | `diff::update_children` avg | 42.7 µs | 42.3 µs | **30.3 µs** | **-28.4% / -29.0%** |

#### Verification
- `RUSTFLAGS='-D warnings' cargo check --lib` (default, `text-input`, `svg`, `fuzzing`, `hotpath`) & `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps`: **pass**.
- All unit (352), integration, property, stateful, selector, windowing, signals, source_lint, grid-names, `fuzzing`, and `text-input` tests: **pass (0 failed)**.
- All 4 `testbench` twin equivalence checks (`reuse-vs-fresh`, `selectors-vs-fresh`, `restyle-vs-full`, `order-independence`): **pass (3 match, 0 mismatch)**; reuse checks (`big-document` 1000/1020, `selector-list` 502/513, strike 0): **pass**.

---

### Cumulative summary (Baseline `a7136b4` → Final after Blocks 1–3)

| Area & benchmark | Baseline (`a7136b4`) | Final (Blocks 1–3) | Overall improvement |
|---|---:|---:|---|
| **Load: Markdown** (`indented-500.md` total load) | 6.00 ms | **3.04 ms** | **-49.3% (2.0×)** (`resolve_references` **103×**) |
| **Load: CSS** (`large_css` Divan `css_parse`) | 452.3 µs / 4,351 allocs | **365.2 µs / 2,206 allocs** | **-19.3% time, -49.3% allocs** (`nesting_over_limit` **-73%**) |
| **Runtime: `tpl` macros** (`render_compiled_macros/600`) | 128.2 µs / 3,007 allocs | **111.2 µs / 8 allocs** | **-13.3% time, -99.7% allocs (0 per-row)** |
| **Runtime: `windowed_scroll`** (2,000 rows, full frame) | 3.363 ms | **1.684 ms** | **-49.9% (2.0×)** |
| **Runtime: `changing/600`** (full frame) | 1.529 ms | **1.035 ms** | **-32.3%** |
| **Runtime: `localized/600`** (full frame / 100f allocs) | 3.358 ms / 3.8 GB | **2.295 ms / 1.9 GB** | **-31.7% frame time, -50.0% allocs** (`md::to_html` **11.7×**, `HtmlStyles` **14.8×**) |
| **Runtime: `big-document`** (`build_html_ui` avg / 100f allocs) | 2.40 ms / 1.9 GB | **1.09 ms / 1.4 GB** | **-54.6% (2.2×) build time, -26% allocs** (`pair_trees_into` **-83% / -99.8% alloc**) |
| **Runtime: `all-dirty`** (`build_html_ui` avg / 100f allocs) | 4.26 ms / 2.4 GB | **2.51 ms / 1.7 GB** | **-41.1% build time, -29% allocs** (`update_children` **-47% / -67% alloc**) |
| **Runtime: `many-uis`** (500 UIs, `build_html_ui` avg / alloc) | 165.7 µs / 15.0 MB | **81.38 µs / 7.2 MB** | **-50.9% (2.0×) time, -52.0% allocs** |
| **Runtime: `selector-list`** (`build_html_ui` / `update_children`) | 1.57 ms / 121.3 µs | **878.7 µs / 59.9 µs** | **-44.0% build time, -50.6% diff time** |
| **Runtime: `markdown`** (`build_html_ui` avg / 100f allocs) | 1.97 ms / 1.8 GB | **868.4 µs / 1.3 GB** | **-55.9% (2.3×) build time, -28% allocs** |
| **Runtime: `calc-layout`** (`build_html_ui` / `pair_trees_into`) | 856.0 µs / 304.1 µs | **352.1 µs / 34.2 µs** | **-58.9% (2.4×) build time, -88.8% pair time** |
