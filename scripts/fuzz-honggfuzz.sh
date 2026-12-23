#!/bin/sh
# honggfuzz-rs (hardware-counter feedback) over bevy_markup::fuzz harnesses.
# Usage: scripts/fuzz-honggfuzz.sh <html|md|css|ftl|svg> [seconds]
#
# HFUZZ_BUILD_ARGS points cargo at the honggfuzz manifest and overrides the
# repo's clang+mold linker (which cannot link the hfuzz runtime). The outer
# `timeout` bounds the run; honggfuzz's own --run_time did not stop it.
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
    html|md|css|ftl|svg) target=$1 ;;
    *) echo "usage: $0 <html|md|css|ftl|svg> [seconds=60]" >&2; exit 2 ;;
esac
duration=${2:-60}
# CI pins a dated nightly (BEVY_MARKUP_NIGHTLY, see nightly.yml); locally, the
# current nightly.
toolchain=${BEVY_MARKUP_NIGHTLY:-nightly}

root=$(pwd)
cd testing/fuzz/honggfuzz
# The bundled honggfuzz C source (linux/bfd.c) compares against `TRUE`,
# which binutils' bfd.h stopped defining in 2.39 (UPSTREAM U3). Its
# Makefile takes CFLAGS from the environment (`CFLAGS ?=`), so the define
# stands in for patching (and vendoring) the crate; `-mtune=native` is
# dropped from its defaults on the way.
export CFLAGS="${CFLAGS:--O3 -funroll-loops} -DTRUE=true -DFALSE=false"
export HFUZZ_BUILD_ARGS='--config target.x86_64-unknown-linux-gnu.linker="cc"'
# cargo-hfuzz builds with `-C target-cpu=native` (UPSTREAM U58): a
# build cached on a runner with AVX-512 died with SIGILL on every input
# on one without. Our RUSTFLAGS come after its own, so this one wins.
export RUSTFLAGS="${RUSTFLAGS:-} -C target-cpu=x86-64"
# The fuzzer binary, hfuzz_target/honggfuzz, is copied there by the
# honggfuzz crate's build script, which cargo reruns only when that crate
# rebuilds. A build cache saved without it (rust-cache deletes the files at
# the top of a target dir before saving) keeps the crate built and the
# binary gone, and `hfuzz run` fails with "cannot execute
# hfuzz_target/honggfuzz" (UPSTREAM U68, Nightly 50781594645): clean the
# crate so its build script copies the binary again.
if [ -d hfuzz_target ] && [ ! -x hfuzz_target/honggfuzz ]; then
    cargo "+$toolchain" clean --release -p honggfuzz \
        --target-dir hfuzz_target --target x86_64-unknown-linux-gnu
fi
# Build first (unbounded: a cold build can exceed the run budget); the
# timeout then bounds only the run. `timeout` exits 124 when the budget
# elapses — that is a normal, successful end for a fuzz campaign.
cargo "+$toolchain" hfuzz build --bin "$target"
# The committed cargo-fuzz seeds (the same byte format) join the working
# corpus; files already there are kept.
mkdir -p "hfuzz_workspace/$target/input"
cp -n "../libfuzzer/seeds/$target"/* "hfuzz_workspace/$target/input/" 2>/dev/null || true
# FUZZ_EXTRA_CORPUS: more corpus directories to start from (space-separated;
# CI passes cargo-fuzz's corpus of the same target: same input format).
for extra in ${FUZZ_EXTRA_CORPUS:-}; do
    case "$extra" in
        /*) dir=$extra ;;
        *) dir="$root/$extra" ;;
    esac
    cp -n "$dir"/* "hfuzz_workspace/$target/input/" 2>/dev/null || true
done
# honggfuzz kills an input after 1 s by default: too tight for a loaded
# machine or a CI runner (and under the svg target's own timing, which
# allows a slow build or machine: its rates are measured in the process).
# = cargo-fuzz's -timeout. The 4 GiB address-space limit (= its
# -rss_limit_mb) makes a memory blowup a saved crash: without it the input
# starved the CI runner, which died with no artifact (bug_0244).
export HFUZZ_RUN_ARGS="${HFUZZ_RUN_ARGS:--t 10 --rlimit_as 4096}"
# honggfuzz keeps fuzzing after a crash and writes each one as a `*.fuzz`
# file in the target's workspace, so the exit status says nothing about
# crashes: count the files before and after (earlier runs' crashes are
# not this run's; review_0003 G43).
crashes() {
    find "hfuzz_workspace/$target" -maxdepth 1 -name '*.fuzz' 2>/dev/null | wc -l
}
before=$(crashes)
set +e
timeout "$duration" cargo "+$toolchain" hfuzz run "$target"
status=$?
set -e
after=$(crashes)
if [ "$after" -gt "$before" ]; then
    echo "honggfuzz found $((after - before)) new crash(es) in testing/fuzz/honggfuzz/hfuzz_workspace/$target/" >&2
    exit 1
fi
case $status in
    0 | 124) exit 0 ;;
    *) exit $status ;;
esac
