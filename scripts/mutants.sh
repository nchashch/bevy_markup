#!/bin/sh
# Mutation testing (cargo-mutants) over bevy_markup's library code: every mutant
# rebuilds bevy_markup and relinks the selected test binaries. Fast settings (each
# measured; see Cargo.toml `[profile.mutants]`): the `mutants` profile (no
# debug info, optimized dependencies), Bevy linked dynamically, and only the
# tests that run get built (`--cargo-arg`; `--cargo-test-arg` would reach
# only the test run, and the build step would link every test binary and
# example).
# Usage: scripts/mutants.sh [--group <name> | --full] [extra cargo-mutants args,
#        e.g. --file src/cascade.rs, --shard 0/4]
#   --group: one of CI's groups (scripts/mutants-groups.sh: css, templates,
#            build, interaction, svg; css-slow and build-slow: the slow
#            property suites over those files): its files, test binaries
#            and features
#   default: unit tests + tests/html_ui.rs (vectors and oracles) + tests/stateful.rs
#            over the whole library
#   --full:  also proptest, quickcheck and layout properties
# Results: target/mutants.out/{caught,missed,timeout,unviable}.txt; reruns
# with --iterate skip mutants already caught.
#
# cargo-mutants copies the source tree per job and ignores nested
# .gitignore files, so the fuzz drivers' build caches (GBs) are moved aside
# for the run and restored afterwards, even on interruption. Copies go to
# $BEVY_MARKUP_MUTANTS_TMP (default ~/.cache/bevy_markup-mutants); each job builds its own
# target dir once. Needs `cargo install cargo-mutants`.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd)

tests="--features=bevy/dynamic_linking --cargo-arg=--lib --cargo-arg=--test=html_ui --cargo-arg=--test=stateful"
if [ "${1:-}" = "--full" ]; then
    shift
    tests="$tests --cargo-arg=--test=properties --cargo-arg=--test=quickcheck --cargo-arg=--test=layout_properties"
elif [ "${1:-}" = "--group" ]; then
    tests=$(scripts/mutants-groups.sh args "$2" | tr '\n' ' ')
    shift 2
fi

tmp=${BEVY_MARKUP_MUTANTS_TMP:-$HOME/.cache/bevy_markup-mutants}
parked="$tmp/parked"
mkdir -p "$parked"
caches="testing/fuzz/libfuzzer/target testing/fuzz/libfuzzer/corpus testing/fuzz/libfuzzer/artifacts testing/fuzz/libfuzzer/coverage testing/fuzz/honggfuzz/target testing/fuzz/honggfuzz/hfuzz_target testing/fuzz/honggfuzz/hfuzz_workspace testing/fuzz/test-fuzz/target testing/fuzz/fuzzcheck/target testing/fuzz/fuzzcheck/fuzz"

restore() {
    for d in $caches; do
        if [ -e "$parked/$d" ]; then
            mkdir -p "$(dirname "$root/$d")"
            mv "$parked/$d" "$root/$d"
        fi
    done
    find "$tmp" -maxdepth 1 -name 'cargo-mutants-*' -exec rm -rf {} +
}
# EXIT restores on normal end; INT/TERM restore and exit with the signal's
# status — without the `exit`, the script continued into `cargo mutants`
# after Ctrl-C.
trap restore EXIT
trap 'restore; exit 130' INT TERM

for d in $caches; do
    if [ -e "$d" ]; then
        mkdir -p "$parked/$(dirname "$d")"
        mv "$d" "$parked/$d"
    fi
done

# The group args hold globs for cargo-mutants (--file=src/css/**), not the shell.
set -f
# shellcheck disable=SC2086
TMPDIR="$tmp" cargo mutants --iterate -j "${BEVY_MARKUP_MUTANTS_JOBS:-4}" \
    --profile mutants -e '**/fuzz_glue.rs' -e src/lib.rs $tests --minimum-test-timeout 60 -o target "$@"
