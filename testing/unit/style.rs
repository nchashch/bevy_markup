use super::*;

/// A `data:` URL between two file URLs must not shift the url →
/// handle pairing: the loader skipped unresolvable/schemed custom
/// URLs while `image_urls` kept them, and `image()` paired by index —
/// `--b`'s consumer got `c.png`'s handle and `--c` got none
/// (review_0003 G09). The map keeps only the loadable URLs.
#[test]
fn skipped_custom_urls_do_not_shift_the_pairing() {
    use bevy::MinimalPlugins;
    use bevy::app::App;
    use bevy::asset::{AssetPlugin, AssetServer, LoadState};

    let dir = std::env::temp_dir().join(format!(
        "bevy_markup_urls_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("urls.css"),
        r#"html { border-image: url("frame.png") 4; --a: url("data:image/svg+xml,<svg/>"); --b: url("b.png"); --c: url("c.png") }"#,
    )
    .unwrap();
    // A 1x1 PNG (the nine-slice loader test's fixture).
    for name in ["frame.png", "b.png", "c.png"] {
        std::fs::write(dir.join(name), crate::nine_slice::png_1x1()).unwrap();
    }
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            file_path: dir.to_string_lossy().into_owned().into(),
            ..default()
        },
    ));
    app.init_asset::<Stylesheet>();
    app.init_asset::<Image>();
    app.register_asset_loader(StylesheetLoader);
    let handle = app
        .world()
        .resource::<AssetServer>()
        .load::<Stylesheet>("urls.css");
    // The load runs on the IO task pool: poll until it resolves (a
    // fixed four frames flaked under a loaded full suite — review_0005
    // fix session), bounded so a hang still fails.
    let load_state = |app: &App| {
        app.world()
            .resource::<AssetServer>()
            .get_load_state(handle.id())
            .unwrap()
    };
    let start = std::time::Instant::now();
    while matches!(load_state(&app), LoadState::NotLoaded | LoadState::Loading)
        && start.elapsed() < std::time::Duration::from_secs(10)
    {
        app.update();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let state = load_state(&app);
    assert!(matches!(state, LoadState::Loaded), "{state:?}");

    let sheet = app
        .world()
        .resource::<Assets<Stylesheet>>()
        .get(&handle)
        .unwrap();
    let border = sheet.image("frame.png").expect("the border image");
    let b = sheet.image("b.png").expect("b.png paired");
    let c = sheet.image("c.png").expect("c.png paired");
    assert_ne!(border.id(), b.id(), "the handles must not drift");
    assert_ne!(b.id(), c.id());
    assert!(sheet.image("data:image/svg+xml,<svg/>").is_none());
    std::fs::remove_dir_all(&dir).ok();
}

/// `Stylesheet::check` answers as the loader does: a syntax error and
/// over-deep nesting are errors, a valid sheet isn't.
#[test]
fn check_reports_what_the_loader_refuses() {
    assert_eq!(Stylesheet::check("p { color: red }"), Ok(()));
    assert!(
        Stylesheet::check("p { color: red").is_ok(),
        "an unclosed block closes at the end, as CSS"
    );
    assert!(Stylesheet::check("p > { color: red }").is_err());
    let deep = format!("{}p{{}}{}", "@media a {".repeat(40), "}".repeat(40));
    assert_eq!(
        Stylesheet::check(&deep),
        Err("stylesheet nests too deeply".into())
    );
}
