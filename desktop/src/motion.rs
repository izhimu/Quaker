use std::{
    cell::Cell,
    f32::consts::{FRAC_PI_2, PI, TAU},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AlignItems, AnyElement, App, BorderStyle, Bounds, ContentMask, Corners, Display, Edges,
    Element, ElementId, FlexDirection, Global, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, Overflow, Pixels, Radians, Rgba, Style, Transformation, Window, div,
    point, prelude::*, px, quad, radians, rgb, size, svg,
};

use crate::theme::ui_length;

/// Unified motion timing tokens (aligned with docs/ui-design.md).
pub const DURATION_MICRO: Duration = Duration::from_millis(100);
pub const DURATION_FAST: Duration = Duration::from_millis(160);
pub const DURATION_STANDARD: Duration = Duration::from_millis(220);
#[allow(dead_code)]
pub const DURATION_SLOW: Duration = Duration::from_millis(300);
pub const DURATION_PULSE: Duration = Duration::from_millis(1800);
pub const DURATION_SPIN: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, Default)]
pub struct MotionSettings {
    pub reduced: bool,
}

impl Global for MotionSettings {}

pub fn env_reduce_motion() -> bool {
    std::env::var("QUAKER_REDUCE_MOTION")
        .ok()
        .is_some_and(|value| {
            let trimmed = value.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
}

pub fn is_reduced(cx: &App) -> bool {
    env_reduce_motion()
        || cx
            .try_global::<MotionSettings>()
            .is_some_and(|settings| settings.reduced)
}

pub fn set_reduced(cx: &mut App, reduced: bool) {
    cx.set_global(MotionSettings { reduced });
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FocusVisibility {
    pub keyboard_active: bool,
}

impl Global for FocusVisibility {}

pub fn is_keyboard_focus_visible(cx: &App) -> bool {
    cx.try_global::<FocusVisibility>()
        .is_some_and(|state| state.keyboard_active)
}

pub fn set_keyboard_focus_visible(cx: &mut App, keyboard_active: bool) {
    if is_keyboard_focus_visible(cx) != keyboard_active {
        cx.set_global(FocusVisibility { keyboard_active });
    }
}

/// Evaluates `builder` during `request_layout` with whether keyboard Tab focus
/// rings should be visible, hiding focus outlines after mouse clicks.
pub fn with_focus_visible(
    builder: impl FnOnce(bool) -> AnyElement + 'static,
) -> FocusVisibleElement {
    FocusVisibleElement {
        builder: Some(Box::new(builder)),
    }
}

pub struct FocusVisibleElement {
    builder: Option<Box<dyn FnOnce(bool) -> AnyElement + 'static>>,
}

impl IntoElement for FocusVisibleElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for FocusVisibleElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut element = (self.builder.take().expect("focus visible builder consumed"))(
            is_keyboard_focus_visible(cx),
        );
        let layout_id = element.request_layout(window, cx);
        (layout_id, element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Linear easing in [0.0, 1.0].
#[allow(dead_code)]
pub fn linear(t: f32) -> f32 {
    t.clamp(0.0, 1.0)
}

/// Cubic ease-out: snappy entrance with soft deceleration.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Quartic ease-out: crisp response for popovers and drawers.
#[allow(dead_code)]
pub fn ease_out_quart(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}

/// Cubic ease-in: crisp exit acceleration.
#[allow(dead_code)]
pub fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

/// Cubic ease-in-out: smooth symmetric curve for state transitions.
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Smooth breathing curve in [0.0, 1.0] over one cycle.
pub fn breathe(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (t * TAU).cos()
}

/// Linearly interpolate between two f32 values.
pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t.clamp(0.0, 1.0)
}

/// Linearly interpolate between two pixel lengths.
pub fn lerp_px(from: f32, to: f32, t: f32) -> Pixels {
    px(lerp(from, to, t))
}

/// Linearly interpolate two colors in RGBA space so dark UI transitions never hue-shift.
pub fn lerp_color(from: impl Into<Hsla>, to: impl Into<Hsla>, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return from.into();
    }
    if t >= 1.0 {
        return to.into();
    }
    let a = Rgba::from(from.into());
    let b = Rgba::from(to.into());
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

/// Interruptible multi-channel color transition keyed by `ElementId`.
///
/// Smoothly interpolates an array of `N` `Hsla` colors whenever any target color changes.
pub fn animated_colors<const N: usize>(
    id: impl Into<ElementId>,
    targets: [Hsla; N],
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: impl Fn([Hsla; N]) -> AnyElement + 'static,
) -> ColorTransitionElement<N> {
    ColorTransitionElement {
        id: id.into(),
        targets,
        duration,
        easing,
        builder: Box::new(builder),
    }
}

struct ColorTransitionState<const N: usize> {
    from: [Hsla; N],
    to: [Hsla; N],
    current: [Hsla; N],
    start: Instant,
}

pub struct ColorTransitionElement<const N: usize> {
    id: ElementId,
    targets: [Hsla; N],
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: Box<dyn Fn([Hsla; N]) -> AnyElement + 'static>,
}

impl<const N: usize> IntoElement for ColorTransitionElement<N> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl<const N: usize> Element for ColorTransitionElement<N> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let colors = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut state = state.unwrap_or_else(|| ColorTransitionState {
                from: self.targets,
                to: self.targets,
                current: self.targets,
                start: Instant::now(),
            });

            if reduced || self.duration.is_zero() {
                state.from = self.targets;
                state.to = self.targets;
                state.current = self.targets;
                return (self.targets, state);
            }

            if state.to != self.targets {
                state.from = state.current;
                state.to = self.targets;
                state.start = Instant::now();
            }

            let raw_t = (state.start.elapsed().as_secs_f32() / self.duration.as_secs_f32())
                .clamp(0.0, 1.0);
            let eased = (self.easing)(raw_t).clamp(0.0, 1.0);
            let mut next = state.current;
            for (idx, item) in next.iter_mut().enumerate() {
                *item = lerp_color(state.from[idx], state.to[idx], eased);
            }
            state.current = next;

            if raw_t < 1.0 && state.from != state.to {
                window.request_animation_frame();
            }

            (next, state)
        });

        let mut element = (self.builder)(colors);
        let layout_id = element.request_layout(window, cx);
        (layout_id, element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Interruptible stateful float transition keyed by `ElementId`.
///
/// Snaps to `target` on initial mount and smoothly interpolates whenever `target` changes.
pub fn animated_transition(
    id: impl Into<ElementId>,
    target: f32,
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: impl Fn(f32) -> AnyElement + 'static,
) -> TransitionElement {
    TransitionElement {
        id: id.into(),
        target,
        duration,
        easing,
        builder: Box::new(builder),
    }
}

/// Interruptible boolean state transition (`false` -> `0.0`, `true` -> `1.0`).
pub fn animated_bool(
    id: impl Into<ElementId>,
    active: bool,
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: impl Fn(f32) -> AnyElement + 'static,
) -> TransitionElement {
    animated_transition(
        id,
        if active { 1.0 } else { 0.0 },
        duration,
        easing,
        builder,
    )
}

struct TransitionState {
    from: f32,
    to: f32,
    current: f32,
    start: Instant,
}

pub struct TransitionElement {
    id: ElementId,
    target: f32,
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: Box<dyn Fn(f32) -> AnyElement + 'static>,
}

impl IntoElement for TransitionElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TransitionElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let value = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut state = state.unwrap_or_else(|| TransitionState {
                from: self.target,
                to: self.target,
                current: self.target,
                start: Instant::now(),
            });

            if reduced || self.duration.is_zero() {
                state.from = self.target;
                state.to = self.target;
                state.current = self.target;
                return (self.target, state);
            }

            if (state.to - self.target).abs() > 1e-4 {
                state.from = state.current;
                state.to = self.target;
                state.start = Instant::now();
            }

            let raw_t =
                (state.start.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
            let eased = (self.easing)(raw_t).clamp(0.0, 1.0);
            let current = state.from + (state.to - state.from) * eased;
            state.current = current;

            if raw_t < 1.0 && (state.to - state.from).abs() > 1e-4 {
                window.request_animation_frame();
            }

            (current, state)
        });

        let mut element = (self.builder)(value);
        let layout_id = element.request_layout(window, cx);
        (layout_id, element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Mount/keyed entrance animation (`0.0 -> 1.0`).
/// Respects reduced motion automatically.
pub fn animated_enter(
    id: impl Into<ElementId>,
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: impl Fn(f32) -> AnyElement + 'static,
) -> EnterElement {
    EnterElement {
        id: id.into(),
        duration,
        easing,
        builder: Box::new(builder),
    }
}

struct EnterState {
    start: Instant,
    primed: bool,
}

pub struct EnterElement {
    id: ElementId,
    duration: Duration,
    easing: fn(f32) -> f32,
    builder: Box<dyn Fn(f32) -> AnyElement + 'static>,
}

impl IntoElement for EnterElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EnterElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let delta = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut is_mount = false;
            let mut state = state.unwrap_or_else(|| {
                is_mount = true;
                EnterState {
                    start: Instant::now(),
                    primed: false,
                }
            });
            if reduced || self.duration.is_zero() {
                state.primed = true;
                return (1.0, state);
            }
            if is_mount {
                window.request_animation_frame();
                return (0.0, state);
            }
            if !state.primed {
                state.primed = true;
                if state.start.elapsed() > Duration::from_millis(24) {
                    state.start = Instant::now() - Duration::from_millis(16);
                }
            }
            let raw_t =
                (state.start.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
            if raw_t < 1.0 {
                window.request_animation_frame();
            }
            ((self.easing)(raw_t).clamp(0.0, 1.0), state)
        });

        let mut element = (self.builder)(delta);
        let layout_id = element.request_layout(window, cx);
        (layout_id, element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Overlay presence transition: smoothly animates both opening (`0 -> 1`) and
/// non-blocking closing (`1 -> 0`) without dropping state or blocking pointer clicks on exit.
pub fn animated_presence(
    id: impl Into<ElementId>,
    open: bool,
    enter_duration: Duration,
    exit_duration: Duration,
    builder: impl Fn(f32, bool) -> AnyElement + 'static,
) -> PresenceElement {
    PresenceElement {
        id: id.into(),
        open,
        enter_duration,
        exit_duration,
        active_tracker: None,
        builder: Box::new(builder),
    }
}

struct PresenceState {
    from: f32,
    to: f32,
    current: f32,
    start: Instant,
    primed: bool,
}

pub struct PresenceElement {
    id: ElementId,
    open: bool,
    enter_duration: Duration,
    exit_duration: Duration,
    active_tracker: Option<Rc<Cell<bool>>>,
    builder: Box<dyn Fn(f32, bool) -> AnyElement + 'static>,
}

impl PresenceElement {
    /// Tracks whether this presence element is still visible or animating out.
    pub fn track_active(mut self, tracker: Rc<Cell<bool>>) -> Self {
        self.active_tracker = Some(tracker);
        self
    }
}

impl IntoElement for PresenceElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for PresenceElement {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let target = if self.open { 1.0 } else { 0.0 };
        let progress = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut state = state.unwrap_or_else(|| PresenceState {
                from: 0.0,
                to: 0.0,
                current: 0.0,
                start: Instant::now(),
                primed: true,
            });

            if reduced {
                state.from = target;
                state.to = target;
                state.current = target;
                state.primed = true;
                return (target, state);
            }

            let transition_started = (state.to - target).abs() > 1e-4;
            if transition_started {
                state.from = state.current;
                state.to = target;
                state.start = Instant::now();
                state.primed = false;
                window.request_animation_frame();
                return (state.current, state);
            }

            if !state.primed {
                state.primed = true;
                if state.start.elapsed() > Duration::from_millis(24) {
                    state.start = Instant::now() - Duration::from_millis(16);
                }
            }

            let duration = if self.open {
                self.enter_duration
            } else {
                self.exit_duration
            };

            let raw_t = if duration.is_zero() {
                1.0
            } else {
                (state.start.elapsed().as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
            };
            let eased = ease_out_cubic(raw_t);
            let current = state.from + (state.to - state.from) * eased;
            state.current = current;

            if raw_t < 1.0 && (state.to - state.from).abs() > 1e-4 {
                window.request_animation_frame();
            }

            (current, state)
        });

        let active = self.open || progress > 0.001;
        if let Some(tracker) = &self.active_tracker {
            tracker.set(active);
        }

        if !active {
            let layout_id = window.request_layout(Style::default(), [], cx);
            return (layout_id, None);
        }

        let mut element = (self.builder)(progress, self.open);
        let layout_id = element.request_layout(window, cx);
        (layout_id, Some(element))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(element) = element {
            element.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(element) = element {
            element.paint(window, cx);
        }
    }
}

/// Smooth height + opacity accordion collapse/expand container.
///
/// Measures the child's natural height dynamically via flex layout, masks overflow
/// during transition, and supports mid-flight interruption cleanly.
pub fn animated_collapse(
    id: impl Into<ElementId>,
    open: bool,
    duration: Duration,
    child: impl IntoElement,
) -> CollapseElement {
    CollapseElement {
        id: id.into(),
        open,
        duration,
        child: Some(child.into_any_element()),
    }
}

struct CollapseState {
    from: f32,
    to: f32,
    current: f32,
    start: Instant,
    measured_height: Option<Pixels>,
}

pub struct CollapseElement {
    id: ElementId,
    open: bool,
    duration: Duration,
    child: Option<AnyElement>,
}

pub enum CollapseLayoutState {
    Hidden,
    Full(AnyElement),
    Animating {
        inner: AnyElement,
        inner_layout_id: LayoutId,
    },
}

impl IntoElement for CollapseElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for CollapseElement {
    type RequestLayoutState = CollapseLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let target = if self.open { 1.0 } else { 0.0 };
        let (progress, measured_height) =
            window.with_element_state(global_id.unwrap(), |state, window| {
                let mut state = state.unwrap_or_else(|| CollapseState {
                    from: target,
                    to: target,
                    current: target,
                    start: Instant::now(),
                    measured_height: None,
                });

                if reduced || self.duration.is_zero() {
                    state.from = target;
                    state.to = target;
                    state.current = target;
                    let height = state.measured_height;
                    return ((target, height), state);
                }

                if (state.to - target).abs() > 1e-4 {
                    state.from = state.current;
                    state.to = target;
                    state.start = Instant::now();
                }

                let raw_t = (state.start.elapsed().as_secs_f32() / self.duration.as_secs_f32())
                    .clamp(0.0, 1.0);
                let eased = if self.open {
                    ease_out_cubic(raw_t)
                } else {
                    ease_in_out_cubic(raw_t)
                };
                let current = state.from + (state.to - state.from) * eased;
                state.current = current;

                if raw_t < 1.0 && (state.to - state.from).abs() > 1e-4 {
                    window.request_animation_frame();
                }

                let height = state.measured_height;
                ((current, height), state)
            });

        let mut child = self.child.take().expect("collapse child already consumed");

        if progress <= 0.001 && !self.open {
            let layout_id = window.request_layout(Style::default(), [], cx);
            return (layout_id, CollapseLayoutState::Hidden);
        }

        if progress >= 0.999 && self.open {
            let layout_id = child.request_layout(window, cx);
            return (layout_id, CollapseLayoutState::Full(child));
        }

        let opacity = (0.25 + 0.75 * progress).clamp(0.0, 1.0);
        let mut inner = div()
            .flex_none()
            .opacity(opacity)
            .child(child)
            .into_any_element();
        let inner_layout_id = inner.request_layout(window, cx);

        let visible_height = measured_height.map(|h| h * progress).unwrap_or(px(0.0));
        let mut outer_style = Style::default();
        outer_style.display = Display::Flex;
        outer_style.flex_direction = FlexDirection::Column;
        outer_style.overflow.x = Overflow::Hidden;
        outer_style.overflow.y = Overflow::Hidden;
        outer_style.size.height = visible_height.into();
        let layout_id = window.request_layout(outer_style, [inner_layout_id], cx);

        (
            layout_id,
            CollapseLayoutState::Animating {
                inner,
                inner_layout_id,
            },
        )
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match state {
            CollapseLayoutState::Hidden => {}
            CollapseLayoutState::Full(child) => {
                if let Some(global_id) = global_id {
                    window.with_element_state::<CollapseState, _>(global_id, |el_state, _| {
                        let mut el_state = el_state.unwrap_or_else(|| CollapseState {
                            from: 1.0,
                            to: 1.0,
                            current: 1.0,
                            start: Instant::now(),
                            measured_height: Some(bounds.size.height),
                        });
                        el_state.measured_height = Some(bounds.size.height);
                        ((), el_state)
                    });
                }
                child.prepaint(window, cx);
            }
            CollapseLayoutState::Animating {
                inner,
                inner_layout_id,
            } => {
                let natural_height = window.layout_bounds(*inner_layout_id).size.height;
                if let Some(global_id) = global_id {
                    window.with_element_state::<CollapseState, _>(global_id, |el_state, window| {
                        let mut el_state = el_state.unwrap_or_else(|| CollapseState {
                            from: 0.0,
                            to: 1.0,
                            current: 0.0,
                            start: Instant::now(),
                            measured_height: None,
                        });
                        let was_none = el_state.measured_height.is_none();
                        el_state.measured_height = Some(natural_height);
                        if was_none && natural_height > px(0.0) {
                            window.request_animation_frame();
                        }
                        ((), el_state)
                    });
                }
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    inner.prepaint(window, cx);
                });
            }
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match state {
            CollapseLayoutState::Hidden => {}
            CollapseLayoutState::Full(child) => child.paint(window, cx),
            CollapseLayoutState::Animating { inner, .. } => {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    inner.paint(window, cx);
                });
            }
        }
    }
}

/// Smoothly rotating chevron (`0deg` when collapsed, `90deg` when expanded).
pub fn rotating_chevron(
    id: impl Into<ElementId>,
    expanded: bool,
    size_px: f32,
    color: u32,
) -> impl IntoElement {
    animated_bool(
        id,
        expanded,
        DURATION_FAST,
        ease_in_out_cubic,
        move |progress| {
            svg()
                .path("icons/chevron-right.svg")
                .w(ui_length(size_px))
                .h(ui_length(size_px))
                .flex_none()
                .text_color(rgb(color))
                .with_transformation(Transformation::rotate(radians(progress * FRAC_PI_2)))
                .into_any_element()
        },
    )
}

/// Continuous spinning SVG icon while `active` is true (e.g. refresh / loading / scanning).
pub fn spinning_icon(
    id: impl Into<ElementId>,
    active: bool,
    path: &'static str,
    size_px: f32,
    color: u32,
) -> impl IntoElement {
    SpinningIconElement {
        id: id.into(),
        active,
        path,
        size_px,
        color,
    }
}

struct SpinningState {
    start: Instant,
}

pub struct SpinningIconElement {
    id: ElementId,
    active: bool,
    path: &'static str,
    size_px: f32,
    color: u32,
}

impl IntoElement for SpinningIconElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SpinningIconElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let angle = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut state = state.unwrap_or_else(|| SpinningState {
                start: Instant::now(),
            });
            if !self.active || reduced {
                state.start = Instant::now();
                return (0.0, state);
            }
            let elapsed = state.start.elapsed().as_secs_f32();
            let cycle = (elapsed / DURATION_SPIN.as_secs_f32()) % 1.0;
            window.request_animation_frame();
            (cycle * 2.0 * PI, state)
        });

        let mut icon = svg()
            .path(self.path)
            .w(ui_length(self.size_px))
            .h(ui_length(self.size_px))
            .flex_none()
            .text_color(rgb(self.color))
            .when(angle > 0.0, |el| {
                el.with_transformation(Transformation::rotate(radians(angle)))
            })
            .into_any_element();
        let layout_id = icon.request_layout(window, cx);
        (layout_id, icon)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Breathing status indicator dot with optional soft outer halo when `active` is true.
pub fn pulse_dot(
    id: impl Into<ElementId>,
    color: u32,
    active: bool,
    size_px: f32,
) -> impl IntoElement {
    PulseDotElement {
        id: id.into(),
        color,
        active,
        size_px,
    }
}

struct PulseState {
    start: Instant,
}

pub struct PulseDotElement {
    id: ElementId,
    color: u32,
    active: bool,
    size_px: f32,
}

impl IntoElement for PulseDotElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for PulseDotElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let breath = window.with_element_state(global_id.unwrap(), |state, window| {
            let state = state.unwrap_or_else(|| PulseState {
                start: Instant::now(),
            });
            if !self.active || reduced {
                return (None, state);
            }
            let elapsed = state.start.elapsed().as_secs_f32();
            let cycle = (elapsed / DURATION_PULSE.as_secs_f32()) % 1.0;
            window.request_animation_frame();
            (Some(breathe(cycle)), state)
        });

        let dot_color = rgb(self.color);
        let base_opacity = breath.map(|b| 0.52 + 0.48 * b).unwrap_or(1.0);
        let halo_opacity = breath.map(|b| 0.08 + 0.24 * (1.0 - b)).unwrap_or(0.0);
        let halo_size = self.size_px + breath.map(|b| 2.0 + 4.0 * b).unwrap_or(0.0);

        let mut dot = div()
            .w(ui_length(self.size_px))
            .h(ui_length(self.size_px))
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .when(self.active && !reduced, |container| {
                container.child(
                    div()
                        .absolute()
                        .w(ui_length(halo_size))
                        .h(ui_length(halo_size))
                        .rounded_full()
                        .bg(Hsla::from(dot_color).opacity(halo_opacity)),
                )
            })
            .child(
                div()
                    .w(ui_length(self.size_px))
                    .h(ui_length(self.size_px))
                    .rounded_full()
                    .bg(dot_color)
                    .opacity(base_opacity),
            )
            .into_any_element();

        let layout_id = dot.request_layout(window, cx);
        (layout_id, dot)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Subtle damped ring wiggle on notification icon when `trigger_id` advances.
pub fn attention_icon(
    id: impl Into<ElementId>,
    trigger_id: u64,
    active: bool,
    path: &'static str,
    size_px: f32,
    color: u32,
) -> impl IntoElement {
    AttentionIconElement {
        id: id.into(),
        trigger_id,
        active,
        path,
        size_px,
        color,
    }
}

struct AttentionState {
    last_trigger: u64,
    start: Option<Instant>,
}

pub struct AttentionIconElement {
    id: ElementId,
    trigger_id: u64,
    active: bool,
    path: &'static str,
    size_px: f32,
    color: u32,
}

impl IntoElement for AttentionIconElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for AttentionIconElement {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduced = is_reduced(cx);
        let angle = window.with_element_state(global_id.unwrap(), |state, window| {
            let mut state = state.unwrap_or_else(|| AttentionState {
                last_trigger: self.trigger_id,
                start: None,
            });
            if reduced || !self.active {
                state.last_trigger = self.trigger_id;
                state.start = None;
                return (0.0, state);
            }
            if self.trigger_id != state.last_trigger {
                state.last_trigger = self.trigger_id;
                if self.trigger_id > 0 {
                    state.start = Some(Instant::now());
                }
            }
            let Some(start) = state.start else {
                return (0.0, state);
            };
            let duration = DURATION_SLOW.as_secs_f32();
            let t = (start.elapsed().as_secs_f32() / duration).clamp(0.0, 1.0);
            if t < 1.0 {
                window.request_animation_frame();
                let decay = 1.0 - t;
                let swing = (t * PI * 3.0).sin() * decay * 0.22;
                (swing, state)
            } else {
                state.start = None;
                (0.0, state)
            }
        });

        let mut icon = svg()
            .path(self.path)
            .w(ui_length(self.size_px))
            .h(ui_length(self.size_px))
            .flex_none()
            .text_color(rgb(self.color))
            .when(angle.abs() > 1e-4, |el| {
                el.with_transformation(Transformation::rotate(radians(angle)))
            })
            .into_any_element();
        let layout_id = icon.request_layout(window, cx);
        (layout_id, icon)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SegmentedAxis {
    Horizontal,
    Vertical,
}

/// Container with an animated sliding pill indicator that glides smoothly
/// between variable-sized buttons on selection changes.
pub fn sliding_segmented(
    id: impl Into<ElementId>,
    selected_index: usize,
    axis: SegmentedAxis,
    track_bg: Hsla,
    track_border: Hsla,
    pill_bg: Hsla,
    pill_border: Hsla,
    padding: Pixels,
    gap: Pixels,
    items: Vec<AnyElement>,
) -> SlidingSegmentedElement {
    SlidingSegmentedElement {
        id: id.into(),
        selected_index,
        axis,
        track_bg,
        track_border,
        pill_bg,
        pill_border,
        padding,
        gap,
        items,
    }
}

struct SegmentedState {
    selected_index: usize,
    from_pos: f32,
    from_len: f32,
    to_pos: f32,
    to_len: f32,
    current_pos: f32,
    current_len: f32,
    start: Instant,
    initialized: bool,
}

pub struct SlidingSegmentedElement {
    id: ElementId,
    selected_index: usize,
    axis: SegmentedAxis,
    track_bg: Hsla,
    track_border: Hsla,
    pill_bg: Hsla,
    pill_border: Hsla,
    padding: Pixels,
    gap: Pixels,
    items: Vec<AnyElement>,
}

pub struct SlidingSegmentedLayoutState {
    item_layout_ids: Vec<LayoutId>,
    pill_bounds: Bounds<Pixels>,
}

impl IntoElement for SlidingSegmentedElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SlidingSegmentedElement {
    type RequestLayoutState = SlidingSegmentedLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut item_layout_ids = Vec::with_capacity(self.items.len());
        for item in &mut self.items {
            item_layout_ids.push(item.request_layout(window, cx));
        }

        let mut style = Style::default();
        style.display = Display::Flex;
        style.flex_direction = match self.axis {
            SegmentedAxis::Horizontal => FlexDirection::Row,
            SegmentedAxis::Vertical => FlexDirection::Column,
        };
        style.align_items = Some(match self.axis {
            SegmentedAxis::Horizontal => AlignItems::Center,
            SegmentedAxis::Vertical => AlignItems::Stretch,
        });
        style.padding = Edges::all(self.padding.into());
        style.gap = match self.axis {
            SegmentedAxis::Horizontal => size(self.gap.into(), px(0.).into()),
            SegmentedAxis::Vertical => size(px(0.).into(), self.gap.into()),
        };

        let layout_id = window.request_layout(style, item_layout_ids.iter().copied(), cx);
        (
            layout_id,
            SlidingSegmentedLayoutState {
                item_layout_ids,
                pill_bounds: Bounds::default(),
            },
        )
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let reduced = is_reduced(cx);
        let selected_bounds = state
            .item_layout_ids
            .get(self.selected_index)
            .map(|layout_id| window.layout_bounds(*layout_id));

        if let (Some(global_id), Some(item_bounds)) = (global_id, selected_bounds) {
            let (target_pos, target_len) = match self.axis {
                SegmentedAxis::Horizontal => (
                    f32::from(item_bounds.origin.x - bounds.origin.x),
                    f32::from(item_bounds.size.width),
                ),
                SegmentedAxis::Vertical => (
                    f32::from(item_bounds.origin.y - bounds.origin.y),
                    f32::from(item_bounds.size.height),
                ),
            };

            let (pos, len) =
                window.with_element_state(global_id, |el_state, window| {
                    let mut el_state = el_state.unwrap_or_else(|| SegmentedState {
                        selected_index: self.selected_index,
                        from_pos: target_pos,
                        from_len: target_len,
                        to_pos: target_pos,
                        to_len: target_len,
                        current_pos: target_pos,
                        current_len: target_len,
                        start: Instant::now(),
                        initialized: true,
                    });

                    if !el_state.initialized || reduced {
                        el_state.selected_index = self.selected_index;
                        el_state.from_pos = target_pos;
                        el_state.from_len = target_len;
                        el_state.to_pos = target_pos;
                        el_state.to_len = target_len;
                        el_state.current_pos = target_pos;
                        el_state.current_len = target_len;
                        el_state.initialized = true;
                        return ((target_pos, target_len), el_state);
                    }

                    if el_state.selected_index != self.selected_index {
                        el_state.from_pos = el_state.current_pos;
                        el_state.from_len = el_state.current_len;
                        el_state.to_pos = target_pos;
                        el_state.to_len = target_len;
                        el_state.selected_index = self.selected_index;
                        el_state.start = Instant::now();
                        window.request_animation_frame();
                        return ((el_state.from_pos, el_state.from_len), el_state);
                    }

                    if (el_state.to_pos - target_pos).abs() > 0.5
                        || (el_state.to_len - target_len).abs() > 0.5
                    {
                        el_state.to_pos = target_pos;
                        el_state.to_len = target_len;
                    }

                    let raw_t = (el_state.start.elapsed().as_secs_f32()
                        / DURATION_FAST.as_secs_f32())
                    .clamp(0.0, 1.0);
                    let eased = ease_out_cubic(raw_t);
                    let pos = lerp(el_state.from_pos, el_state.to_pos, eased);
                    let len = lerp(el_state.from_len, el_state.to_len, eased);
                    el_state.current_pos = pos;
                    el_state.current_len = len;

                    if raw_t < 1.0
                        && ((el_state.to_pos - el_state.from_pos).abs() > 0.25
                            || (el_state.to_len - el_state.from_len).abs() > 0.25)
                    {
                        window.request_animation_frame();
                    }

                    ((pos, len), el_state)
                });

            state.pill_bounds = match self.axis {
                SegmentedAxis::Horizontal => Bounds::new(
                    point(bounds.origin.x + px(pos), item_bounds.origin.y),
                    size(px(len), item_bounds.size.height),
                ),
                SegmentedAxis::Vertical => Bounds::new(
                    point(item_bounds.origin.x, bounds.origin.y + px(pos)),
                    size(item_bounds.size.width, px(len)),
                ),
            };
        }

        for item in &mut self.items {
            item.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let track_radius = match self.axis {
            SegmentedAxis::Horizontal => px(6.),
            SegmentedAxis::Vertical => px(0.),
        };
        if self.track_bg.a > 0.0 || self.track_border.a > 0.0 {
            window.paint_quad(quad(
                bounds,
                Corners::all(track_radius),
                self.track_bg,
                Edges::all(px(1.)),
                self.track_border,
                BorderStyle::Solid,
            ));
        }

        if state.pill_bounds.size.width > px(0.) && state.pill_bounds.size.height > px(0.) {
            let pill_radius = match self.axis {
                SegmentedAxis::Horizontal => px(4.),
                SegmentedAxis::Vertical => px(6.),
            };
            let pill_border_width = if self.pill_border.a > 0.0 {
                px(1.)
            } else {
                px(0.)
            };
            window.paint_quad(quad(
                state.pill_bounds,
                Corners::all(pill_radius),
                self.pill_bg,
                Edges::all(pill_border_width),
                self.pill_border,
                BorderStyle::Solid,
            ));
        }

        for item in &mut self.items {
            item.paint(window, cx);
        }
    }
}

/// Convert radians-free helper for degrees if needed.
#[allow(dead_code)]
pub fn deg_to_rad(degrees: f32) -> Radians {
    radians(degrees * PI / 180.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_stay_within_unit_interval_and_hit_endpoints() {
        let easings: [fn(f32) -> f32; 6] = [
            linear,
            ease_out_cubic,
            ease_out_quart,
            ease_in_cubic,
            ease_in_out_cubic,
            breathe,
        ];
        for easing in easings {
            assert!((easing(0.0) - 0.0).abs() < 1e-5);
            for step in 0..=100 {
                let t = step as f32 / 100.0;
                let value = easing(t);
                assert!(
                    (0.0..=1.0).contains(&value),
                    "easing out of bounds at {t}: {value}"
                );
            }
        }
        assert!((linear(1.0) - 1.0).abs() < 1e-5);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-5);
        assert!((ease_out_quart(1.0) - 1.0).abs() < 1e-5);
        assert!((ease_in_cubic(1.0) - 1.0).abs() < 1e-5);
        assert!((ease_in_out_cubic(1.0) - 1.0).abs() < 1e-5);
        assert!((breathe(0.5) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn lerp_and_color_blend_are_monotonic() {
        assert!((lerp(10.0, 30.0, 0.25) - 15.0).abs() < 1e-5);
        assert!((lerp(10.0, 30.0, 1.5) - 30.0).abs() < 1e-5);

        let start = Hsla::from(rgb(0x1e1f22));
        let end = Hsla::from(rgb(0x3574f0));
        let mid = lerp_color(start, end, 0.5);
        let mid_rgba = Rgba::from(mid);
        let start_rgba = Rgba::from(start);
        let end_rgba = Rgba::from(end);
        assert!((mid_rgba.r - (start_rgba.r + end_rgba.r) * 0.5).abs() < 1e-3);
        assert!((mid_rgba.g - (start_rgba.g + end_rgba.g) * 0.5).abs() < 1e-3);
        assert!((mid_rgba.b - (start_rgba.b + end_rgba.b) * 0.5).abs() < 1e-3);
    }
}
