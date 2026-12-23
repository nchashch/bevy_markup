---
title: "Templates are rendered by bevy_markup's own engine; MiniJinja, its fuel and its patch are gone"
author: Nikita
date: 2026-12-23
branch: main
cost: { minutes: 1, tokens: 1327 }
id: l-e0e45519
scope: repo
status: active
replaces: l-b1dadea6
src: agent
touches:
  - src/template.rs
  - testing/unit/template.rs
---

## Decided
ADR 0053 (2026-11-29) replaced MiniJinja (ADR 0049's fuel, ADR 0052's patched fork) with bevy_markup's own bounded template engine. Its grammar leaves out `set`, `~`, `*` repetition and collection-building expressions, so the amplification attacks the fuel was fighting (bug_0253, bug_0258, bug_0265) can't be written: they fail to load as syntax errors. Every render is bounded by steps, output bytes and depth (`HtmlTemplateLimits`, default 250,000 / 16 MiB / 32).

## Tried and ruled out
- MiniJinja on fuel plus wrapper filters and a patched fork: each Nightly found another unbounded builtin (U56–U66), and `[patch]` never reaches apps that depend on bevy_markup.

## Watch out
- Anything recursive by name (blocks, includes, macro calls) must count toward `max_depth`: a block nested in a block of the same name rendered itself until the stack overflowed (bug_0280); duplicate block names are now a syntax error.
- The UPSTREAM U56–U66 MiniJinja entries stay until reported upstream, but don't reach bevy_markup.

In the code: src/tpl/ (parser.rs, eval.rs, mod.rs), src/template.rs (`HtmlTemplateLimits`, `is_markup_extension`), testing/unit/template.rs (`amplification_payloads_rejected_at_compile_time`).
