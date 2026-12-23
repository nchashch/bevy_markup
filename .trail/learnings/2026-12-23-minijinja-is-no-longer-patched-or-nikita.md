---
title: "MiniJinja is no longer patched or used: the template guards live in bevy_markup's own engine"
author: Nikita
date: 2026-12-23
branch: main
cost: { minutes: 1, tokens: 1327 }
id: l-2d8d6215
scope: repo
status: active
replaces: l-cf94f2b2
src: agent
touches:
  - docs/agents/bugs/UPSTREAM.md
---

## Decided
The `[patch.crates-io] minijinja` fork and its local guards (`checked_format`, the fueled filters, the tag limit) went away with ADR 0053: templates are rendered by `src/tpl/`, and MiniJinja isn't in any manifest or lockfile. Don't re-add the patch or the five-manifest sync rule.

## Tried and ruled out
- Keeping MiniJinja patched until upstream released the fixes: the fixes kept coming (U56–U66) and apps never got the patch.

## Watch out
- The MiniJinja reports (bug_0265, UPSTREAM U56–U66, the private minijinja-report) are history for MiniJinja users, not open bevy_markup bugs.

In the code: src/tpl/, docs/agents/adr/0053*.md, docs/agents/bugs/UPSTREAM.md (U56–U66).
