//! Compare native and markup flex rows and replace a live field's bound value.
//! cargo run --example field-layout --features text-input,dev-tools
use bevy::prelude::*;
use bevy_markup::prelude::*;

#[path = "../shared/harness.rs"]
mod harness;
#[path = "../shared/input.rs"]
mod input;

fn main() {
    harness::run(
        harness::ExampleWindow {
            title: "Field layout",
            ..default()
        },
        |app| {
            app.add_systems(Startup, setup).add_systems(Update, replace);
        },
    );
}

fn setup(mut commands: Commands, assets: Res<AssetServer>) {
    commands.spawn(Camera2d);
    commands.insert_resource(ClearColor(Color::srgb_u8(22, 32, 44)));
    commands.insert_resource(DefaultStylesheet::new(
        assets.load("field-layout/style.css"),
    ));
    commands.insert_resource(ActiveLocale::new(
        assets.load("field-layout/locales/en-US/main.ftl.ron"),
    ));
    commands
        .spawn(Node {
            width: px(540),
            margin: UiRect::all(Val::Auto),
            flex_direction: FlexDirection::Column,
            row_gap: px(18),
            ..default()
        })
        .with_children(|panel| {
            panel
                .spawn(Node {
                    width: percent(100),
                    align_items: AlignItems::Center,
                    column_gap: px(12),
                    ..default()
                })
                .with_children(|row| {
                    row.spawn(Node {
                        width: px(16),
                        height: px(16),
                        ..default()
                    })
                    .insert(BackgroundColor(Color::srgb_u8(111, 219, 196)));
                    row.spawn((
                        Text::new("Native flex label"),
                        TextFont {
                            font_size: FontSize::Px(22.),
                            ..default()
                        },
                        Node {
                            flex_grow: 1.,
                            flex_shrink: 1.,
                            flex_basis: px(0),
                            min_width: px(0),
                            min_height: px(0),
                            ..default()
                        },
                    ));
                });
            panel.spawn((
                HtmlUi::new(assets.load("field-layout/page.html")),
                TemplateContext::new().with("query", "Orchard"),
                Node {
                    width: percent(100),
                    flex_direction: FlexDirection::Column,
                    ..default()
                },
            ));
        });
}

fn replace(
    mut signals: MessageReader<ElementSignal>,
    mut roots: Query<&mut TemplateContext, With<HtmlUi>>,
) {
    for signal in signals.read() {
        if signal.trigger == SignalTrigger::Click && signal.name.as_ref() == "replace" {
            let mut context = roots.single_mut().unwrap();
            let current = context.get("query").and_then(|q| q.as_str());
            let next = if current == Some("Orchard") {
                "Night garden"
            } else {
                "Orchard"
            };
            context.insert("query", next);
        }
    }
}
