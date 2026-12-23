---
title: "Capitalize follows Chrome, which moved to full titlecase in version 159"
author: Nikita
date: 2026-12-20
branch: main
cost: { minutes: 15, tokens: 219420 }
id: l-3e2cf6ea
scope: repo
status: active
src: agent
touches:
  - testing/unit/build.rs
  - src/tpl/parser.rs
  - src/tpl/eval.rs
  - CHANGELOG.md
  - src/build/text.rs
---

## Decided
`text-transform: capitalize` tracks Chrome through the browser oracle. Chrome 159 (Dec 2026) switched to CSS Text 3's rules: the first *letter* of a word (past `_`-style connector punctuation; a leading digit means nothing to capitalize) takes its *full* titlecase mapping (ß → Ss, ﬁ → Fi, ŉ → ʼN). Chrome 156 used the single-character mapping and left those as written. We followed Chrome 159, because it now matches the spec.

## Tried and ruled out
Naming `LanguageIdentifier` for the root locale needs `icu_locale_core` as a direct dependency. Instead, `"und".parse()` lets inference pick the type, so no dependency is added.

## Watch out
A red "Browser oracle references match current Chrome" nightly with no code change means Chrome changed. Regenerate with a local Chromium of the same or newer version, then make bevy_markup match.

In the code: src/build/text.rs `capitalize`; tests/vectors/text_transform_unicode; testing/unit/build.rs `text_transform_cases`.
