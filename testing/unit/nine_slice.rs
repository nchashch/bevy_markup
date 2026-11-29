use super::*;

fn parse(ron: &str) -> Result<NineSliceDescriptor, ron::error::SpannedError> {
    ron::de::from_str(ron)
}

/// A frame gets its style's sliced image drawn over the border box (like
/// CSS `border-image`), whether it had no `ImageNode` yet or an existing
/// one (whose image, mode and box are replaced).
#[test]
fn frames_get_the_sliced_image_over_the_border_box() {
    use bevy::ecs::message::Messages;
    use bevy::ecs::system::RunSystemOnce;

    let mut world = World::new();
    world.init_resource::<Messages<AssetEvent<NineSlice>>>();
    let image = Handle::<Image>::default();
    let slicer = TextureSlicer {
        border: BorderRect {
            min_inset: Vec2::new(4.0, 3.0),
            max_inset: Vec2::new(2.0, 1.0),
        },
        ..default()
    };
    let mut slices = Assets::<NineSlice>::default();
    let style = slices.add(NineSlice {
        image: image.clone(),
        slicer: slicer.clone(),
    });
    world.insert_resource(slices);
    let fresh = world.spawn(NineSliceFrame(style.clone())).id();
    let existing = world
        .spawn((NineSliceFrame(style), ImageNode::new(Handle::default())))
        .id();

    world.run_system_once(apply_nine_slices).unwrap();

    for entity in [fresh, existing] {
        let node = world
            .get::<ImageNode>(entity)
            .expect("frame got an ImageNode");
        assert!(
            matches!(node.visual_box, VisualBox::BorderBox),
            "{entity}: {:?}",
            node.visual_box
        );
        assert_eq!(node.image, image);
        let NodeImageMode::Sliced(applied) = &node.image_mode else {
            panic!("{entity}: not sliced: {:?}", node.image_mode);
        };
        assert_eq!(applied.border.min_inset, slicer.border.min_inset);
        assert_eq!(applied.border.max_inset, slicer.border.max_inset);
    }
}

/// An unchanged frame whose style asset reloads (hot reload) takes the
/// new slices; one whose style didn't change is left alone.
#[test]
fn style_reload_reapplies_to_unchanged_frames() {
    use bevy::ecs::message::Messages;

    let mut world = World::new();
    world.init_resource::<Messages<AssetEvent<NineSlice>>>();
    let slicer = |inset: f32| TextureSlicer {
        border: BorderRect::all(inset),
        ..default()
    };
    let mut slices = Assets::<NineSlice>::default();
    let reloaded = slices.add(NineSlice {
        image: Handle::default(),
        slicer: slicer(4.0),
    });
    let untouched = slices.add(NineSlice {
        image: Handle::default(),
        slicer: slicer(4.0),
    });
    world.insert_resource(slices);
    let frame = world.spawn(NineSliceFrame(reloaded.clone())).id();
    let other = world.spawn(NineSliceFrame(untouched.clone())).id();
    // A registered system keeps its change ticks between runs.
    let system = world.register_system(apply_nine_slices);
    world.run_system(system).unwrap();

    let mut slices = world.resource_mut::<Assets<NineSlice>>();
    slices.get_mut_untracked(&reloaded).unwrap().slicer = slicer(9.0);
    slices.get_mut_untracked(&untouched).unwrap().slicer = slicer(7.0);
    world.write_message(AssetEvent::<NineSlice>::Modified { id: reloaded.id() });
    world.run_system(system).unwrap();

    let inset = |entity| match &world.get::<ImageNode>(entity).unwrap().image_mode {
        NodeImageMode::Sliced(slicer) => slicer.border.min_inset.x,
        mode => panic!("not sliced: {mode:?}"),
    };
    assert_eq!(inset(frame), 9.0, "reloaded style re-applied");
    assert_eq!(inset(other), 4.0, "unchanged frame and style left alone");
}

/// The module docs' example parses, with each side read from its own
/// field and `Tile(x)` carrying its stretch value.
#[test]
fn documented_example_parses() {
    let desc = parse(
        r#"(
            image: "frame.png",
            border: (left: 1, right: 2, top: 3, bottom: 4),
            sides: Tile(1.5),
            center: Stretch,
            max_corner_scale: 2.0,
        )"#,
    )
    .unwrap();
    assert_eq!(desc.image, "frame.png");
    let b = desc.border;
    assert_eq!([b.left, b.right, b.top, b.bottom], [1.0, 2.0, 3.0, 4.0]);
    assert!(
        matches!(SliceScaleMode::from(desc.sides), SliceScaleMode::Tile { stretch_value } if stretch_value == 1.5)
    );
    assert!(matches!(
        SliceScaleMode::from(desc.center),
        SliceScaleMode::Stretch
    ));
    assert_eq!(desc.max_corner_scale, 2.0);
}

/// Optional fields default to stretch sides/center and a corner scale
/// of 1 (corners at image size). Catches a `0.0` default (corners
/// collapse to nothing) or a `Tile` default.
#[test]
fn optional_fields_default() {
    let desc = parse(r#"(image: "f.png", border: (left: 16, right: 16, top: 16, bottom: 16))"#)
        .unwrap();
    assert!(matches!(
        SliceScaleMode::from(desc.sides),
        SliceScaleMode::Stretch
    ));
    assert!(matches!(
        SliceScaleMode::from(desc.center),
        SliceScaleMode::Stretch
    ));
    assert_eq!(desc.max_corner_scale, 1.0);
}

/// Missing required fields, missing border sides and unknown scale
/// modes fail the load instead of silently drawing a wrong frame.
#[test]
fn invalid_manifests_are_errors() {
    for ron in [
        r#"(border: (left: 1, right: 1, top: 1, bottom: 1))"#,
        r#"(image: "f.png")"#,
        r#"(image: "f.png", border: (left: 1, right: 1, top: 1))"#,
        r#"(image: "f.png", border: (left: 1, right: 1, top: 1, bottom: 1), sides: Repeat)"#,
        r#"(image: "f.png", border: (left: 1, right: 1, top: 1, bottom: 1), sides: Tile)"#,
        "",
    ] {
        assert!(parse(ron).is_err(), "{ron}");
    }
}

/// The loader rejects manifests whose values would make Bevy's slicer
/// divide by zero (a 0/NaN tile factor), flip corners (a negative
/// scale), or draw outside the image (a negative inset): a load
/// error, not silent garbage. Loads through a real server from a
/// temp file, so a deleted or weakened check fails this test.
#[test]
fn manifests_validate_values() {
    use bevy::MinimalPlugins;
    use bevy::asset::{AssetPlugin, AssetServer, LoadState};

    let load = |ron: &str| {
        let dir = std::env::temp_dir().join(format!(
            "bevy_markup_slices_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.slice.ron"), ron).unwrap();
        // A 1x1 PNG so a good manifest's image dependency resolves and
        // only the manifest's own validation can fail it.
        std::fs::write(dir.join("frame.png"), PNG_1X1).unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: dir.to_string_lossy().into_owned().into(),
                ..default()
            },
        ));
        app.init_asset::<NineSlice>();
        app.init_asset::<Image>();
        app.register_asset_loader(NineSliceLoader);
        let handle = app
            .world()
            .resource::<AssetServer>()
            .load::<NineSlice>("test.slice.ron");
        // The load runs on the IO pool: update until the state
        // settles (a fixed frame count raced under load).
        let server = app.world().resource::<AssetServer>().clone();
        let state = (0..1000)
            .map(|_| {
                app.update();
                server.get_load_state(handle.id()).unwrap()
            })
            .find(|state| matches!(state, LoadState::Loaded | LoadState::Failed(_)))
            .expect("the load never settled");
        std::fs::remove_dir_all(&dir).ok();
        state
    };
    for bad in [
        r#"(image: "frame.png", border: (left: -1, right: 1, top: 1, bottom: 1))"#,
        r#"(image: "frame.png", border: (left: 1, right: 1, top: 1, bottom: 1), sides: Tile(0.0))"#,
        r#"(image: "frame.png", border: (left: 1, right: 1, top: 1, bottom: 1), center: Tile(-2.0))"#,
        r#"(image: "frame.png", border: (left: 1, right: 1, top: 1, bottom: 1), max_corner_scale: 0.0)"#,
        // A network source: content must not reach it (review_0003
        // G19; the manifest loaded and only its image failed).
        r#"(image: "https://evil.example/frame.png", border: (left: 1, right: 1, top: 1, bottom: 1))"#,
    ] {
        assert!(
            matches!(load(bad), LoadState::Failed(_)),
            "{bad} must be rejected"
        );
    }
    // And a good manifest (with the image present) still loads.
    assert!(
        matches!(
            load(
                r#"(image: "frame.png", border: (left: 1, right: 1, top: 1, bottom: 1), sides: Tile(2.0), center: Tile(2.0))"#
            ),
            LoadState::Loaded
        ),
        "a good manifest loads"
    );
}
