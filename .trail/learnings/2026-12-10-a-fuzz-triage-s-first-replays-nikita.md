---
title: "A fuzz triage's first replays can time out on the build and look like a new finding"
author: Nikita
date: 2026-12-10
branch: main
cost: { minutes: 30, tokens: 335924 }
id: l-df1d24ed
scope: repo
status: active
src: agent
touches:
  - ".aiwg/activity.log"
  - ".github/workflows/nightly.yml"
  - scripts/fuzz-triage.sh
---

## Decided
A replay that the triage lists as "unclassified" with exit status 124 and no replay output was a build timeout, not a crash. Replay it again on a warm build before archiving or filing anything.

## Tried and ruled out
Treating the first two "svg: unclassified" inputs of Nightly 48352977383 as a new signature: both ran in 0 ms once the fuzz target was built, and both were bug_0273 inputs like the other 33.

## Watch out
The triage wraps each replay in a 120 s timeout, and the first replays also compile the fuzz target (several minutes at two jobs). A cold build therefore turns the first inputs into fake findings and archives one under a new signature.

In the code: scripts/fuzz-triage.sh, the `timeout 120 cargo fuzz run` replay loop; the `.log.rss` file next to each replay log holds "Command exited with non-zero status 124". The fix would be one `cargo fuzz build` before the loop (not done yet).
