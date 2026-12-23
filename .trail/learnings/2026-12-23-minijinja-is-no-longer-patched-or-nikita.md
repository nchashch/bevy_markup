---
title: "MiniJinja is no longer patched or used: the template guards live in bevy_markup's own engine"
author: Nikita
date: 2026-12-23
branch: main
cost: { minutes: 30, tokens: 162910 }
id: l-2d8d6215
scope: repo
status: active
replaces: l-cf94f2b2
src: agent
touches:
  - docs/agents/bugs/UPSTREAM.md
  - ".aiwg/activity.log"
  - ".aiwg/index.md"
  - ".aiwg/intake/project-intake.md"
  - ".aiwg/intake/solution-profile.md"
  - CHANGELOG.md
  - Cargo.lock
  - Cargo.toml
  - README.md
  - testing/fuzz/fuzzcheck/Cargo.lock
---

## Decided
The `[patch.crates-io] minijinja` fork and its local guards (`checked_format`, the fueled filters, the tag limit) went away with ADR 0053: templates are rendered by `src/tpl/`, and MiniJinja isn't in any manifest or lockfile. Don't re-add the patch or the five-manifest sync rule.
A release bumps bevy_markup's version line in each fuzz driver's own lockfile by hand, so the
tree stays clean after the next fuzz build and nothing else in those lockfiles moves.

## Tried and ruled out
- Keeping MiniJinja patched until upstream released the fixes: the fixes kept coming (U56–U66) and apps never got the patch.
`cargo update -p bevy_markup --offline` in a driver crate: it also re-resolved unrelated
packages (in the honggfuzz driver a proc-macro moved from syn 2.0.119 to syn 3.0.10), which
can break the drivers pinned to a verified nightly and honggfuzz =0.5.62.

## Watch out
- The MiniJinja reports (bug_0265, UPSTREAM U56–U66, the private minijinja-report) are history for MiniJinja users, not open bevy_markup bugs.

In the code: src/tpl/, docs/agents/adr/0053*.md, docs/agents/bugs/UPSTREAM.md (U56–U66).
The 0.9.0 release forgot these lockfiles entirely; they kept 0.9.0 until 0.10.0.

In the code: testing/fuzz/{fuzzcheck,honggfuzz,libfuzzer,test-fuzz}/Cargo.lock —
`sed -i '/^name = "bevy_markup"$/{n;s/^version = "OLD"$/version = "NEW"/}'`, then
`cargo metadata --locked --offline --format-version 1` in each to confirm it still resolves.
