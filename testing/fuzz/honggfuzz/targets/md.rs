//! Same Markdown template harness as `fuzz/` (libFuzzer), driven by honggfuzz.
//! Contract: never panics.
fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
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
    }
}
