# Field layout

![Native and markup flex controls with a bound input](../screenshots/field-layout.png)

Run `cargo run --example field-layout --features text-input`. Click **Replace
value** to switch between Orchard and Night garden. Type in the field, then
replace again. The new value should appear in the same font with the caret at
the end. The HTML template changes the bound value on the same entity.

The seven dots mark rows in this order. Missing labels are deliberate probes
of Bevy 0.20.1 measurement. The native and markup rows should always agree.

| Row | Measured size in the offscreen example |
|---|---|
| Native flex label with zero minimums | 512 × 0 |
| Equivalent markup label | 512 × 0 |
| Intrinsic label | 198 × 27 |
| Auto flex basis, zero minimums | 512 × 0 |
| Grow only | 512 × 27 |
| Only min-height set to zero | 238 × 0 |
| Flex with a 28px minimum height | 512 × 28 |

For a growing label, use `flex-grow: 1` and leave the minimum height unset.
A fixed minimum may also prevent wrapped lines from expanding the field.

## MCP regression check

From the checkout root, with Python and Pillow available, run the standalone
example on loopback. Keep the token in the environment of both processes.

```sh
export BEVY_MCP_HARNESS_TOKEN="$(openssl rand -hex 32)"
cargo run --example field-layout --features text-input,dev-tools -- --offscreen --mcp-port 15871 --brp-port 15872 &
app=$!
# After the example loads
python3 examples/field-layout/check.py
kill "$app"
```

The check compares native and markup geometry, then measures the visible ink
in four screenshot crops. The Rust regression test also runs without a GPU.

```sh
cargo test --features text-input --test html_ui bound_value_keeps_rendered_glyphs
```
