//! Rendered + localized DOM → styled Bevy UI children of the `HtmlUi` entity.

mod collect;
mod diff;
mod layout_passes;
mod skeleton;
mod spec;
mod style;
mod text;
mod transitions;
mod window;

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use bevy::asset::{AssetEvent, AssetPath, LoadState};
use bevy::ecs::system::SystemParam;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use crate::cascade::{ElementState, HtmlStyles, Pseudo};
use crate::custom_elements;
use crate::fonts::{FontFamilies, FontSizeBudget, HtmlFontLimits};
use crate::html::{
    HtmlDebugOutline, HtmlUi, HtmlUiBuilt, HtmlUiRestyled, HtmlWindowed, RenderedHtml,
    TemplateContext,
};
use crate::l10n::LocalizedText;
use crate::rebuild::{Decision, Frame, Phase, RebuildState, Source};
use crate::signals::PseudoState;
use crate::style::{DefaultStylesheet, HtmlStylesheet, Stylesheet};
use crate::template::HtmlTemplate;

pub(crate) use layout_passes::{promote_auto_scroll, resolve_calc, size_images};
pub use skeleton::Skeleton;
#[cfg(feature = "svg")]
pub(crate) use style::CssFrame;
#[cfg(feature = "fuzzing")]
pub(crate) use style::{BoxStyle, root_style};
pub(crate) use style::{CssRoot, Styler, element_tag};
pub(crate) use transitions::advance_transitions;
pub(crate) use window::measure_window_heights;
pub use window::{WindowKey, WindowModel, WindowSpacer};

use collect::{Block, Item, collect_items};
use diff::{Tree, is_kept_child, update_children};
use layout_passes::InlineImages;
use skeleton::{
    SkeletonPass, pair_trees_into, queue_skeleton_update, remap_spec_handles, spec_count,
};
use spec::{DomNode, SpecNode, item_spec};
use style::{apply_root, context_vars_hash, css_value, root_element};
use window::{WindowCtx, children_are_opaque, coalesce_spacers, visible_region, visible_scroll};

// Re-exports for unit tests in `testing/unit/build.rs`.
#[cfg(test)]
use crate::cascade::{LineHeightSpec, TextAlignSpec, TextTransformSpec, TransitionProp};
#[cfg(test)]
use crate::css::property::{Easing as EasingFunction, StepPosition};
#[cfg(test)]
use style::{DEFAULT_COLOR, DEFAULT_FONT_SIZE, Style};
#[cfg(test)]
use text::transform_text;
#[cfg(test)]
use transitions::{ActiveTransition, Transitions, eased};

/// The system's asset params, bundled: Bevy's `SystemParam` tuples end at
/// 16, and `build_html_ui` has more.
#[derive(SystemParam)]
pub(crate) struct BuildAssets<'w> {
    sheets: Res<'w, Assets<Stylesheet>>,
    server: Res<'w, AssetServer>,
    images: Res<'w, Assets<Image>>,
    templates: Res<'w, Assets<HtmlTemplate>>,
    rem_size: Res<'w, RemSize>,
    #[cfg(feature = "svg")]
    inline_svgs: Res<'w, crate::svg::InlineSvgs>,
    font_limits: Res<'w, HtmlFontLimits>,
    font_sizes: ResMut<'w, FontSizeBudget>,
}

/// ADR 0031: the windowing params (the system is at Bevy's 16-param
/// limit).
#[derive(SystemParam)]
pub(crate) struct BuildWindow<'w, 's> {
    models: Query<'w, 's, &'static mut WindowModel>,
    tree: Tree<'w, 's>,
    pseudo_changed: Query<'w, 's, Entity, Changed<PseudoState>>,
}

type ViewsQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Ref<'static, RenderedHtml>,
        Ref<'static, LocalizedText>,
        Option<Ref<'static, HtmlStylesheet>>,
        Option<Ref<'static, HtmlDebugOutline>>,
        &'static HtmlUi,
        Option<&'static InlineImages>,
        &'static mut RebuildState,
        Option<&'static HtmlWindowed>,
        Option<&'static ScrollPosition>,
        Option<Ref<'static, ComputedNode>>,
    ),
    With<HtmlUi>,
>;

/// Groups entities whose `PseudoState` changed this frame by their owning
/// `HtmlUi` root (without scanning siblings yet — gated per UI by the active
/// stylesheet's selector reads).
fn collect_pseudo_owners(
    pseudo_changed: &Query<Entity, Changed<PseudoState>>,
    views: &ViewsQuery,
    parents: &Query<&ChildOf>,
) -> HashMap<Entity, Vec<Entity>> {
    let mut by_owner: HashMap<Entity, Vec<Entity>> = HashMap::new();
    for entity in pseudo_changed.iter() {
        let mut current = Some(entity);
        while let Some(node) = current {
            if views.contains(node) {
                by_owner.entry(node).or_default().push(entity);
                break;
            }
            current = parents.get(node).ok().map(|parent| parent.0);
        }
    }
    by_owner
}

/// Expands a UI's flipped `PseudoState` entities into the DOM handles that must
/// re-cascade (each flipped node, every ancestor up to `owner`, and — only when
/// the sheet uses `+`/`~` combinators — their following siblings), in the
/// previous build's handle space (ADR 0029).
fn expand_pseudo_flips(
    owner: Entity,
    flipped: &[Entity],
    include_siblings: bool,
    parents: &Query<&ChildOf>,
    tree: &Tree,
    dom_nodes: &Query<(&DomNode, Option<&PseudoState>)>,
) -> HashSet<tl::NodeHandle> {
    let mut blocked = HashSet::new();
    for &entity in flipped {
        let mut current = Some(entity);
        while let Some(node) = current {
            if node == owner {
                break;
            }
            if let Ok((handle, _)) = dom_nodes.get(node) {
                blocked.insert(**handle);
            }
            // ADR 0028: a flip can only change a following sibling's match
            // when the stylesheet actually contains `+`/`~` combinators.
            if include_siblings
                && let Ok(parent) = parents.get(node)
                && let Ok((Some(siblings), ..)) = tree.get(parent.0)
                && let Some(index) = siblings.iter().position(|child| child == node)
            {
                for sibling in &siblings[index + 1..] {
                    if let Ok((DomNode(handle), _)) = dom_nodes.get(*sibling) {
                        blocked.insert(*handle);
                    }
                }
            }
            current = parents.get(node).ok().map(|parent| parent.0);
        }
    }
    blocked
}

/// Walks a UI entity's existing DOM subtree to collect per-element interaction
/// states (`:hover`/`:active`/`:focus`), per-translation-fragment states, and
/// `:focus-within` ancestor handles, mapped into the current document's handle
/// space through `reverse`.
fn collect_dom_states(
    root: Entity,
    localized: &LocalizedText,
    reverse: &HashMap<tl::NodeHandle, tl::NodeHandle>,
    tree: &Tree,
    parents: &Query<&ChildOf>,
    dom_nodes: &Query<(&DomNode, Option<&PseudoState>)>,
) -> (
    HashMap<tl::NodeHandle, Pseudo>,
    HashMap<tl::NodeHandle, HashMap<tl::NodeHandle, Pseudo>>,
    HashSet<tl::NodeHandle>,
) {
    let to_pseudo = |state: Option<&PseudoState>| {
        state.copied().map_or(Pseudo::default(), |state| Pseudo {
            hover: state.hovered,
            active: state.active,
            focus: state.focused,
            focus_visible: state.focus_visible,
        })
    };
    let mut states = HashMap::new();
    let mut fragments: HashMap<tl::NodeHandle, HashMap<tl::NodeHandle, Pseudo>> = HashMap::new();
    let mut focus_within: HashSet<tl::NodeHandle> = HashSet::new();
    let mut stack = vec![(root, None)];
    while let Some((current, fragment)) = stack.pop() {
        if let Ok((handle, state)) = dom_nodes.get(current) {
            // ADR 0028: the focused element and every ancestor up the UI's
            // tree hold the focus for `:focus-within`.
            if state.is_some_and(|state| state.focused) {
                let mut ancestor = Some(current);
                while let Some(node) = ancestor {
                    if let Ok((DomNode(h), _)) = dom_nodes.get(node) {
                        focus_within.insert(reverse.get(h).copied().unwrap_or(*h));
                    }
                    ancestor = parents.get(node).ok().map(|parent| parent.0);
                }
            }
            let pseudo = to_pseudo(state);
            if pseudo != Pseudo::default() {
                let handle = reverse.get(&**handle).copied().unwrap_or(**handle);
                match fragment {
                    Some(block) => {
                        fragments.entry(block).or_default().insert(handle, pseudo);
                    }
                    None => {
                        states.insert(handle, pseudo);
                    }
                }
            }
        }
        // A translated element starts its own fragment (fragments aren't
        // localized again).
        let fragment = fragment.or_else(|| {
            dom_nodes.get(current).ok().and_then(|(handle, _)| {
                let handle = reverse.get(&**handle).copied().unwrap_or(**handle);
                localized.0.contains_key(&handle).then_some(handle)
            })
        });
        let nested_root = current != root && is_kept_child(tree, current);
        if !nested_root && let Ok((Some(children), ..)) = tree.get(current) {
            stack.extend(children.iter().map(|child| (child, fragment)));
        }
    }
    (states, fragments, focus_within)
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_html_ui(
    mut commands: Commands,
    mut sheet_events: MessageReader<AssetEvent<Stylesheet>>,
    mut image_events: MessageReader<AssetEvent<Image>>,
    assets: BuildAssets<'_>,
    default_sheet: Res<DefaultStylesheet>,
    fonts: Res<FontFamilies>,
    mut views: ViewsQuery,
    mut window: BuildWindow<'_, '_>,
    roots: Query<(&Node, Option<&CssRoot>), With<HtmlUi>>,
    parents: Query<&ChildOf>,
    contexts: Query<Ref<TemplateContext>>,
    mut skeletons: Query<&mut Skeleton>,
    dom_nodes: Query<(&DomNode, Option<&PseudoState>)>,
    mut removed_outlines: RemovedComponents<HtmlDebugOutline>,
    mut removed_sheets: RemovedComponents<HtmlStylesheet>,
) {
    let BuildAssets {
        sheets,
        server,
        images,
        templates,
        rem_size,
        #[cfg(feature = "svg")]
        inline_svgs,
        font_limits,
        mut font_sizes,
    } = assets;
    // Taken for the build (the `Styler`s borrow it), put back at the end;
    // no change detection: nothing reads it but the build.
    let font_budget = RefCell::new(std::mem::take(font_sizes.bypass_change_detection()));
    font_budget.borrow_mut().limits = font_limits.clone();
    // Removals aren't `Ref` changes, so they're read separately.
    let removed_outlines: HashSet<Entity> = removed_outlines.read().collect();
    let removed_sheets: HashSet<Entity> = removed_sheets.read().collect();
    let reloaded_sheets = crate::reloaded_ids(&mut sheet_events);
    let loaded_images = crate::reloaded_ids(&mut image_events);
    let phase = |handle: &Handle<Stylesheet>| match sheets.get(handle) {
        Some(_) => Phase::Ready,
        None if matches!(server.load_state(handle.id()), LoadState::Failed(_)) => Phase::Failed,
        None => Phase::Loading,
    };
    // A sheet reloaded, or one of its `border-image` images (re)loaded.
    let refreshed = |handle: &Handle<Stylesheet>| {
        reloaded_sheets.contains(&handle.id())
            || sheets.get(handle).is_some_and(|css| {
                css.images()
                    .any(|image| loaded_images.contains(&image.id()))
            })
    };
    let default_changed =
        default_sheet.is_changed() || default_sheet.0.as_ref().is_some_and(refreshed);

    let pseudo_owners = collect_pseudo_owners(&window.pseudo_changed, &views, &parents);
    let mut state_restyle: HashMap<Entity, HashSet<tl::NodeHandle>> = HashMap::new();

    let default_phase = default_sheet.0.as_ref().map(&phase);
    let default_sheet_ref = default_sheet
        .0
        .as_ref()
        .and_then(|default| sheets.get(default));
    let default_sheet_id = default_sheet.0.as_ref().map(Handle::id);
    let fonts_changed = fonts.is_changed();
    let has_loaded_images = !loaded_images.is_empty();
    let has_removed_sheets = !removed_sheets.is_empty();
    let has_removed_outlines = !removed_outlines.is_empty();
    let has_pseudo_owners = !pseudo_owners.is_empty();

    // First pass: the decision per UI. Nested UIs need the whole set before
    // anything acts.
    let mut decisions: Vec<(Entity, Decision, Frame, bool)> = Vec::new();
    for (
        entity,
        rendered,
        localized,
        own_sheet,
        outline,
        _ui,
        used_images,
        mut rebuild,
        windowed,
        scroll,
        computed,
    ) in &mut views
    {
        if windowed.is_some() && window.models.get(entity).is_err() {
            commands.entity(entity).insert(WindowModel::default());
        }
        let own_phase = own_sheet.as_ref().map(|own| phase(&own.0));
        let (names_sheet, names_sheet_id) = match (own_phase, default_phase) {
            (Some(Phase::Ready), _) => {
                let id = own_sheet.as_ref().map(|own| own.0.id());
                let sheet = own_sheet.as_ref().and_then(|own| sheets.get(&own.0));
                (sheet, id)
            }
            (Some(Phase::Loading), _) => (None, None),
            (Some(Phase::Failed) | None, Some(Phase::Ready)) => {
                (default_sheet_ref, default_sheet_id)
            }
            (Some(Phase::Failed) | None, _) => (None, None),
        };
        let own_changed = (has_removed_sheets && removed_sheets.contains(&entity))
            || own_sheet
                .as_ref()
                .is_some_and(|own| own.is_changed() || refreshed(&own.0));
        let context = contexts.get(entity).ok();
        let context_changed = context.as_ref().is_some_and(|c| c.is_changed());
        let needs_vars_hash = !rebuild.vars_checked
            || rebuild.vars_sheet != names_sheet_id
            || rebuild.vars_had_context != context.is_some()
            || own_changed
            || default_changed
            || rendered.is_changed()
            || context_changed;
        let vars_hash = if needs_vars_hash {
            context_vars_hash(names_sheet, context.as_deref(), &rebuild.inline_vars)
        } else {
            rebuild.vars
        };
        let vars_changed = vars_hash != rebuild.vars;

        // ADR 0031 (review_0006 J05): rebuild when scroll leaves slack,
        // viewport resizes, or heights changed.
        let window_changed = windowed.is_some()
            && window.models.get(entity).is_ok_and(|model| {
                let moved = scroll.zip(computed.as_ref()).zip(model.anchor).is_some_and(
                    |((scroll, node), anchor)| {
                        let delta = visible_scroll(scroll, node) - anchor;
                        delta > model.slack.0 || -delta > model.slack.1
                    },
                );
                let resized = computed
                    .as_ref()
                    .is_some_and(|node| (visible_region(node).0 - model.viewport).abs() > 0.5);
                model.changed || moved || resized
            });

        let state_changed = if has_pseudo_owners
            && let Some(flipped) = pseudo_owners.get(&entity)
            && let Some(compiled) = names_sheet.map(Stylesheet::compiled)
            && compiled.has_pseudo_state_rules()
        {
            state_restyle.insert(
                entity,
                expand_pseudo_flips(
                    entity,
                    flipped,
                    compiled.reads().siblings(),
                    &parents,
                    &window.tree,
                    &dom_nodes,
                ),
            );
            true
        } else {
            false
        };
        let images_changed = has_loaded_images
            && used_images.is_some_and(|images| {
                images
                    .0
                    .iter()
                    .any(|handle| loaded_images.contains(&handle.id()))
            });
        let content_changed = rendered.is_changed()
            || localized.is_changed()
            || (has_removed_outlines && removed_outlines.contains(&entity))
            || outline.as_ref().is_some_and(|outline| outline.is_changed())
            || window_changed;

        // Fast path for completely idle UIs: skip `decide` (avoiding `DerefMut`
        // change-tick writes) and never push into `decisions`.
        if rebuild.is_idle()
            && !own_changed
            && !default_changed
            && !fonts_changed
            && !state_changed
            && !vars_changed
            && !images_changed
            && !content_changed
        {
            continue;
        }

        let frame = Frame {
            own: own_phase,
            default: default_phase,
            document_ready: !matches!(*rendered, RenderedHtml::Pending),
            own_changed,
            default_changed,
            fonts_changed,
            state_changed,
            vars_changed,
            images_changed,
            content_changed,
        };
        let decision = rebuild.decide(frame);
        if matches!(decision, Decision::Wait | Decision::Skip) {
            continue;
        }
        rebuild.vars = vars_hash;
        rebuild.vars_checked = true;
        rebuild.vars_sheet = names_sheet_id;
        rebuild.vars_had_context = context.is_some();
        decisions.push((entity, decision, frame, rebuild.style_pending()));
    }
    // Deepest UIs first: a nested `HtmlUi`'s commands are queued before an
    // ancestor's, so an ancestor update that despawns the element holding it
    // comes after them.
    if decisions.len() > 1 {
        decisions
            .sort_by_key(|(entity, ..)| std::cmp::Reverse(parents.iter_ancestors(*entity).count()));
    }

    for (entity, decision, frame, style_pending) in decisions {
        let (source, restyle) = match decision {
            Decision::Wait | Decision::Skip => continue,
            Decision::Build(source) => (source, false),
            Decision::Restyle(source) => (source, true),
        };
        let Ok((
            _,
            rendered,
            localized,
            own_sheet,
            outline,
            ui,
            _used_images,
            mut rebuild,
            windowed,
            scroll,
            computed,
        )) = views.get_mut(entity)
        else {
            continue;
        };
        let mut model_guard = window.models.get_mut(entity).ok();
        // ADR 0029: read the full-style latch BEFORE the apply-clear consumes it.
        let full_style_latch = rebuild.pending_full_style();
        rebuild.style_pending_applied();
        let css = match source {
            Source::Own => own_sheet.as_ref().and_then(|own| sheets.get(&own.0)),
            Source::Default => default_sheet.0.as_ref().and_then(|d| sheets.get(d)),
            Source::Unstyled => None,
        };

        let context = contexts.get(entity).ok();
        let context_ref = context.as_deref();
        let lookup = |name: &str| {
            context_ref
                .and_then(|context| context.get(name))
                .and_then(css_value)
        };
        let styles = match css {
            Some(css) => HtmlStyles::from_compiled(css.compiled()).with_context(&lookup),
            None => HtmlStyles::default().with_context(&lookup),
        };
        let (root_el, root_inline) = match (&*rendered, &outline) {
            (RenderedHtml::Ready(document), None) => root_element(document.dom()),
            _ => (element_tag("html"), None),
        };
        let root_declared = styles.get_with_rc(
            &root_el,
            Pseudo::default(),
            root_inline.as_ref(),
            &[],
            &ElementState::default(),
        );
        let root = Styler {
            styles: &styles,
            fonts: &fonts,
            root_size: super::build::style::DEFAULT_FONT_SIZE,
            sheet: css,
            images: &images,
            server: Some(&server),
            template: None,
            #[cfg(feature = "svg")]
            inline_svgs: None,
            font_sizes: Some(&font_budget),
        }
        .style_from_declared(
            &root_el,
            &super::build::style::Style::default(),
            &root_declared,
        );
        let template = match (&*rendered, ui) {
            (RenderedHtml::Ready(_), HtmlUi(template)) => templates
                .get(template)
                .map(|template| AssetPath::parse(&template.name).clone_owned()),
            _ => None,
        };
        let styler = Styler {
            styles: &styles,
            fonts: &fonts,
            root_size: root.size,
            sheet: css,
            images: &images,
            server: Some(&server),
            template,
            #[cfg(feature = "svg")]
            inline_svgs: Some(&inline_svgs),
            font_sizes: Some(&font_budget),
        };

        let mut root_box = styler.box_from_declared(&root_declared);
        root_box.fade(root.opacity);
        let root_grid = root_box.layout.grid_names();
        let default_gap = match root_box.row_gap {
            Some(gap) => Val::Px(gap),
            None => roots.get(entity).map_or(Val::Auto, |(node, state)| {
                match state.filter(|state| state.row_gap.is_some()) {
                    Some(state) => state.base.row_gap,
                    None => node.row_gap,
                }
            }),
        };
        let root_size = root.size;
        let root_pointer_events = root.pointer_events;
        commands
            .entity(entity)
            .queue(move |mut entity: EntityWorldMut| {
                apply_root(&mut entity, root_box, root_pointer_events, root_size);
            });

        // ADR 0021 & ADR 0029: skeleton reuse pairing.
        let document_ready = !matches!(*rendered, RenderedHtml::Pending);
        let skeleton_eligible = outline.is_none()
            && !removed_outlines.contains(&entity)
            && document_ready
            && (rendered.is_changed() || restyle || windowed.is_some())
            && (!style_pending || restyle);
        let (previous_useful, previous_since_try, previous_strike, prev_table_len, had_skeleton) =
            skeletons
                .get(entity)
                .map_or((true, 0, 0, 0, false), |skeleton| {
                    (
                        skeleton.useful,
                        skeleton.since_try,
                        skeleton.strike,
                        skeleton.table.len(),
                        true,
                    )
                });
        let mut pairing = HashMap::default();
        let mut reverse = HashMap::default();
        let mut clean = HashSet::default();
        let mut skeleton_mut = if skeleton_eligible {
            skeletons.get_mut(entity).ok()
        } else {
            None
        };
        let pass = 'pass: {
            let Some(skeleton) = skeleton_mut.as_mut() else {
                break 'pass None;
            };
            let retry_every = 16u32 << skeleton.strike.min(4);
            if !skeleton.useful && skeleton.since_try < retry_every && windowed.is_none() {
                break 'pass None;
            }
            let Some(old_document) = skeleton.document.as_ref() else {
                break 'pass None;
            };
            let RenderedHtml::Ready(document) = &*rendered else {
                break 'pass None;
            };
            let full_style = restyle
                && (frame.own_changed
                    || (frame.own != Some(Phase::Ready) && frame.default_changed)
                    || frame.fonts_changed
                    || frame.images_changed
                    || frame.vars_changed
                    || full_style_latch);
            let blocked = state_restyle.remove(&entity).unwrap_or_default();
            let cap = skeleton.table.len().saturating_mul(2);
            pairing.reserve(cap);
            reverse.reserve(cap);
            clean.reserve(cap);
            pair_trees_into(
                old_document.dom(),
                document.dom(),
                old_document.has_l10n() || document.has_l10n(),
                &mut pairing,
                &mut reverse,
                &mut clean,
                styles.reads(),
            );
            remap_spec_handles(&mut skeleton.specs, &reverse);
            break 'pass Some(SkeletonPass {
                pairing: &pairing,
                clean: &clean,
                specs: &skeleton.specs,
                table: &skeleton.table,
                reused: Cell::new(0),
                full_style,
                flipped: blocked,
                reverse: &reverse,
            });
        };

        let (states, fragments, focus_within) = collect_dom_states(
            entity,
            &localized,
            &reverse,
            &window.tree,
            &parents,
            &dom_nodes,
        );

        let items = if outline.is_some() {
            let text = match &*rendered {
                RenderedHtml::Pending => continue,
                RenderedHtml::Ready(document) => {
                    let outline = document.outline(&localized);
                    debug!("DOM of {entity}:\n{outline}");
                    outline.trim_end().to_owned()
                }
                RenderedHtml::Failed(message) => format!("failed to render: {message}"),
            };
            let style = styler.style_of(
                &element_tag("pre"),
                &root,
                Pseudo::default(),
                None,
                &[],
                &ElementState::default(),
            );
            vec![Item::Block(Block::plain_text(style, text))]
        } else {
            match &*rendered {
                RenderedHtml::Pending => continue,
                RenderedHtml::Ready(document) => {
                    let window_slack = (Cell::new(f32::INFINITY), Cell::new(f32::INFINITY));
                    let mut built_window: Option<(f32, f32)> = None;
                    let window_stale = Cell::new(false);
                    let window_ctx = windowed
                        .as_ref()
                        .zip(scroll.as_ref())
                        .zip(computed.as_ref())
                        .and_then(|((windowed, scroll), node)| {
                            let model = model_guard.as_deref_mut()?;
                            model.changed = false;
                            match pass.as_ref() {
                                Some(pass) if rendered.is_changed() => model.remap(pass.reverse),
                                None if rendered.is_changed() => model.clear(),
                                _ => {}
                            }
                            if roots
                                .get(entity)
                                .is_ok_and(|(root_node, _)| children_are_opaque(root_node))
                            {
                                return None;
                            }
                            let (viewport, padding_top) = visible_region(node);
                            if viewport <= 0.0 {
                                return None;
                            }
                            let margin = windowed.margin_viewports.max(0.0) * viewport;
                            let scroll = visible_scroll(scroll, node);
                            let offset = scroll - padding_top;
                            let default_gap = match default_gap {
                                Val::Px(gap) => gap,
                                _ => 0.0,
                            };
                            built_window = Some((scroll, viewport));
                            Some(WindowCtx {
                                model,
                                band: (offset - margin, offset + viewport + margin),
                                frames: RefCell::new(Vec::new()),
                                default_gap,
                                slack: &window_slack,
                                stale: &window_stale,
                            })
                        });
                    let (items, inline_vars) = collect_items(
                        document.dom(),
                        &localized.0,
                        Some(&states),
                        &fragments,
                        &focus_within,
                        &styler,
                        root,
                        root_grid.as_ref(),
                        pass.as_ref(),
                        window_ctx,
                    );
                    if windowed.is_some()
                        && let Some(model) = model_guard.as_deref_mut()
                    {
                        match built_window {
                            Some((anchor, viewport)) => {
                                model.anchor = Some(anchor);
                                model.slack = (window_slack.0.get(), window_slack.1.get());
                                model.viewport = viewport;
                                model.changed |= window_stale.get();
                            }
                            None => {
                                model.anchor = None;
                                model.viewport =
                                    computed.as_ref().map_or(0.0, |node| visible_region(node).0);
                            }
                        }
                    }
                    // Union with the previous inline-var set on reuse builds
                    // (reused subtrees skip scanning), keeping the list sorted
                    // and deduplicated so unchanged sets compare equal without
                    // triggering spurious restyles (review_0003 G27).
                    let inline_vars = if pass.as_ref().is_some_and(|pass| pass.reused.get() > 0) {
                        let mut merged = inline_vars;
                        merged.extend(rebuild.inline_vars.iter().cloned());
                        merged.sort();
                        merged.dedup();
                        merged
                    } else {
                        inline_vars
                    };
                    if rebuild.inline_vars != inline_vars {
                        rebuild.inline_vars = inline_vars;
                        rebuild.vars = 0;
                        rebuild.vars_checked = false;
                    }
                    items
                }
                RenderedHtml::Failed(message) => {
                    vec![Item::Block(Block::plain_text(
                        root,
                        format!("failed to render: {message}"),
                    ))]
                }
            }
        };

        // ADR 0031: coalesce top-level consecutive spacers.
        let items = coalesce_spacers(items);
        let specs: Vec<SpecNode> = items
            .into_iter()
            .map(|item| match item {
                Item::Cached(spec) => SpecNode::Cached(spec),
                item => SpecNode::Fresh(Arc::new(item_spec(&styler, item, default_gap))),
            })
            .collect();
        let inline_images: Vec<Handle<Image>> = specs
            .iter()
            .flat_map(|spec| spec.spec().images.iter().cloned())
            .collect();
        commands.entity(entity).insert(InlineImages(inline_images));
        if **rem_size != root_size {
            commands.insert_resource(RemSize(root_size));
        }
        let mut connected = Vec::new();
        let spawned = update_children(
            &mut commands,
            entity,
            &specs,
            &window.tree,
            entity,
            &mut connected,
            &dom_nodes,
            Some(&pairing),
            windowed.is_some(),
        );
        if outline.is_none() {
            let current_document = match &*rendered {
                RenderedHtml::Ready(document) => Some(document.clone()),
                _ => None,
            };
            let any_build = matches!(decision, Decision::Build(_));
            let (useful, since_try, strike, reuse) = match pass.as_ref() {
                Some(pass) => {
                    let total = spec_count(&specs);
                    let content_build = any_build && (rendered.is_changed() || windowed.is_none());
                    let content_useful = pass.reused.get() > 0 && pass.reused.get() * 2 >= total;
                    let useful = if content_build {
                        content_useful
                    } else {
                        previous_useful
                    };
                    let strike = if !content_build {
                        previous_strike
                    } else if content_useful {
                        0
                    } else {
                        previous_strike + 1
                    };
                    (
                        useful,
                        0,
                        strike,
                        any_build.then(|| (pass.reused.get(), total)),
                    )
                }
                None if !had_skeleton => (true, 0, 0, None),
                None => (
                    previous_useful,
                    previous_since_try + u32::from(skeleton_eligible),
                    previous_strike,
                    any_build.then(|| (0, spec_count(&specs))),
                ),
            };
            queue_skeleton_update(
                &mut commands,
                entity,
                current_document,
                specs,
                prev_table_len,
                useful,
                since_try,
                strike,
                reuse,
            );
        }
        // After the spawns, before `HtmlUiBuilt`: its observers see what the
        // definitions attached.
        for element in connected {
            commands.queue(move |world: &mut World| custom_elements::connect(world, element));
        }
        // `HtmlUiRestyled` promises every element (and what the app attached)
        // was kept; anything else is a build.
        if restyle && !spawned {
            commands.trigger(HtmlUiRestyled { entity });
        } else {
            commands.trigger(HtmlUiBuilt { entity });
        }
    }
    *font_sizes.bypass_change_detection() = font_budget.into_inner();
}

#[cfg(test)]
#[path = "../../testing/unit/build.rs"]
mod tests;
