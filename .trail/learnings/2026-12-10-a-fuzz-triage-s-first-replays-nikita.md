---
title: "A fuzz triage's first replays can time out on the build and look like a new finding"
author: Nikita
date: 2026-12-10
branch: main
cost: { minutes: 71, tokens: 696364 }
id: l-df1d24ed
scope: repo
status: active
src: agent
touches:
  - ".aiwg/activity.log"
  - ".github/workflows/nightly.yml"
  - scripts/fuzz-triage.sh
  - AGENTS.md
  - scripts/mutants-groups.sh
  - src/ftl/resolve.rs
  - testing/unit/ftl.rs
  - testing/unit/ftl_parser.rs
  - testing/unit/ftl_resolve.rs
  - testing/unit/svg.rs
---

## Decided
A replay that the triage lists as "unclassified" with exit status 124 and no replay output was a build timeout, not a crash. Replay it again on a warm build before archiving or filing anything.
To check new tests against a CI run's survivors, map the survivor names (file + description, line numbers stripped) onto `cargo mutants --list` at the current commit and run only those, in place, with the group's features and only the test binary the new tests live in.

## Tried and ruled out
Treating the first two "svg: unclassified" inputs of Nightly 48352977383 as a new signature: both ran in 0 ms once the fuzz target was built, and both were bug_0273 inputs like the other 33.
`-j` with `--in-place`: cargo-mutants refuses the combination. An outer `timeout` around the run: at ~100 s a mutant (debug lib tests with `svg,fuzzing`) it killed the run partway; the tree was restored, but the remaining mutants were never tried.

## Watch out
The triage wraps each replay in a 120 s timeout, and the first replays also compile the fuzz target (several minutes at two jobs). A cold build therefore turns the first inputs into fake findings and archives one under a new signature.

In the code: scripts/fuzz-triage.sh, the `timeout 120 cargo fuzz run` replay loop; the `.log.rss` file next to each replay log holds "Command exited with non-zero status 124". The fix would be one `cargo fuzz build` before the loop (not done yet).
Struct-field-deletion mutants ignore `--re` and always run, so a filtered run is longer than its list. In-place runs rewrite `src/`: no other build or edit until they finish. Every SVG `style` attribute is charged its own length² / 256, so a work comparison between two `style` values of different lengths passes on the length alone — keep the compared texts the same length. Code behind `cfg(feature = "fuzzing")` survives every mutant unless the group enables `fuzzing`.

In the code: scripts/mutants-groups.sh (features per group; svg = "svg,fuzzing"), testing/unit/svg_bounds.rs `radii_resolve_against_fonts_and_viewports`.
