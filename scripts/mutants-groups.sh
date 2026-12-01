#!/bin/bash
# Mutation-testing groups: each one mutates a part of the library and runs
# only the test binaries that test it, with the cargo features its code needs.
# One definition for CI (.github/workflows/mutants.yml) and local runs
# (scripts/mutants.sh --group <name>).
#
# Usage:
#   scripts/mutants-groups.sh args <group>   cargo-mutants arguments, one per line
#   scripts/mutants-groups.sh matrix         CI matrix: [{"group","shard","shards"}, ...]
#   scripts/mutants-groups.sh matrix slow    the follow-up groups' matrix (+ "after")
#   scripts/mutants-groups.sh names          every group's name (main, then follow-up)
#   scripts/mutants-groups.sh after <group>  the main group a follow-up continues
#
# Follow-up groups (mutants-slow.yml, after each Mutants run): the slow
# property suites, `properties` and `windowing_model`, over the mutants their
# main group's run left: the job seeds cargo-mutants' `--iterate` with that
# run's caught, timed-out and unviable lists, so only the survivors run.
#
# Shards: how many CI jobs share a group. Size them so a shard takes about
# 2.5 h on CI: a run's outcomes.json gives each shard's hours; for new code,
# (~12 s rebuild + 1.6 x the group's local test time) x its
# mutants, well inside the 300 min job limit (2026-11-30: css 2720 mutants,
# templates 1892, build 1165, interaction 382, svg 784; 6943 in all). The
# main groups' sum is the run's parallelism (20 = GitHub's concurrent-job
# limit for this account; the follow-ups run after it). Recount with
# `cargo mutants --list $(scripts/mutants-groups.sh args <group> | grep -- --file=) | wc -l`
# when a group's code grows.
set -euo pipefail
set -f # the file lists are cargo-mutants globs, not the shell's

names=(css templates build interaction svg)
slow_names=(css-slow build-slow)
# The main group whose files a follow-up mutates and whose results it continues.
declare -A after=(
    [css-slow]=css
    [build-slow]=build
)

# Mutated files (cargo-mutants `--file` globs, from the source tree root).
declare -A files=(
    [css]="src/css/** src/cascade.rs src/cascade/** src/style.rs src/fonts.rs"
    [templates]="src/tpl/** src/template.rs src/md.rs src/ftl_check.rs src/l10n.rs src/html.rs"
    [build]="src/build/** src/rebuild.rs src/nine_slice.rs"
    [interaction]="src/anchor.rs src/canvas.rs src/custom_elements.rs src/focus.rs src/signals.rs src/tooltips.rs"
    [svg]="src/svg.rs src/svg_bounds.rs"
)
for g in "${slow_names[@]}"; do files[$g]=${files[${after[$g]}]}; done
# Test binaries (`--lib` = the unit tests). Measured locally under the
# mutants profile (2026-11-30; CI's runners take ~1.6x): lib 3.1 s, html_ui
# 4.2, content_lint 3.4, stateful 2.4, quickcheck 1.6, selector_model 1.6,
# layout_properties 1.5, canvas 1.6, signal_properties 1.8, signals 0.9.
# Left out for time: properties (7.5 s) and windowing_model (14 s) would
# put a css or build shard near 4 h; run them locally with --group.
declare -A tests=(
    [css]="--lib html_ui quickcheck selector_model"
    [templates]="--lib html_ui content_lint"
    [build]="--lib html_ui stateful layout_properties"
    [interaction]="--lib html_ui signals canvas signal_properties"
    [svg]="--lib html_ui content_lint"
    # Follow-ups (local, mutants profile): properties 7.5 s, windowing_model
    # 14 s; ~24 s and ~46 s a mutant on CI with the rebuild.
    [css-slow]="properties"
    [build-slow]="properties windowing_model"
)
# Library features beyond the default (bevy/dynamic_linking is always on).
# `svg.rs`/`svg_bounds.rs` compile only with `svg`; `text-input` gates code
# in the build and the signals. The build also has `svg` paths (inline
# `<svg>` runs and blocks, `inline_svg_of`, root images): without the
# feature their mutants build the same code and survive.
declare -A features=(
    [css]=""
    [templates]=""
    [build]="text-input,svg"
    [interaction]="text-input"
    [svg]="svg"
    [css-slow]=""
    [build-slow]="text-input,svg"
)
declare -A shards=(
    # From the 2026-11-30 run (hours of shard time: css 12.5, templates
    # 12.7, build 8.6, interaction 2.4, svg ~11, ~3 of it timeouts that
    # the 2x timeout now halves).
    [css]=6
    [templates]=5
    [build]=4
    [interaction]=1
    [svg]=4
    # Sized for ~1,000 css and ~400 build survivors (2026-11-29's counts were
    # ~900 and ~340) at ~2 h a shard.
    [css-slow]=3
    [build-slow]=3
)

group_args() {
    local g=$1 f t
    [ -n "${files[$g]:-}" ] || { echo "unknown mutants group: $g (groups: ${names[*]})" >&2; exit 2; }
    for f in ${files[$g]}; do echo "--file=$f"; done
    echo "--features=bevy/dynamic_linking${features[$g]:+,${features[$g]}}"
    for t in ${tests[$g]}; do
        case $t in
            --lib) echo "--cargo-arg=--lib" ;;
            *) echo "--cargo-arg=--test=$t" ;;
        esac
    done
}

case ${1:-} in
    args) group_args "${2:?group}" ;;
    names) printf '%s\n' "${names[@]}" "${slow_names[@]}" ;;
    after) echo "${after[${2:?group}]:?not a follow-up group: $2}" ;;
    matrix)
        sep=""
        if [ "${2:-}" = slow ]; then list=("${slow_names[@]}"); else list=("${names[@]}"); fi
        printf '['
        for g in "${list[@]}"; do
            for ((s = 0; s < shards[$g]; s++)); do
                printf '%s{"group":"%s","shard":%d,"shards":%d' "$sep" "$g" "$s" "${shards[$g]}"
                [ -z "${after[$g]:-}" ] || printf ',"after":"%s"' "${after[$g]}"
                printf '}'
                sep=","
            done
        done
        printf ']\n'
        ;;
    *) sed -n '2,26p' "$0" >&2; exit 2 ;;
esac
