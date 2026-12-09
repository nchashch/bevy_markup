# 55. Precompiled cascade, shared documents and conservative fast paths (review_0011)

| Field | Content |
|---|---|
| `ADR` | `0055` |
| `Title` | Precompiled cascade, shared documents and conservative fast paths (review_0011) |
| `Date` | 2026-12-09 21:54 +0400 |
| `Author` | Claude Opus 5.5 (Anthropic), via Claude Code — a retrospective record; the decisions are the commit author's (`d913b15`, `35db1b2`, `948380f`), the reasoning is from `docs/agents/reviews/review_0011.md` |
| `Commit` | `b918e35 Fix text features example` |
| `Span` | `d913b15` (Optimization block 1), `35db1b2` (block 2), `948380f` (block 3); `9ec9e72`, `4f11651`, `b918e35` under "Also since" |
| `Status` | Accepted |
| `Related` | review_0011 (P01–P12), ADR 0021 (skeleton), 0029 (scoped restyles), 0031 (windowing), 0039 (nesting walk on cssparser's tokens), 0050 (own selector engine), 0053 (template engine), bug_0274, bug_0275, bug_0276 |

## Context

review_0011 profiled load and frame time at `a7136b4` (Divan with an
allocation profiler, hotpath on the testbench, `perf`). The per-frame cost
inside bevy_markup was dominated by work repeated for nothing: the cascade's
rule table rebuilt per build and every rule tested per element, two
cascade lookups per element, allocating cache keys and SipHash over the
whole ancestor chain per lookup, sibling lists and positions built for
sheets that read neither, the rendered HTML parsed a second time for the
skeleton, and a full pairing walk over subtrees whose source bytes had not
changed. Loads repeated work too: a `.md` template ran the Markdown
pipeline twice, and every CSS text was tokenized twice (ADR 0039's nesting
walk, then the parser).

Every input is untrusted (ADR 0044), so a fast path may never weaken a
bound: it may skip work only where the slow path's answer is known.

## Decision

1. **The cascade is compiled at load.** `StylesheetLoader` builds a
   `cascade::CompiledSheet` once (`Stylesheet::compiled`): the sorted rule
   table with shared declarations, `important_start`, variables, pseudo
   rules, `SelectorReads`, and the rules bucketed by their subject
   compound's most selective key (`#id` > `.class` > tag > universal,
   `Selector::subject_key`). A build borrows it (`HtmlStyles::from_compiled`);
   a cache miss tests only the element's buckets, merged in rank order.
   Lookups return `Rc<ElementStyle>`, probe the cache with a borrowed key
   (`StyleCacheLookup`), hash with foldhash (`FixedHasher`), skip the
   ancestor hash when no rule has a combinator and the state hash when
   nothing reads it, and each element is cascaded once (`Styler::declared`
   + `*_from_declared`).
2. **Work the sheet can't observe is skipped.** Sibling lists, sibling
   positions and the skeleton's `sibling_change` run only when the sheet's
   `SelectorReads` need them; a `PseudoState` flip restyles only when the
   active sheet has pseudo-state rules (`CompiledSheet::has_pseudo_state_rules`,
   `:focus-within` included), and expands to following siblings only under
   `+`/`~`. `build_html_ui` skips idle UIs before `decide` and caches the
   `var()` hash until the sheet, the context or the inline names change.
3. **The rendered document is shared.** `HtmlDocument` wraps
   `Arc<HtmlDocumentInner>` (public API unchanged), so the skeleton keeps the
   document it built from instead of parsing the HTML again. The skeleton's
   spec table is a flat `SpecTable`; a subtree whose outer HTML bytes are
   identical in both documents is paired in lockstep
   (`pair_identical_subtree`) when neither document has a `data-l10n-id`
   (`HtmlDocument::has_l10n`); on a depth limit or a shape mismatch it
   records nothing and the full pairing runs.
4. **Pre-scans may only say "maybe".** Each byte-level shortcut answers the
   cheap case and hands everything else to the exact path:
   - `cascade::nesting_over_limit` first runs `nesting_fast_safe`, a byte scan
     that returns "within limits" only when it never meets an escape, an
     unterminated string or comment, an unquoted `url(` with anything
     unusual, a mismatched closer or a depth at a limit; otherwise
     `nesting_over_limit_cssparser`, ADR 0039's walk, decides.
   - `template::has_candidate_reference` finds every `{%` followed by a
     reference keyword the way the resolver's keyword test does; without
     one, a `.md` template skips `md::template_code_ranges`, and when the
     resolver rewrites nothing the loader converts the text it already
     dedented and separated (`md::convert_prepared_template`).
   - `md::to_html` emits a single-line paragraph with no Markdown or HTML
     special character directly (`is_plain_paragraph`); `dedent_level`
     returns at once for a slice without both an opener and a closer.
   - `localize` skips a document without `data-l10n-id`.
5. **Fewer allocations on the hot paths.** `data-l10n-args` deserializes
   straight into `ftl::Args` (inline up to four entries) with borrowed
   strings, still HTML-escaped; isolate stripping, inert stand-ins and
   escaping borrow when nothing changes; the template evaluator keeps
   scopes on flat stacks with parent links (`ScopeMeta`), so macro calls and
   `caller()` allocate nothing per row; `update_children` borrows its
   children and builds its `id` tables only when both sides carry ids;
   `element_of` reads `id`/`class` from `tl`'s own fields and `data-*` from
   the raw attribute list; CSS keywords and property names compare without
   lowercasing copies (`css::lowercase_ascii`, `css::LowerStr`).

## Alternatives considered

- **Keep ADR 0039's single walk for every text.** ADR 0039 replaced
  hand-written scans after two of them disagreed with cssparser (bug_0183,
  bug_0184). `nesting_fast_safe` is hand-written again, but only its "within
  limits" answer is trusted, and it gives that answer only for text in which
  the blocks it counts are cssparser's: no escapes, strings and comments
  closed, `url(` bodies plain. A disagreement can only send more texts to
  the exact walk, never let a deeper one through. Pinned by
  `cascade::tests::nesting_fast_prescan_matches_cssparser_oracle` (21 fixed
  cases, 3,000 generated texts). The walk itself is kept unchanged.
- **Content-hash the skeleton instead of comparing raw bytes.** Not recorded.
  [INFERENCE] The byte comparison needs no extra state and `tl` already
  keeps each tag's source slice.
- **Double XML parsing in the SVG loader (P08).** Investigated and
  disproved: `parse_unguarded` already shares one `roxmltree` document
  between `svg_bounds` and usvg.

## Consequences

- Measured locally at `b918e35` against `a7136b4` (Divan `pipeline-divan`,
  release, medians, each side recompiled from its own tree): `windowed_scroll`
  2.91 → 1.13 ms, `changing/600` 1.56 → 1.01 ms, `localized/600` 3.45 →
  2.27 ms, `markdown/600` 18.8 → 13.1 ms, `selectors_deep/600` 4.87 →
  3.71 ms, `css_parse` 455 → 354 µs (4,351 → 2,206 allocations),
  `render_compiled_macros/600` 131 → 113 µs (3,007 → 8 allocations); idle
  frames unchanged. review_0011 has the hotpath and load-time tables.
- The style cache keys an ancestor chain by a 64-bit foldhash instead of
  SipHash-1-3. A deliberate collision is easier; it can only give an element
  another element's declared style within the same document and build.
- Fast paths are a second implementation of a decision the slow path makes.
  Each has a differential test against its slow path (the two above,
  `md::tests::plain_paragraph_fast_path_matches_pulldown`); a change to a
  slow path (cssparser bump, Markdown dialect, reference keywords) must
  update its fast path and test together.
- `pseudo_flips_are_gated_on_sheet_pseudo_rules` pins that a sheet without
  pseudo-state rules restyles nothing on hover.

## Also since 0054

- Windowed UIs: a hovered multi-span text block was respawned on every
  restyle (bug_0274), changes above the band respawned visible unkeyed rows
  (bug_0275, now matched through the skeleton's pairing first), and a
  container was respawned when its child count changed (bug_0276) —
  `9ec9e72`, `4f11651`; all three date from `58ae839` and were found in the
  testbench after the optimizations.
- `b918e35`: the testbench's text-features panel uses its own tile image.
