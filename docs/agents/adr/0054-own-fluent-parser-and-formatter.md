# 54. Parse and format Fluent in bevy_markup; fluent-rs is removed

| Field | Content |
|---|---|
| `ADR` | `0054` |
| `Title` | Parse and format Fluent in bevy_markup; fluent-rs is removed |
| `Date` | 2026-12-07 13:17 +0400 |
| `Author` | Claude Opus 5.5 (Anthropic), via Claude Code; the question is the user's ("would it make sense to implement our own Fluent parser, with stricter security properties?") |
| `Commit` | `3ddc7f9 Time the svg fuzz target against the models; charge edge rows at 12` + uncommitted: this record |
| `Status` | Accepted (2026-12-07, after both steps landed: `4d0e2f6` step 1, `25c33ff` step 2; evidence in their commit messages) |
| `Related` | ADR 0013 (own the Fluent bundle asset), 0020 (Markdown in Fluent values), 0044 (every input is untrusted), 0045 (FTL checked at load), 0047 (bound quadratic operations), 0048, 0050, 0053 (own the narrow subset); bug_0005, bug_0015, bug_0243; UPSTREAM U1, U2, U47 |

## Context

**What bevy_markup runs.** Fluent comes from fluent-rs: `fluent` 0.17.0
(a 13-line facade), `fluent-bundle` 0.16.0 (~1,600 lines: the bundle,
the resolver, number and argument types), `fluent-syntax` 0.12.0 (~1,900
lines: the parser, the AST, a serializer bevy_markup doesn't use),
`intl-memoizer` 0.5.3 (~180) and `intl_pluralrules` 7.0.2 (~3,400, mostly
generated CLDR rule tables). Counts are non-blank, non-comment lines of
each crate's `src/**/*.rs` in the crates.io sources.

**How little of it bevy_markup uses** (`src/l10n.rs`, checked against the
code at `3ddc7f9`):

- one `fluent::concurrent::FluentBundle<Arc<FluentResource>>` per
  `LocaleBundle`, for the manifest's locale (`ConcurrentBundle`);
  resources added in manifest order, the earlier duplicate id winning;
- `get_message(id)` → `value()` → `format_pattern` (`format_message`).
  Any formatting error fails the whole translation, and the element keeps
  its own content (the first error is the `Err`): the error *kinds* and
  fluent-bundle's error text in the output never reach the UI;
- `FluentArgs` built by `parse_args` from `data-l10n-args` JSON and by
  the template engine's `FluentLookup` (ADR 0053): strings
  (HTML-escaped, `escape_arg`), `i64`, `f64`, booleans as strings;
- no functions: `add_builtins`/`add_function` are never called, so a
  `NUMBER()` call is an error and the translation falls back;
- the bidi isolation marks fluent-bundle adds are stripped afterwards
  (`strip_isolates`: the bundle sits behind an `Arc`, so
  `set_use_isolating` isn't reachable);
- `markdown_cache_from_resources` walks `fluent_syntax::ast` to
  pre-convert cacheable patterns (ADR 0020);
- `src/lib.rs` re-exports the crate (`pub use {fluent, tl}`).

**What defending it costs.** fluent-syntax has three defects reachable
from any FTL asset: an escape cut off by a multi-byte character (U1,
bug_0005), unbounded nesting (U2, bug_0015) and a quadratic
argument-name scan (U47, bug_0243). Upstream hasn't released fixes;
a fork didn't reach dependents through `[patch]` (ADR 0045). So
`src/ftl_check.rs` (813 lines, plus 484 lines of tests) is a port of
fluent-syntax's `parse_runtime` control flow, kept pointer-for-pointer
identical so Junk recovery agrees, whose only job is to predict where the
real parser goes wrong and refuse the resource first. Its tests compare
the port's entries with fluent-syntax's on generated FTL.

The check also carries two limits of its own on resource shapes:
number literals with more than 19 fraction digits
(`MAX_FTL_FRACTION_DIGITS`, `09b59ae`) and constant wrappers around
placeables (`Stop::ConstantWrapper`, `aa1664d`). A load-time check can
only refuse shapes, and its refusals are coarser than any budget at run
time. fluent-bundle bounds a format call only by its own rules (at most
100 placeables per call, `MAX_PLACEABLES`; a reference cycle stops at
the first repeat); it offers no budget a caller can set, unlike
`HtmlTemplateLimits` for templates (ADR 0053).

**Precedent.** bevy_markup already owns the narrow subsets it needs
where a general-purpose dependency proved hard to bound: CSS values on
cssparser (ADR 0048), selectors (ADR 0050), the template engine with
first-class Fluent calls (ADR 0053).

## Decision

*Proposed: to be implemented in two steps, each shipped and measured on
its own, before acceptance.*

bevy_markup parses and formats Fluent itself, in `src/ftl/`, with the
security properties below by construction. fluent-rs leaves the
dependency tree; `fluent-syntax` and `fluent-bundle` stay as
dev-dependencies, as differential oracles.

### 1. Scope: Fluent Syntax 1.0, as bevy_markup uses it

- **Syntax:** the whole runtime grammar fluent-syntax's `parse_runtime`
  accepts (messages, terms, attributes, comments skipped, Junk recovery
  at the same positions), so every resource that loads today parses to
  the same entries. Function calls parse as today.
- **Formatting:** text, string and number literals, variable references,
  message and term references (with attributes), term arguments, select
  expressions (string keys, number keys matched exactly, then CLDR plural
  categories). Function calls stay an error, as no function is
  registered today; adding `NUMBER` later is a separate decision.
- **Output:** what fluent-rs prints for the same values: numbers without
  grouping, a literal's own fraction digits kept (`1.50`), no isolation
  marks (the stripping goes). Error text in the output isn't specified:
  an error fails the translation, as now.
- **Plurals:** `intl_pluralrules` stays for the CLDR rules. The plural
  operands are computed by bevy_markup from the literal's text or the
  argument's value, with a bounded number of digits.

### 2. Security properties

- **Parsing:** one linear pass; nesting is counted on an explicit stack
  with `MAX_FTL_NESTING` (64) as the parser's own error, not a
  prediction; argument names are checked in a set, so the
  `MAX_FTL_ARGUMENTS` cap becomes a limit of choice rather than a guard;
  positions are byte offsets checked against `char` boundaries, so no
  slice can split a character (the class of U1).
- **Formatting:** an explicit budget per format call — steps (placeables
  and references visited), output bytes, reference depth — exhausting it
  is an error (the element falls back), never a panic or a stall. The
  defaults are constants first; a resource like `HtmlTemplateLimits` if
  apps need to tune them. Reference cycles are detected on the active
  reference stack. Every case the input can reach returns a value or an
  error; the fuzz targets keep "never panics" as their contract.
- **What goes from `ftl_check`:** the refusals the new code no longer
  needs (the escape refusal, the constant wrappers, the fraction-digit
  cap): resources they refuse today load again if the new code handles
  them within its limits.

### 3. Two steps

1. **Own formatter on fluent-syntax's AST.** `fluent_syntax::ast` is
   public; `src/ftl/resolve.rs` formats it with the budget above, and a
   small internal bundle replaces `ConcurrentBundle`. `fluent`,
   `fluent-bundle` and `intl-memoizer` leave the dependencies; the
   `pub use fluent` re-export goes (breaking). `ftl_check` keeps guarding
   the parser.
2. **`ftl_check` becomes the parser.** The port already follows
   `parse_runtime`'s control flow; it builds an AST of its own
   (`src/ftl/ast.rs`), the formatter moves onto it, and the Markdown
   cache walks it. `fluent-syntax` becomes a dev-dependency.

### 4. Verification

- **Parser:** entries *and* ASTs equal to fluent-syntax's on generated
  FTL (the existing `the_port_finds_fluent_syntaxs_entries` generator,
  extended to compare trees), plus the fixed cases.
- **Formatter:** output equal to fluent-bundle's (isolation off) on
  generated resources × arguments, wherever fluent-bundle formats
  without error; where it errors, ours errors too. Documented
  differences (budget errors) excluded and listed.
- **Unchanged oracles:** `fluent_oracle` (`@fluent/dom`), the Fluent
  vectors, `content_lint`'s pseudo-locale run.
- **Fuzzing:** the four drivers' `ftl` targets call the new code; the
  nightly runs them as now. The mutation testing `templates` group gains
  `src/ftl/`.

## Alternatives considered

- **Keep fluent-rs behind `ftl_check` (the status quo).** Works today.
  But the shadow parser is maintained anyway, formatting can only be
  bounded by refusing shapes in advance, and nothing bounds a format
  call's work except fluent-bundle's own constants.
- **Fork fluent-rs.** ADR 0045 removed the fork: `[patch.crates-io]`
  doesn't reach crates that depend on bevy_markup.
- **Report upstream and wait.** Worth doing in parallel for the parser's
  findings (U1, U2, U47), but fluent-bundle has no caller-set budget to
  adopt, and releases are infrequent (fluent-bundle 0.16.0, 2025-05-22,
  was the newest on 2026-12-07).
- **Own parser only.** Not possible alone: fluent-bundle formats only
  fluent-syntax's AST, so a new parser needs a new formatter.
- **Own formatter only (step 1, then stop).** A real option, and the
  first milestone: it removes the formatting-side guards and the
  budget gap. It leaves the parser guarded by a port; step 2 is
  decided on step 1's results.
- **Catch panics (`catch_unwind`).** Doesn't cover `panic = "abort"`
  builds or stack overflows, and the fuzz targets abort on any panic.
- **Another localization format (ICU MessageFormat 2, gettext).** Changes
  every app's `.ftl` assets and the `data-l10n-*` model (ADR 0013), and
  brings a larger dependency.

## Consequences

*(Projected; `[INFERENCE]` until the steps land.)*

- **Size:** parser ~900–1,200 lines (most of it the control flow
  `ftl_check` already has), formatter and number/plural code ~700–900,
  versus ~3,700 lines of fluent-rs plus `ftl_check`'s 813 today.
  `intl_pluralrules` stays.
- **Breaking:** `bevy_markup::fluent` is gone (apps that named fluent
  types through it import `fluent` themselves); resources refused today
  for the fraction-digit cap or the constant wrappers load again; a
  format call past its budget falls back where fluent-rs formatted.
- **Risk:** Fluent's corners must match exactly — pattern indentation
  and line handling, CRLF, Junk recovery, number literals as variant
  keys, plural operands of decimals, number output. The differential
  tests above are the guard; the new code will have its own bugs until
  it has been fuzzed for a while.
- **Gone:** the shape refusals at load and, with step 2, the parser
  port that predicts fluent-syntax.
- **Open:** whether to register `NUMBER` (and its options) once the
  formatter is ours; whether the limits become an app-facing resource.
