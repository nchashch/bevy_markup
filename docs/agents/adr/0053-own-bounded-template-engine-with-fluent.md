# 53. Own a small, bounded template engine with first-class Fluent instead of MiniJinja

| Field | Content |
|---|---|
| `ADR` | `0053` |
| `Title` | Own a small, bounded template engine with first-class Fluent instead of MiniJinja |
| `Date` | 2026-11-29 09:59 +0400 |
| `Author` | Gemini (Google), via Antigravity |
| `Commit` | `09b59ae FTL check: bound number literals' fraction digits (MAX_FTL_FRACTION_DIGITS = 19)` |
| `Status` | Proposed |
| `Related` | ADR 0012, 0020, 0024, 0044, 0048, 0049, 0050, 0051, 0052; bug_0253, bug_0256, bug_0258, bug_0259, bug_0263, bug_0265; UPSTREAM U56, U57, U59, U60, U62, U64, U65, U66 |

## Context

ADR 0044 established that every input to `bevy_markup`—templates, CSS, Fluent bundles, SVG, and images—is untrusted. Two general-purpose Jinja-family template engines have since proved difficult to bound against hostile inputs:

1. **Tera 2.4 + static analysis (ADR 0044, 0046, 0047).** Required 2,423 lines of ported lexer/parser/abstract-interpreter code (`src/tera_check/`), suffered six model-undercharging bugs (`bug_0223`, `bug_0224`, `bug_0227`, `bug_0239`, `bug_0240`, `bug_0241`), and had to refuse benign nested loops by shape.
2. **MiniJinja 3.1 with runtime fuel (ADR 0049, 0052).** Adopted on 2026-11-25 to replace `src/tera_check/` with built-in fuel accounting. Within four days (2026-11-25 to 2026-11-28), fuzzing and code review uncovered **eight upstream DoS or panic bugs** in MiniJinja 3.1.0:
   - **U56**: `join`, `split`, `lines`, and `escape` allocate results before charging fuel.
   - **U57**: long flat expression chains overflow the stack in codegen (~13 KB template).
   - **U59 / U60**: `format` panics on non-ASCII `%(key)` names and integer `%f` precision > 65,535.
   - **U62 (`bug_0253`)**: `[x] * 10⁸` lazy sequences and shared containers bypass fuel in deep walks (`~`, `in`, `==`, printing) and compile-time constant folding.
   - **U64 (`bug_0256`)**: `tojson(5E13)` allocates gigabytes of indentation before fuel applies.
   - **U65 (`bug_0258`)**: `deep_item_count` ignores string lengths inside containers, and `string`/`~`/`tojson`/`pprint`/`safe`/`escape`/`join`/`format` allocate `[s] * N` before charging fuel.
   - **U66 (`bug_0265`)**: `{% set a = a,a,a,a,a %}` repeated $k$ times constructs a shared DAG of $5^k$ leaves in $O(k)$ fuel; `StringInput` builtins (`trim`, `upper`, `lower`, `capitalize`, `indent`, `title`) stringify it unfueled and `min`/`max`/`sort`/`unique` compare two trees in $O(5^k)$ time without fuel.

The root cause is structural, not incidental: any general-purpose scripting template engine that lets templates **construct shared immutable DAGs** (tuples/lists/maps referencing variables, lazy `*` repetitions) and exposes **40+ built-in filters and operators** turns every single builtin, argument converter, comparison, and constant-folder into a potential exponential-time or OOM sink if any one path forgets to pre-charge deep walks.

Maintaining MiniJinja under ADR 0044 now carries a two-tier cost (ADR 0052):

- A 7-commit fork (`nchashch/minijinja`, branch `bevy_markup/3.1.0`) wired via `[patch.crates-io]` across five workspaces (`Cargo.toml`, `fuzz/`, `honggfuzz/`, `fuzzcheck/`, `test-fuzz/`).
- Because `[patch.crates-io]` does not apply to downstream crates depending on `bevy_markup`, `src/template.rs` must *also* maintain defensive wrappers (`checked_format`, `fueled_join`, `fueled_split`, `fueled_lines`, `fueled_escape`, `checked_string`, `checked_tojson`, `checked_pprint`, `checked_safe`, `json_filter`, `streaming_formatter`, `tera_tag_over_limit`)—and VM-level paths like `~`, `in`, `==`, and constant folding cannot be wrapped locally at all.

Meanwhile, ADR 0049's own measurements show two further forces:

- **Performance:** MiniJinja rendered tight loops 67–82% slower than Tera (13.4 µs vs 8.0 µs for 120 rows; 62.9 µs vs 34.6 µs for 600 rows, Criterion release) due to its general-purpose VM loop machinery.
- **Actual template surface:** Across all of `examples/assets/`, `tests/`, and `src/` doc examples (audited in ADR 0049 and re-checked in `examples/assets/`), real UI templates use path lookups, conditionals (`if`/`elif`/`else`, comparisons, boolean ops), loops (`for` over context data and small ranges), `include`/`extends`, parameterized components with a body slot (`examples/assets/shared/components.html`), auto-escaping, and `| json` (54 occurrences, predominantly for `data-l10n-args` and `data-with`). They use almost none of Jinja2's general-purpose scripting or 40-filter surface.
- **Fluent friction:** Passing template variables into Fluent currently takes a five-step round-trip every frame: `TemplateContext` → `| json` → HTML attribute escaping (`data-l10n-args='...'`) → `tl` HTML parse → entity unescaping → `serde_json::from_str` → `FluentArgs`.

This matches the pattern that already succeeded in ADR 0048 (own CSS parser), ADR 0050 (own selector engine), and ADR 0051 (SVG icon subset): owning the narrow, bounded subset `bevy_markup` actually needs instead of sandboxing a large general-purpose dependency.

## Decision

*Proposed — not yet implemented. Specific syntax, value types, and Fluent pipeline integration are open design questions to settle before acceptance.*

Replace MiniJinja with a small, purpose-built, security- and performance-oriented template engine owned by `bevy_markup` (`src/tpl/` or a standalone workspace crate, TBD), shifting complex data transformation into Rust + Bevy code and integrating Fluent as a first-class language feature:

1. **No value-graph amplification by construction.**
   - `TemplateContext` holds a finite, read-only tree of typed values built by Rust (`Null`, `Bool`, `Int`, `Float`, `Str`, `List`, `Map`—no cyclic or template-constructed shared DAGs).
   - Templates **cannot** construct nested collections from variables, repeat strings/lists with `*`, concatenate unbounded strings in loops (`~`), or mutate bindings (`namespace` / `set_global`). Without template-built DAGs or lazy repetitions, the entire U56/U62/U65/U66 class of amplification attacks becomes unexpressible.
2. **Direct streaming evaluation into a single bounded output.**
   - Every expression and statement streams directly into `BoundedOutput` (`MAX_RENDERED_BYTES`, default 16 MiB) with HTML auto-escaping on by default.
   - No intermediate `String`-allocating filter chains (`trim`, `upper`, `title`, `indent`, `format`, `pprint`, `sort`, `min`, `max`, `unique`, `groupby`) exist in the template engine. String formatting, sorting, filtering, and derived view-model state live in Rust + Bevy systems (or in Fluent for locale-dependent formatting and plurals).
3. **One unified resource budget (compile and render).**
   - Parse-time bounds: hard caps on input size, expression/block nesting depth, AST node count, and template reference cycles—eliminating stack-overflow classes like U57 and `bug_0182` on 2 MB worker threads.
   - Render-time bounds: a single configurable budget (`HtmlTemplateLimits`: step limit, call/include depth limit, and output byte limit) checked at every loop iteration, component call, and output write.
4. **Minimal, familiar syntax subset.**
   - Keep Jinja-compatible delimiters (`{{ ... }}`, `{% ... %}`, `{# ... #}`) so `src/md.rs` (`dedent_blocks`, `code_ranges`), existing examples, and author/LLM familiarity carry over with minimal churn.
   - Core constructs: path/index lookup (`a.b`, `a[i]`, `loop.index0`/`first`/`last`), literals, comparisons and boolean logic (`==`, `!=`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`), `if`/`elif`/`else`, `for` over context sequences (and bounded integer ranges), `include`/`extends`, and parameterized components with an optional body slot (replacing `macro`/`call`).
   - Escape hatches kept intentionally tiny: `| raw` (trusted HTML, opt-in) and `| json` (streamed directly into `BoundedOutput` from read-only context values, safe because context values cannot be amplified by templates).
5. **First-class Fluent support.**
   - Native template syntax for localized messages with typed arguments passed straight from `TemplateContext` to `FluentArgs` (no `| json` → HTML escape → `tl` → `serde_json` round-trip), plus fallback text when no locale is active or a message is missing.
   - Exact integration with `HtmlUiSystems::{Render, Localize, Build}`, `ActiveLocale` swaps, and `data-l10n-name` DOM overlays is an open question below.

## Alternatives considered

- **Keep MiniJinja + fork + local wrappers (status quo, ADR 0049 & 0052).** Preserves full Jinja2 compatibility and avoids another template migration. Rejected as the long-term equilibrium because every new fuzzing cycle exposes another unwrapped builtin or VM edge case (`U56`→`U66` in four days), `[patch.crates-io]` leaves crates.io dependents on unpatched 3.1.0, and the crate pays both MiniJinja's +67–82% tight-loop render overhead and ongoing fork maintenance.
- **Keep MiniJinja with `builtins` disabled.** Removes most filter sinks (`trim`, `min`, `max`, `sort`, `format`, `tojson`), while keeping MiniJinja's parser/VM. Still leaves VM-level DAG construction (`{% set a = a,a,a,a,a %}`), `[x] * 10⁸`, `~`, `in`, `==`, constant folding, `safe`, `escape`, stack depth (U57), and the `[patch.crates-io]` gap for crates.io users, while losing the ergonomics of Jinja's builtins anyway.
- **Return to Tera + `src/tera_check/` (pre-ADR 0049).** Reintroduces ~2,400 lines of static analysis that had its own six undercharging bugs and refused benign nested loops by shape.
- **Compile-time Rust templates (Askama, Maud, RSX macros).** Eliminates untrusted runtime template parsing entirely, but breaks `bevy_markup`'s core asset-driven workflow (hot-reloading `.html`/`.md` assets, user/moddable UI templates, and runtime theme/template swapping from ADR 0001).
- **Drop templates completely (static HTML + DOM bindings).** Cleanest security boundary, but loses loops (`for` over inventory slots, quest lists, party frames), conditionals, and reusable UI components—forcing apps to assemble HTML strings in Rust or give up declarative lists.

## Consequences

*(Projected; `[INFERENCE]` until prototyped and benchmarked.)*

- **Gained:**
  - Structural elimination of the DAG-amplification and unfueled-builtin DoS classes (`U56`, `U62`, `U64`, `U65`, `U66`) for *both* this repository and crates.io consumers.
  - Removal of `minijinja` (and its `[patch.crates-io]` fork across five workspaces) and `src/template.rs`'s ~400 lines of defensive filter wrappers; zero external template dependency `[INFERENCE]`.
  - Faster template rendering on tight loops than MiniJinja (direct streaming AST/bytecode walk without MiniJinja's dynamic `Value`/object-repr dispatch) `[INFERENCE]`.
  - Zero-JSON-round-trip Fluent localization with typed arguments passed directly from `TemplateContext`.
- **Cost & risks:**
  - **Second template breaking change** after ADR 0049 (mitigated if decided and landed before the next crates.io release so users migrate once).
  - **Custom dialect:** users coming from Jinja2/Tera will hit parse errors on filters (`| upper`, `| sort`, `| format`), `{% set %}`, and list/dict expressions; clear error diagnostics directing them to Rust (`TemplateContext`) or Fluent will be essential.
  - **Owned maintenance & fuzzing surface:** `bevy_markup` owns the lexer, parser, evaluator, and error reporting (~600–1,200 LOC estimated `[INFERENCE]`), which must be covered by unit, property, differential, and `cargo-fuzz`/`honggfuzz` tests like `src/css/` and `src/cascade/selector.rs`.

## Open questions (to resolve before acceptance)

1. **Crate boundary:** internal module (`src/tpl/` inside `bevy_markup`) or a separate reusable crate (in-repo workspace member or standalone)?
2. **Exact language surface:**
   - Are `{% set %}` bindings forbidden completely, or allowed only as non-allocating aliases to existing paths/scalars?
   - Are arithmetic (`+`, `-`, `*`, `/`), inline small static lists (`for tab in ["items", "gear"]`), or `range(start, end)` needed, or should all of those come from Rust?
   - Component/macro syntax: keep Jinja's `{% macro %}`/`{% call %}` + `{% import %}`, or a cleaner component syntax?
   - How should `data-with` work—keep `| json` on finite context values, or make `data-with` first-class/typed too?
3. **First-class Fluent design:**
   - Syntax (`{{ t("key", hp=hp) }}`, `{% t "key" hp=hp %}fallback{% endt %}`, or both) and whether `data-l10n-id` / `data-l10n-args` / `data-l10n-name` remain supported alongside it.
   - Pipeline architecture: resolve Fluent during `Render` (re-rendering on `ActiveLocale` change) vs. keeping `Localize` separate via typed slot metadata (zero JSON round-trip *and* zero re-render on locale swap) vs. how DOM overlays (`data-l10n-name`) map into it.
4. **Pipeline boundary:** keep `template → HTML string → tl → DOM` initially (lowest blast radius), or compile templates directly to DOM/slot instructions?
5. **Migration & benchmarks:** port `examples/assets/` on a trial branch and measure against MiniJinja and Tera's ADR 0049 Criterion/Divan baselines before accepting.
