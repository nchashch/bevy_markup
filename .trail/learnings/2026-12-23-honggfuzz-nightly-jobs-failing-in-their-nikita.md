---
title: "Honggfuzz nightly jobs failing in their first minute mean the build cache lost the fuzzer binary, not a code bug"
author: Nikita
date: 2026-12-23
branch: main
cost: { minutes: 13, tokens: 129747 }
id: l-e8cdca40
scope: repo
status: active
src: agent
touches:
  - scripts/fuzz-setup.sh
  - scripts/fuzz-honggfuzz.sh
---

## Decided
When every honggfuzz job of a Nightly fails within a minute with "edges ? → ?" and no crash, decrypt one sealed log first: "cannot execute hfuzz_target/honggfuzz" means the restored build cache has the honggfuzz crate built but not the fuzzer binary its build script copies into hfuzz_target/. The scripts now `cargo clean -p honggfuzz` when the binary is missing, so the build script runs again (UPSTREAM U68).

## Tried and ruled out
Blaming the commit the failures started on (15abf37, Dec 20): its code built fine; the failures started because cache.yml saved a new fuzz-honggfuzz cache that day (partial restore, rebuild, save). The rust-cache action SHA was the same before and after.

## Watch out
rust-cache deletes every file at the top of a target dir before saving, and honggfuzz-rs's build.rs has no rerun-if, so `cargo hfuzz build` happily "finishes in 0.14s" without the binary. The sealed log is the only place the real error shows; the job summary only says "failed (status 1)".

In the code: scripts/fuzz-setup.sh, scripts/fuzz-honggfuzz.sh; decrypt with `age -d -i ~/.config/bevy_markup/fuzz-artifacts.key` on the `fuzz-sealed-honggfuzz-<target>` artifact, file fuzz-private/honggfuzz-<target>.log.
