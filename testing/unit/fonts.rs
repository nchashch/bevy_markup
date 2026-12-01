use super::*;
use bevy::asset::uuid::Uuid;

fn font(id: u128) -> Handle<Font> {
    Handle::Uuid(Uuid::from_u128(id), std::marker::PhantomData)
}

fn named(name: &str) -> FamilyRef {
    FamilyRef::Named(name.to_owned())
}

/// Every combination of present faces × requested weight/style follows
/// the documented fallback (bold-italic → italic → bold → regular; bold
/// or italic alone → regular), and a present exact face always wins.
/// Catches a wrong arm (e.g. italic requests getting the bold face).
#[test]
fn face_fallback_chain() {
    let (regular, bold, italic, bold_italic) = (font(1), font(2), font(3), font(4));
    for mask in 0..8u8 {
        let mut faces = FontFaces::new(regular.clone());
        let has = |bit: u8| mask & bit != 0;
        if has(1) {
            faces = faces.with_bold(bold.clone());
        }
        if has(2) {
            faces = faces.with_italic(italic.clone());
        }
        if has(4) {
            faces = faces.with_bold_italic(bold_italic.clone());
        }
        let pick = |chain: &[(u8, &Handle<Font>)]| {
            chain
                .iter()
                .find(|(bit, _)| has(*bit))
                .map_or(regular.clone(), |(_, face)| (*face).clone())
        };
        let expected = [
            ((false, false), regular.clone()),
            ((true, false), pick(&[(1, &bold)])),
            ((false, true), pick(&[(2, &italic)])),
            (
                (true, true),
                pick(&[(4, &bold_italic), (2, &italic), (1, &bold)]),
            ),
        ];
        for ((b, i), face) in expected {
            assert_eq!(
                faces.face(b, i),
                face.into(),
                "faces mask {mask:03b}, bold {b}, italic {i}"
            );
        }
    }
}

fn families() -> FontFamilies {
    let mut families = FontFamilies::default();
    families
        .insert("Spectral", FontFaces::new(font(1)))
        .insert("Iosevka Slab", FontFaces::new(font(2)))
        .set_generic(GenericFamily::Monospace, "iosevka slab")
        // Mapped to a name that was never registered.
        .set_generic(GenericFamily::Serif, "Missing");
    families
}

/// The *list* order decides, not registration order; names match ASCII
/// case-insensitively (CSS family names are case-insensitive).
#[test]
fn registered_names_resolve_in_list_order() {
    let families = families();
    let spectral = families.resolve_chain(&[named("spectral")]);
    let iosevka = families.resolve_chain(&[named("IOSEVKA SLAB")]);
    assert!(!spectral.is_empty() && !iosevka.is_empty() && spectral != iosevka);
    // Case-insensitive; the first hit no longer shadows later names —
    // the whole chain resolves (ADR 0015's per-glyph fallback).
    assert_eq!(
        families.resolve_chain(&[named("Iosevka Slab"), named("Spectral")]),
        [iosevka[0], spectral[0]]
    );
    assert_eq!(
        families.resolve_chain(&[named("Nope"), named("Spectral")]),
        spectral
    );
    assert_eq!(families.faces(spectral[0]).unwrap().regular, font(1).into());
}

/// Unregistered names, unmapped generics and generics mapped to
/// unregistered names are skipped, and a list with nothing registered
/// resolves to `None` (Bevy's default font), not the first entry.
#[test]
fn unresolvable_entries_are_skipped() {
    let families = families();
    let iosevka = families.resolve_chain(&[named("Iosevka Slab")]);
    let serif = FamilyRef::Generic(GenericFamily::Serif);
    let cursive = FamilyRef::Generic(GenericFamily::Cursive);
    let mono = FamilyRef::Generic(GenericFamily::Monospace);
    assert_eq!(
        families.resolve_chain(&[serif.clone(), cursive.clone(), mono]),
        iosevka
    );
    assert!(
        families
            .resolve_chain(&[named("Nope"), serif, cursive])
            .is_empty()
    );
    assert!(families.resolve_chain(&[]).is_empty());
}

/// The chain keeps every registered family in CSS order — the fallback
/// list fontique resolves per glyph (ADR 0015) — with duplicates
/// deduplicated by the registry's in-place replace.
#[test]
fn chains_keep_all_registered_families() {
    let families = families();
    let chain = families.resolve_chain(&[
        named("Spectral"),
        named("Nope"),
        FamilyRef::Generic(GenericFamily::Monospace),
    ]);
    assert_eq!(chain.len(), 2, "{chain:?}");
}

/// Re-registering a name (in any case) replaces its faces in place:
/// no duplicate entry shadows it, and other families keep resolving.
#[test]
fn insert_replaces_case_insensitively() {
    let mut families = families();
    let before = families.resolve_chain(&[named("Spectral")]);
    families.insert("SPECTRAL", FontFaces::new(font(9)));
    assert_eq!(families.resolve_chain(&[named("Spectral")]), before);
    assert_eq!(families.get("spectral").unwrap().regular, font(9).into());
    assert_eq!(
        families.get("Iosevka Slab").unwrap().regular,
        font(2).into()
    );
}

mod budget_tests {
    use super::super::*;

    fn budget(max_font_size: f32, max_font_sizes: usize) -> FontSizeBudget {
        FontSizeBudget {
            limits: HtmlFontLimits {
                max_font_size,
                max_font_sizes,
            },
            ..default()
        }
    }

    /// bug_0250: sizes clamp to the configured maximum, which never goes
    /// past the rasterizer's ceiling (UPSTREAM U54).
    #[test]
    fn sizes_clamp_to_the_maximum() {
        let mut b = budget(100.0, 16);
        assert_eq!(b.admit(16.0), 16.0);
        assert_eq!(b.admit(1e8), 100.0);
        assert_eq!(b.admit(-3.0), 0.0);
        assert_eq!(b.admit(f32::NAN), 0.0);
        let mut b = budget(1e9, 16);
        assert_eq!(b.admit(1e8), crate::cascade::MAX_FONT_SIZE);
        let mut b = budget(f32::NAN, 16);
        assert_eq!(b.admit(1e8), crate::cascade::MAX_FONT_SIZE);
        assert_eq!(HtmlFontLimits::default().max_font_size, 2048.0);
    }

    /// bug_0250: past the budget, a new size reuses the nearest size in
    /// use (by ratio); sizes in use and zero don't count again.
    #[test]
    fn sizes_past_the_budget_reuse_the_nearest() {
        let mut b = budget(2048.0, 3);
        for size in [10.0, 20.0, 40.0] {
            assert_eq!(b.admit(size), size);
        }
        assert_eq!(b.admit(20.0), 20.0, "a size in use is free");
        assert_eq!(b.admit(0.0), 0.0, "zero draws nothing and isn't counted");
        assert_eq!(b.len(), 3);
        assert_eq!(b.admit(5.0), 10.0);
        assert_eq!(b.admit(13.0), 10.0, "13/10 < 20/13");
        assert_eq!(b.admit(15.0), 20.0, "20/15 < 15/10");
        assert_eq!(b.admit(1000.0), 40.0);
        assert_eq!(b.len(), 3);
        // Exactly between two sizes by ratio (40/20 = 20/10): the smaller.
        let mut b = budget(2048.0, 3);
        for size in [10.0, 40.0, 100.0] {
            b.admit(size);
        }
        assert_eq!(b.admit(20.0), 10.0);
        // A budget of zero still admits one size.
        let mut b = budget(2048.0, 0);
        assert_eq!(b.admit(12.0), 12.0);
        assert_eq!(b.admit(30.0), 12.0);
    }

    proptest::proptest! {
        /// Whatever sizes a page asks for, at most `max_font_sizes`
        /// distinct sizes come out, each within the maximum.
        #[test]
        fn distinct_sizes_stay_within_the_budget(
            sizes in proptest::collection::vec(-10.0f32..1e6, 0..300),
            max_font_sizes in 1usize..40,
        ) {
            let mut b = budget(2048.0, max_font_sizes);
            let mut out: Vec<f32> = sizes.into_iter().map(|size| b.admit(size)).collect();
            out.retain(|size| *size != 0.0);
            out.sort_by(f32::total_cmp);
            out.dedup();
            proptest::prop_assert!(out.len() <= max_font_sizes);
            proptest::prop_assert!(out.iter().all(|size| (0.0..=2048.0).contains(size)));
        }
    }
}
