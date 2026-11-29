//! Same Markdown template harness as `fuzz/` (libFuzzer) and `honggfuzz/`,
//! driven by fuzzcheck instead. Contract: never panics. Run with
//! `scripts/fuzz-fuzzcheck.sh md [seconds]`.
use bevy_markup as _bevy_markup;
use fuzzcheck::DefaultMutator;
use fuzzcheck::SerdeSerializer;

mod common;

/// The Markdown template source and the context JSON.
type Input = (Vec<u8>, Vec<u8>);

#[test]
fn fuzz_md() {
    let result: fuzzcheck::FuzzingResult<Input> = fuzzcheck::fuzz_test(|input: &Input| {
        let (source, context) = input;
        if source.len() + context.len() > 64 * 1024 {
            return;
        }
        let context = String::from_utf8_lossy(context);
        let context = if context.is_empty() { "{}" } else { &*context };
        let _ = bevy_markup::fuzz::render_md(&String::from_utf8_lossy(source), context);
    })
    .mutator(Input::default_mutator())
    .serializer(SerdeSerializer::default())
    .default_sensor_and_pool_with_custom_filter(common::observed)
    .arguments_from_cargo_fuzzcheck()
    .launch();
    common::finish(result);
}
