# 53. Own a small, bounded template engine with first-class Fluent instead of MiniJinja

| Field | Content |
|---|---|
| `ADR` | `0053` |
| `Title` | Own a small, bounded template engine with first-class Fluent instead of MiniJinja |
| `Date` | 2026-11-29 09:59 +0400 |
| `Author` | Gemini (Google), via Antigravity |
| `Commit` | `e99192e` (merged fast-forward from branch `own-templates`) |
| `Status` | Accepted (2026-11-29, after empirical evaluation on branch `own-templates`; supersedes ADRs 0049 and 0052) |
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

*Proposed — design resolved via design review on 2026-11-29; to be implemented and benchmarked on a trial branch against MiniJinja and Tera's ADR 0049 baselines before acceptance.*

Replace MiniJinja with a small, purpose-built, security- and performance-oriented template engine owned by `bevy_markup` (`src/tpl/`), keeping the existing `template → HTML → tl → DOM` pipeline first so blast radius stays small (extractable into a standalone crate later if warranted):

1. **Read-only value model (`TemplateValue`) — no value-graph amplification by construction.**
   - `TemplateContext` wraps `BTreeMap<String, TemplateValue>` where `TemplateValue` is `Null | Bool(bool) | Int(i64) | Float(f64) | Str(String) | List(Vec<TemplateValue>) | Map(BTreeMap<String, TemplateValue>)`.
   - A lightweight `serde::Serializer` keeps `TemplateContext::insert`, `with`, and `from_serialize` working unchanged for any `Serialize` type, while decoupling the public API from third-party value crates and converting `Int`/`Float`/`Str` cleanly into `FluentValue`.
   - Expressions evaluate only to borrowed references into the finite `TemplateContext` or to scalars (`Null`, `Bool`, `Int`, `Float`, bounded literals). Templates **cannot** construct nested tuples/lists/maps from variables, repeat strings/lists with `*`, concatenate unbounded strings (`~`), or mutate bindings (`{% set %}` / `namespace`). Without template-built DAGs or lazy repetitions, the entire U56/U62/U65/U66 class of amplification attacks becomes unexpressible.
2. **Strict, minimal Jinja-compatible syntax subset & direct streaming.**
   - Keep Jinja-compatible delimiters (`{{ ... }}`, `{% ... %}`, `{# ... #}`) so `src/md.rs` (`dedent_blocks`, `code_ranges`), existing examples, and author/LLM ergonomics transfer cleanly.
   - Expressions: path/index lookup (`a.b`, `a[0]`, `loop.index0`/`first`/`last`), literals, comparisons and boolean logic (`==`, `!=`, `<`, `<=`, `>`, `>=`, `and`, `or`, `not`, `is defined`), basic numeric arithmetic (`+`, `-`, `*`, `/` on numbers only—never `*` on strings/lists), `len(x)` / `x | length`, and step-budgeted `range(a, b)`.
   - Statements: `if`/`elif`/`else`, `for x in path` (plus literal-only static lists like `for tab in ["items", "gear"]` and `range(...)`), `raw`/`endraw`.
   - Output streams directly into `BoundedOutput` with HTML auto-escaping on by default. Only two escape-hatch helpers exist: `| raw` (trusted HTML, opt-in) and streaming JSON—both `{{ json(k=v, ...) }}` (for `data-with` without constructing a map `Value`) and `{{ val | json }}` (for existing read-only context values).
   - No general string/collection transform filters (`trim`, `upper`, `title`, `indent`, `format`, `pprint`, `sort`, `min`, `max`, `unique`, `groupby`): data preparation lives in Rust + Bevy systems (e.g. `grid.html`'s `"slot-" ~ item.id == selected` becomes typed context fields `selected_kind`/`selected_id`), and locale-dependent formatting/plurals live in Fluent.
3. **Jinja-compatible composition with hard depth bounds.**
   - Keep `{% include %}`, `{% extends %}`/`{% block %}`, `{% import "..." as ns %}`, `{% macro name(params with defaults) %}`, and `{% call ns.name(...) %}...{% endcall %}` (`caller()` / `caller is defined`), reusing `resolve_references` (relative paths, loader dependency tracking, load-time cycle rejection).
   - Enforce a hard call/include nesting depth cap (`max_depth`) alongside the shared step budget so recursive/fan-out macro calls cannot overflow the stack or stall a render.
4. **First-class Fluent integrated into `Render` (while preserving `Localize` overlays).**
   - Support both inline expression shorthand `{{ t("key", a=x, ...) }}` (for short labels and HTML attributes, falling back to key name or an optional fallback) and block form `{% t "key" a=x ... %}fallback body{% endt %}` (rendering rich fallback HTML/Markdown when `ActiveLocale` is `None` or the key is missing; `"t"`/`"endt"` added to `src/md.rs` `block_tag`).
   - Native template Fluent calls resolve during `Render` against `ActiveLocale`, passing typed `TemplateValue`s directly into `FluentArgs` with zero JSON round-trip. String arguments are HTML-escaped before Fluent formatting while translator markup in `.ftl` passes through unescaped (matching `l10n.rs`). `render_templates` watches `ActiveLocale` changes/reloads (identical-render check + in-place DOM reconciliation keep entities intact).
   - Existing `data-l10n-id` / `data-l10n-args` / `data-l10n-name` remain supported in `Localize` so attribute-preserving DOM overlays and `fluent_oracle` continue to work unchanged.
5. **Undefined behavior and explicit resource limits.**
   - Keep `SemiStrict` undefined behavior (`{% if missing %}` is `false`, `missing is defined` is supported, printing or iterating an undefined value fails the render as `RenderedHtml::Failed`).
   - Replace opaque VM `fuel` with explicit domain-level bounds in `HtmlTemplateLimits { max_steps, max_output_bytes, max_depth }` (plus fixed compile-time caps on template source size, expression/block nesting depth, and AST node count so a 2 MB worker thread can never stack-overflow during load).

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

## Trial & acceptance criteria

1. Implement `src/tpl/` on a dedicated trial branch (`own-templates`), porting `src/template.rs`, `src/html.rs`, `src/md.rs`, `src/build.rs`, `src/fuzz.rs`, `examples/assets/`, and tests (removing `minijinja` and the five `[patch.crates-io]` entries).
2. Measure against MiniJinja and Tera's ADR 0049 baselines with Criterion and Divan (`benches/pipeline.rs`, `benches/pipeline-divan.rs`, especially the 120-row and 600-row loop workloads where MiniJinja regressed +67–82% over Tera).
3. Verify ADR 0044 bounds on a 2 MB thread (debug & release) across `bug_0253`, `bug_0256`, `bug_0258`, `bug_0265` shapes, proptest properties, and a fuzz run over the `html` corpus.
4. Record measured results in a `## Results` section (as in ADR 0049) and supersede ADRs 0049 and 0052 upon acceptance.

## Results

Measured on branch `own-templates` (2026-11-29) before fast-forward merging into `main`:

1. **Code size & dependency removal:**
   - `src/tpl/` (`mod.rs`, `value.rs`, `lexer.rs`, `parser.rs`, `eval.rs`): **2,651 non-blank, non-comment production lines** (3,105 total including 191 test lines).
   - `src/template.rs` shrank by **1,035 lines** (+291 / −1,326), deleting all MiniJinja filter wrappers, size estimators, and `tera_tag_over_limit`.
   - Removed `minijinja` from `Cargo.toml` and dropped the git `[patch.crates-io]` fork across all five workspaces (`Cargo.toml`, `fuzz/`, `honggfuzz/`, `fuzzcheck/`, `test-fuzz/`).

2. **Performance (Criterion & Divan release, compared to ADR 0049 baselines):**

   | Benchmark | Tera (ADR 0049) | MiniJinja + fuel (ADR 0049) | `src/tpl/` (ADR 0053) | vs MiniJinja | vs Tera |
   |---|---:|---:|---:|---:|---:|
   | `render-compiled` (120 rows) | 8.0 µs | 13.4 µs | **4.44 µs** | **3.0× faster (−67%)** | **1.8× faster (−45%)** |
   | `render-compiled` (600 rows) | 34.6 µs | 62.9 µs | **20.81 µs** | **3.0× faster (−67%)** | **1.7× faster (−40%)** |
   | `render` one-off (120 rows) | 15.1 µs | 17.2 µs | **6.97 µs** | **2.5× faster (−59%)** | **2.2× faster (−54%)** |
   | `render` one-off (600 rows) | 42.0 µs | 68.2 µs | **22.63 µs** | **3.0× faster (−67%)** | **1.9× faster (−46%)** |

   Divan `render` (compile + render): **82 allocations (6.50 KB)** at *both* 120 and 600 rows — **0 per-row heap allocations** during rendering.

3. **Security & fuzzing (15 minutes per fuzzer on `html` target, ~35M+ total executions):**
   - **libFuzzer + ASan:** 1.07M runs (65,013 initial corpus/seed files, `cov: 11810`, `ft: 66836`, 742 MB peak RSS) — **0 crashes, 0 timeouts, 0 ASan findings**.
   - **honggfuzz (4 threads):** 29.84M iterations (33,196/s, slowest unit 133 ms, 119 MB peak RSS, +5,740 corpus units) — **0 crashes, 0 timeouts**.
   - **fuzzcheck:** 3.05M iterations (`cov: 550/1256`) — **0 failures**.
   - **test-fuzz / AFL++:** ~1.3M runs in session (6.17M cumulative, 14,719 edges) — **0 saved crashes, 0 saved hangs**.
   - All `bug_0253`, `bug_0256`, `bug_0258`, `bug_0265` amplification payloads fail at compile time; deep chains/blocks reject safely on a 2 MB thread.

4. **Test suite:** All unit (`237`), integration (`html_ui`, `content_lint` across every example/theme/locale, `signals`, `windowing_model`, property/stateful/model suites), `fuzz::` (`10`), example checks, and `cargo doc --no-deps` pass with `-D warnings`.

ADRs 0049 and 0052 are superseded by this record.
