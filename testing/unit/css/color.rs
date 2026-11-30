use super::*;
use cssparser::ParserInput;

fn parse(text: &str) -> Result<CssColor, ()> {
    let mut input = ParserInput::new(text);
    let mut parser = Parser::new(&mut input);
    let color = parse_color(&mut parser).map_err(|_| ())?;
    parser.expect_exhausted().map_err(|_| ())?;
    Ok(color)
}

fn srgba(text: &str) -> [u8; 4] {
    let color = parse(text)
        .expect(text)
        .fixed()
        .expect("expected fixed color");
    let c = color.to_srgba();
    [
        (c.red * 255.0).round() as u8,
        (c.green * 255.0).round() as u8,
        (c.blue * 255.0).round() as u8,
        (c.alpha * 255.0).round() as u8,
    ]
}

fn assert_near(actual: [u8; 4], expected: [u8; 4], tol: u8, label: &str) {
    for i in 0..4 {
        assert!(
            actual[i].abs_diff(expected[i]) <= tol,
            "{label}: channel {i} got {actual:?}, expected {expected:?} (±{tol})"
        );
    }
}

#[test]
fn keywords_hex_and_unresolved_functions() {
    assert_eq!(srgba("transparent"), [0, 0, 0, 0]);
    assert_eq!(parse("currentColor"), Ok(CssColor::Current));
    assert_eq!(parse("CanvasText"), Ok(CssColor::Unresolved));
    assert_eq!(srgba("rebeccapurple"), [102, 51, 153, 255]);
    assert_eq!(srgba("#abc"), [0xaa, 0xbb, 0xcc, 0xff]);
    assert_eq!(srgba("#abcd"), [0xaa, 0xbb, 0xcc, 0xdd]);
    assert_eq!(srgba("#11223344"), [0x11, 0x22, 0x33, 0x44]);

    for expr in [
        "light-dark(white, black)",
        "color-mix(in srgb, red, blue)",
        "contrast-color(black)",
        "device-cmyk(0 1 1 0)",
    ] {
        assert_eq!(parse(expr), Ok(CssColor::Unresolved), "{expr}");
    }

    for bad in ["notacolor", "#12", "#gggggg", "unknown(1 2 3)", "123"] {
        assert!(parse(bad).is_err(), "{bad} should fail");
    }
}

#[test]
fn rgb_hsl_and_hwb_syntaxes() {
    // Legacy comma rgb(): numbers, percentages, alpha, and invalid mixes.
    assert_eq!(srgba("rgb(255, 128, 0)"), [255, 128, 0, 255]);
    assert_eq!(srgba("rgba(100%, 50%, 0%, 50%)"), [255, 128, 0, 128]);
    assert_eq!(srgba("rgb(10 20 30 / none)"), [10, 20, 30, 0]);
    assert_eq!(srgba("rgb(none 20 30 / 0.5)"), [0, 20, 30, 128]);
    assert!(parse("rgb(100%, 50, 0)").is_err());
    assert!(parse("rgb(10deg, 20, 30)").is_err());
    assert!(parse("rgb(10 20 30 / 10px)").is_err());

    // Legacy comma hsl() / hsla() and modern hsl() with angle units.
    assert_eq!(srgba("hsl(0, 100%, 50%)"), [255, 0, 0, 255]);
    assert_eq!(srgba("hsla(120deg, 100%, 50%, 0.5)"), [0, 255, 0, 128]);
    assert_eq!(srgba("hsl(-120deg, 100%, 50%)"), [0, 0, 255, 255]);
    assert_eq!(srgba("hsl(0.5turn 100% 50% / 25%)"), [0, 255, 255, 64]);
    assert!(parse("hsl(0, 100, 50%)").is_err());

    // hwb(): normal and white + black >= 100% gray clamp.
    assert_eq!(srgba("hwb(0 0% 0%)"), [255, 0, 0, 255]);
    assert_eq!(srgba("hwb(120 60% 60%)"), [128, 128, 128, 255]);

    // Unsaturated colors on both sides of 50% lightness (the chroma term's
    // `min(l, 1 - l)` picks each side), hues past -360deg, and hwb()'s mix
    // with white and black: hsl(30 50% 25%) is #604020 and hsl(30 50% 75%)
    // #dfbf9f in CSS Color 4's reference; hwb(30 20% 40%) is
    // 0.4 x (1, 0.5, 0) + 0.2.
    assert_eq!(srgba("hsl(30 50% 25%)"), [96, 64, 32, 255]);
    assert_eq!(srgba("hsl(30 50% 75%)"), [223, 191, 159, 255]);
    assert_eq!(srgba("hsl(-800deg 100% 50%)"), [170, 0, 255, 255]);
    assert_eq!(srgba("hwb(30 20% 40%)"), [153, 102, 51, 255]);
}

#[test]
fn lab_lch_oklab_oklch_conversions() {
    // lab(): white, black, low-L dark gray (all three linear branches), and sRGB red.
    assert_eq!(srgba("lab(100% 0 0)"), [255, 255, 255, 255]);
    assert_eq!(srgba("lab(0% 0 0)"), [0, 0, 0, 255]);
    assert_near(srgba("lab(5% 0 0)"), [17, 17, 17, 255], 1, "dark lab gray");
    assert_near(
        srgba("lab(54.2905% 80.8049 69.8910 / 50%)"),
        [255, 0, 0, 128],
        1,
        "lab red",
    );

    // lch(): sRGB red (D50) and negative chroma clamping to neutral gray.
    assert_near(
        srgba("lch(54.2905% 106.8372 40.8577deg)"),
        [255, 0, 0, 255],
        1,
        "lch red",
    );
    let gray = srgba("lch(50% -20 40)");
    assert_eq!(gray[0], gray[1]);
    assert_eq!(gray[1], gray[2]);

    // oklab() & oklch(): white, black (linear gamma branch), and sRGB red.
    assert_eq!(srgba("oklab(100% 0 0)"), [255, 255, 255, 255]);
    assert_eq!(srgba("oklab(0 0 0)"), [0, 0, 0, 255]);
    assert_near(
        srgba("oklab(0.627955 0.224863 0.125846)"),
        [255, 0, 0, 255],
        2,
        "oklab red",
    );
    assert_near(
        srgba("oklch(62.7955% 0.257683 29.2339deg / 0.5)"),
        [255, 0, 0, 128],
        2,
        "oklch red",
    );
}

#[test]
fn color_space_function_spaces() {
    assert_eq!(srgba("color(srgb 1 0.5 0 / 0.5)"), [255, 128, 0, 128]);
    // srgb-linear: dark value exercises linear gamma segment, 1.0 exercises power segment.
    assert_eq!(srgba("color(srgb-linear 1 0.001 0)"), [255, 3, 0, 255]);
    // display-p3: white, dark linear segment (<= 0.04045), and bright out-of-gamut clip.
    assert_near(
        srgba("color(display-p3 1 1 1)"),
        [255, 255, 255, 255],
        1,
        "p3 white",
    );
    assert_near(
        srgba("color(display-p3 0.01 0.01 0.01)"),
        [3, 3, 3, 255],
        1,
        "p3 dark",
    );
    assert_eq!(srgba("color(display-p3 1 0 0)")[0], 255);
    // xyz / xyz-d65 / xyz-d50 white points → white.
    assert_near(
        srgba("color(xyz 0.95047 1.0 1.08883)"),
        [255, 255, 255, 255],
        2,
        "xyz white",
    );
    assert_near(
        srgba("color(xyz-d65 0.95047 1.0 1.08883)"),
        [255, 255, 255, 255],
        2,
        "xyz-d65 white",
    );
    assert_near(
        srgba("color(xyz-d50 0.96422 1.0 0.82521)"),
        [255, 255, 255, 255],
        2,
        "xyz-d50 white",
    );
    // Unresolved spaces and unknown space error.
    for space in ["a98-rgb", "prophoto-rgb", "rec2020"] {
        assert_eq!(
            parse(&format!("color({space} 0.5 0.5 0.5)")),
            Ok(CssColor::Unresolved),
            "{space}"
        );
    }
    assert!(parse("color(unknown-space 1 1 1)").is_err());

    // NaN channels clamp to 0 instead of panicking.
    let nan_color = rgba_255([f32::NAN, 128.0, 255.0], 1.0)
        .fixed()
        .unwrap()
        .to_srgba();
    assert_eq!(nan_color.red, 0.0);
}
