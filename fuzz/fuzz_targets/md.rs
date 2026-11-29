//! Fuzzes the Markdown template pipeline: `resolve_references` (Markdown code
//! ranges) → `md::to_html_template` (dedent + `pulldown-cmark` + embedded HTML)
//! → `tpl` compile + render (with Fluent) → `tl` parse → outline, plus plain
//! `md::to_html`.
//!
//! Contract: never panics. Parse/render errors are fine.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Cap input: past this, exec time dominates without new coverage.
    if data.len() > 64 * 1024 {
        return;
    }
    let text = String::from_utf8_lossy(data);
    let (source, context_json) = match text.split_once("\n---\n") {
        Some((source, context)) => (source, context),
        None => (text.as_ref(), "{}"),
    };
    let _ = bevy_markup::fuzz::render_md(source, context_json);
});
