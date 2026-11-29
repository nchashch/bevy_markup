# bevy_markup

![The world example: walking 3D units with styled nameplates (ally, hostile and neutral frames) and the HUD buttons](./examples/screenshots/world.png)

Write game UI the way you'd write a web page, and get native
[Bevy](https://bevyengine.org) UI out of it — no browser, no web view.

Describe your UI in HTML or Markdown templates, style it with CSS, and
translate it with [Fluent](https://projectfluent.org). `bevy_markup` builds
ordinary Bevy UI entities (`Node`, `Text`, `TextSpan`, `ImageNode`,
`ViewportNode`) that lay out and render with Bevy itself.

> **Early development.** The API is unstable and breaking changes are expected
> between `0.x` releases. Check [CHANGELOG.md](CHANGELOG.md) before upgrading.

## Quickstart

```html
<!-- examples/assets/quickstart/hello.html -->
<h1 data-l10n-id="hello-title">Hello, HTML!</h1>
<p data-l10n-id="hello-greeting" data-l10n-args='{{ json(name=player) }}'>Welcome, {{ player }}.</p>
<div class="wallet">
  <p data-l10n-id="hello-coins" data-l10n-args='{{ json(coins=coins) }}'>You have {{ coins }} coins.</p>
  <div class="actions">
    <p id="add-coin" class="action" autofocus data-on-click="add-coin" data-l10n-id="hello-add-coin">+ Add a coin</p>
    <p id="language" class="action" data-on-click="switch-language" data-l10n-id="hello-language">Language</p>
  </div>
</div>
```

```css
/* examples/assets/quickstart/style.css */
html {
  color: #e6e6e6;
  font-family: serif;
  font-size: 24px;
  border-image: url("../shared/frame.png") 16 fill stretch; /* 9-slice frame */
  border-width: 16px;
  padding: 20px 32px;
}
.action { color: #f0b429; }
.action:focus-visible { outline: 3px solid #7fdbff; }
```

```ftl
# examples/assets/quickstart/locales/en-US/hello.ftl
hello-greeting = Welcome, <b>{ $name }</b>.
hello-coins =
    { $coins ->
        [0] You have <em>no</em> coins.
        [one] You have <em>one</em> coin.
       *[other] You have <em>{ $coins }</em> coins.
    }
```

```rust
use bevy::prelude::*;
use bevy_markup::prelude::*;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins, BevyMarkupPlugin))
        .add_systems(Startup, setup)
        .run();
}

fn setup(mut commands: Commands, assets: Res<AssetServer>) {
    commands.spawn(Camera2d);
    commands.insert_resource(DefaultStylesheet::new(assets.load("quickstart/style.css")));
    commands.insert_resource(ActiveLocale::new(assets.load("quickstart/locales/en-US/main.ftl.ron")));
    commands.spawn((
        HtmlUi::new(assets.load("quickstart/hello.html")),
        TemplateContext::new().with("player", "Ada").with("coins", &0),
    ));
}
```

Run it with `cargo run --example quickstart` (includes clickable buttons,
runtime language switching, and keyboard/gamepad focus).

## Features

- **HTML, Markdown & templates** — Author UI in `.html`/`.htm` or `.md`/`.markdown`
  templates (CommonMark + GFM tables, strikethrough, task lists, footnotes)
  with Jinja-style conditionals, loops, inheritance (`{% extends %}`),
  includes, reusable macros (`{% import %}` / `{% call %}`), and
  `{{ json(...) }}`.
- **Built-in Fluent localization** — Localize inline from templates with
  `{{ t("key", a=x) }}` / `{% t %}`, or via `data-l10n-id` attributes — with
  plurals, selectors, inline markup overlays, and Markdown messages.
- **CSS layout & styling** — Flexbox and CSS Grid (including named lines and
  areas), combinators, `:hover`/`:active`/`:focus`/`:focus-visible`, `calc()`,
  `var()`, 9-slice frames (`border-image`), color transitions, inline
  `style="..."`, and per-glyph font fallback chains (with optional OS fonts).
- **Declarative interaction** — Wire buttons, links (`<a href>`), forms
  (`<form data-on-submit>`), tooltips (`data-tooltip`), text fields
  (`<input type="text">`), and custom elements (`is="..."`) straight in markup
  and route events with `app.on_html_click("buy", system)`.
- **Browser-style focus & gamepad navigation** — `tabindex`, `autofocus`,
  directional and Tab navigation, modal roots (`HtmlModal`), and focus
  preservation across updates. You bind your own keys/gamepad buttons.
- **Game UI building blocks** — Anchored popovers (`HtmlAnchor`), 3D
  world-space nameplates (`HtmlWorldAnchor`), live camera or image `<canvas>`
  render targets (`HtmlCanvases`), icon-subset `.svg` and inline `<svg>`
  (`svg` feature), and windowed culling (`HtmlWindowed`) for long scrolling
  lists.
- **In-place reactive updates & hot-reload** — Mutate `TemplateContext`, swap
  themes (`DefaultStylesheet`) or languages (`ActiveLocale`), or edit assets at
  runtime (`hot-reload` feature). Unchanged subtrees are reused, and existing
  entities keep their hover, focus, and attached components.
- **Safe for untrusted / moddable UI** — Templates, CSS, Fluent files, and
  SVGs all enforce explicit work, nesting, and memory limits as defense in
  depth.

See the crate docs (`cargo doc --open`) for the full guide, exact CSS subset,
and template syntax reference.

### Current limitations

- Implicit grid tracks beyond the declared template are placed `auto`, and
  sibling combinators only match next to the subject.
- Form controls are currently limited to text inputs and buttons (no
  `<select>`, checkboxes, or built-in scrollbar widget yet).
- Full stylesheet swaps and large non-windowed structural rebuilds scale with
  document size (value-only updates, pseudo-class restyles, and `HtmlWindowed`
  scrolling lists are scoped).

## Installation

```sh
cargo add bevy_markup
```

`bevy_markup` depends on a minimal slice of Bevy (`default-features = false`),
so rendering, windowing, picking backends, and input remain your app's choice.

| Feature | What it enables |
|---|---|
| `text-input` | `<input type="text">` backed by Bevy's editable-text widget |
| `system_fonts` | Include installed OS fonts in the CSS font fallback chain |
| `svg` | `.svg` images (`<img>`, `border-image`, `background-image`) and inline `<svg>` (`currentColor`) in a bounded icon subset |
| `hot-reload` | Bevy's file watcher so edited templates, CSS, and Fluent files reload live |
| `hotpath` / `hotpath-alloc` | Optional [hotpath](https://hotpath.rs) profiling of pipeline systems (zero dependency when off) |
| `dev-tools` | Examples-only localhost BRP + MCP QA harness |

### Bevy compatibility

| `bevy_markup` | Bevy |
|---|---|
| `0.5` – `0.8` | `0.20` |
| `0.1` – `0.4` | `0.19` |

## Examples

```sh
cargo run --example quickstart                     # minimal HTML + CSS + Fluent app
cargo run --example demo                           # themes, languages, scrolling, 9-slice frames
cargo run --example grid                           # CSS Grid layouts (auto-fill, paper doll, cards)
cargo run --example menu                           # focus, sliders, modals, tooltips, template macros
cargo run --example world                          # 3D world-anchored nameplates with distance fade
cargo run --example canvas                         # live 3D camera portrait inside a <canvas>
cargo run --example markdown                       # localized Markdown documents with embedded HTML
cargo run --example inputs --features text-input   # editable text fields and form state
cargo run --example svg --features svg             # inline <svg>, SVG images, and 9-slice frames
cargo run --example hot-reload --features hot-reload # live template/CSS reload on save
```

All examples work with mouse, keyboard, and gamepad. See
[examples/README.md](examples/README.md) for all 18 examples, screenshots,
controls, gamepad mapping notes, and `dev-tools`.

## How it works

Every `HtmlUi` entity flows through three `PostUpdate` stages:

![bevy_markup rendering pipeline](./docs/pipeline.svg)

1. **Render** — Runs the bounded template engine against `TemplateContext` (and
   `ActiveLocale` for inline `{{ t(...) }}` calls). Markdown templates are
   compiled to HTML once at asset load with template tags kept intact.
2. **Localize** — Applies `data-l10n-id` Fluent translations and inline markup
   overlays from `ActiveLocale`, falling back to the template's own content.
3. **Style & Build** — Cascades CSS and reconciles the DOM against existing
   Bevy entities (matched by `id`, then position). Unchanged subtrees are
   skipped, and style-only changes update entities in place.

## Testing & quality

`bevy_markup` is verified in layers:

- **Browser & Fluent oracles** — Test vectors are cross-checked against
  headless Chrome (styles & layout) and Mozilla's `@fluent/dom` (localization),
  re-verified nightly.
- **Property, state-machine & golden tests** — Randomized stylesheets,
  documents, and update sequences validate invariants (such as in-place restyle
  matching fresh build), alongside software-GPU golden screenshots.
- **Continuous fuzzing & mutation testing** — Nightly CI fuzzes all five input
  parsers (`html`, `md`, `css`, `ftl`, `svg`) across four engines (libFuzzer
  and honggfuzz for 120 minutes on `html`/`css` and 60 minutes on
  `md`/`ftl`/`svg`, plus fuzzcheck and AFL++ for 30 minutes each), runs
  Criterion and Divan benchmarks, and runs `cargo-mutants` twice a week.

Run the local suite with `cargo test`. See
[docs/agents/skills/testing.md](docs/agents/skills/testing.md) for the full
testing setup, and [AGENTS.md](AGENTS.md) for contributor and architecture
notes.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
