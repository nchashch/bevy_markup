use super::*;
use bevy::camera::NormalizedRenderTarget;
use bevy::ecs::system::RunSystemOnce;
use bevy::picking::backend::HitData;
use bevy::picking::events::Pointer;
use bevy::picking::pointer::Location;
use bevy::window::WindowRef;
use std::time::Duration;

/// bug_0021: an app system despawning a UI in the same frame (its
/// command buffer applied first) must not make the queued `PseudoState`
/// insert panic.
#[test]
fn pseudo_states_tolerate_a_same_frame_despawn() {
    let mut app = App::new();
    app.init_resource::<HoverMap>();
    let element = app.world_mut().spawn(HtmlElement::default()).id();
    app.add_systems(
        Update,
        (
            move |mut commands: Commands| commands.entity(element).despawn(),
            update_pseudo_states,
        )
            .chain_ignore_deferred(),
    );
    app.update();
    assert!(app.world().get_entity(element).is_err());
}
use tl::parse;

fn bindings(html: &str) -> Vec<SignalBinding> {
    let dom = parse(html, tl::ParserOptions::default()).expect("parse");
    let tag = dom.children().iter().find_map(|handle| {
        handle.get(dom.parser()).and_then(|node| match node {
            tl::Node::Tag(tag) => Some(tag),
            _ => None,
        })
    });
    signal_bindings(tag.expect("tag"))
}

#[test]
fn hooks_parse_with_payloads() {
    let bindings = bindings(
        r#"<div data-on-click="buy" data-on-enter="peek"
                 data-with='{ "n": 3, "id": "torch" }'></div>"#,
    );
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[0].trigger, SignalTrigger::Click);
    assert_eq!(bindings[0].name, "buy");
    assert_eq!(bindings[0].payload["n"], 3);
    assert_eq!(bindings[0].payload["id"], "torch");
    assert_eq!(bindings[1].trigger, SignalTrigger::Enter);
    assert_eq!(bindings[1].payload["id"], "torch");
}

#[test]
fn absent_or_invalid_payload_is_null() {
    let parsed = bindings(r#"<div data-on-leave="unpeek"></div>"#);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].trigger, SignalTrigger::Leave);
    assert_eq!(parsed[0].payload, Value::Null);

    let parsed = bindings(r#"<div data-on-click="x" data-with="{oops}"></div>"#);
    assert_eq!(parsed[0].payload, Value::Null);
}

#[test]
fn unknown_triggers_and_empty_names_are_skipped() {
    let parsed =
        bindings(r#"<div data-on-drag="x" data-on-click="" data-on-press="  "></div>"#);
    assert!(parsed.is_empty());
}

#[test]
fn entities_are_decoded_in_names_and_payloads() {
    let parsed =
        bindings(r#"<div data-on-click="a &amp; b" data-with='{"s": "x &lt; y"}'></div>"#);
    assert_eq!(parsed[0].name, "a & b");
    assert_eq!(parsed[0].payload["s"], "x < y");
}

/// A deeper bound element suppresses its ancestors, and only for its own
/// trigger; an unrelated hit doesn't suppress.
#[test]
fn deeper_bound_element_wins() {
    let mut world = World::new();
    let binding = |trigger: SignalTrigger| SignalBinding {
        trigger,
        name: "x".into(),
        payload: Value::Null,
    };
    // parent ← middle ← hit; only `hit` (the deepest node) is bound for
    // click, `parent` for click and enter.
    let parent = world
        .spawn(ElementSignals(vec![
            binding(SignalTrigger::Click),
            binding(SignalTrigger::Enter),
        ]))
        .id();
    let middle = world.spawn_empty().id();
    world.entity_mut(middle).insert(ChildOf(parent));
    let hit = world
        .spawn(ElementSignals(vec![binding(SignalTrigger::Click)]))
        .insert(ChildOf(middle))
        .id();
    let unrelated = world.spawn_empty().id();

    let (click, enter, outside) = world
        .run_system_once(
            move |signals: Query<&ElementSignals>,
                  parents: Query<&ChildOf>,
                  submits: Query<(), With<FormSubmitButton>>| {
                (
                    covered_by_deeper(
                        hit,
                        parent,
                        SignalTrigger::Click,
                        &signals,
                        &submits,
                        &parents,
                    ),
                    covered_by_deeper(
                        hit,
                        parent,
                        SignalTrigger::Enter,
                        &signals,
                        &submits,
                        &parents,
                    ),
                    covered_by_deeper(
                        hit,
                        unrelated,
                        SignalTrigger::Click,
                        &signals,
                        &submits,
                        &parents,
                    ),
                )
            },
        )
        .unwrap();
    // The child is bound for click: the parent's click is suppressed,
    // its enter isn't. An unrelated hit suppresses nothing.
    assert!(click);
    assert!(!enter);
    assert!(!outside);
}

/// Primary clicks fire `Click` (with the click count); every other
/// button fires `AuxClick`; presses and releases keep their triggers and
/// button, with a count of 1.
#[test]
fn click_triggers_follow_the_button() {
    let pointer = Pointer::new(
        PointerId::Mouse,
        Location {
            target: NormalizedRenderTarget::Window(
                WindowRef::Primary
                    .normalize(Some(Entity::PLACEHOLDER))
                    .unwrap(),
            ),
            position: Vec2::ZERO,
        },
    );
    let hit = || HitData::new(Entity::PLACEHOLDER, 0.0, None, None);
    for button in [
        PointerButton::Primary,
        PointerButton::Secondary,
        PointerButton::Middle,
    ] {
        let click = PointerClick {
            entity: Entity::PLACEHOLDER,
            pointer: pointer.clone(),
            button,
            hit: hit(),
            duration: Duration::ZERO,
            count: 2,
        };
        let (trigger, event_button) = click.signal_trigger();
        assert_eq!(event_button, button);
        assert_eq!(
            trigger,
            if button == PointerButton::Primary {
                SignalTrigger::Click
            } else {
                SignalTrigger::AuxClick
            }
        );
        assert_eq!(click.count(), 2);

        let press = PointerPress {
            entity: Entity::PLACEHOLDER,
            pointer: pointer.clone(),
            button,
            hit: hit(),
            count: 1,
        };
        assert_eq!(press.signal_trigger(), (SignalTrigger::Press, button));
        assert_eq!(press.count(), 1);

        let release = PointerRelease {
            entity: Entity::PLACEHOLDER,
            pointer: pointer.clone(),
            button,
            hit: hit(),
        };
        assert_eq!(release.signal_trigger(), (SignalTrigger::Release, button));
        assert_eq!(release.count(), 1);
    }
}
