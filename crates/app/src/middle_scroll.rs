//! Middle scrolling stays anchored to this window, even outside its bounds.
use super::AppWindow;
use slint::{
    winit_030::{
        winit::{
            event::{ElementState, MouseButton, WindowEvent},
            keyboard::{Key, NamedKey},
        },
        EventResult, WinitWindowAccessor,
    },
    ComponentHandle, LogicalPosition, Timer, TimerMode,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const DEAD_ZONE: f32 = 5.;
const TAP: Duration = Duration::from_millis(260);
const MAX_SPEED: f32 = 12_000.; // logical pixels per second

// Fine control near the anchor, then accelerate into page-sized jumps per second.
// Use logical coordinates so the same offset feels consistent at different scales.
fn velocity(offset: f32) -> f32 {
    let d = (offset.abs() - DEAD_ZONE).max(0.);
    offset.signum() * (d * (12. + 0.43 * d)).min(MAX_SPEED)
}

#[derive(Clone, Copy)]
enum Mode {
    Pressed(Instant),
    Held,
    Latched,
}

#[derive(Clone, Copy)]
struct Gesture {
    anchor: LogicalPosition,
    y: f32,
    mode: Mode,
    last_tick: Instant,
}

impl Gesture {
    fn new(anchor: LogicalPosition, now: Instant) -> Self {
        Self {
            anchor,
            y: anchor.y,
            mode: Mode::Pressed(now),
            last_tick: now,
        }
    }
    fn moved(&mut self, y: f32) {
        self.y = y;
        // Once the pointer has left the neutral zone this is a hold, even if it
        // returns to the origin before the button is released.
        if matches!(self.mode, Mode::Pressed(_)) && (self.anchor.y - y).abs() > DEAD_ZONE {
            self.mode = Mode::Held;
        }
    }
    fn outside(&mut self, sample: Option<(i32, bool)>, scale: f32) -> bool {
        let Some((y, down)) = sample else {
            return false;
        };
        // A hold ends on release, a latched gesture ends on the next press.
        if down == matches!(self.mode, Mode::Latched) || !scale.is_finite() || scale <= 0. {
            return false;
        }
        self.moved(y as f32 / scale);
        true
    }
    fn release(self, now: Instant) -> Option<Self> {
        match self.mode {
            Mode::Pressed(start) if now.duration_since(start) < TAP => Some(Self {
                mode: Mode::Latched,
                last_tick: now,
                ..self
            }),
            _ => None,
        }
    }
    fn tick(&mut self, now: Instant) -> f32 {
        // Both modes use a fixed origin. A stationary cursor away from that
        // origin must keep scrolling without any further CursorMoved events.
        let previous = self.last_tick;
        self.last_tick = now;
        let distance = self.anchor.y - self.y;
        // A delayed frame must not produce a large jump, e.g. after a modal dialog.
        let seconds = now.duration_since(previous).as_secs_f32().min(0.05);
        velocity(distance) * seconds
    }
}

#[derive(PartialEq, Clone, Copy)]
struct View(i32, i32, bool, bool);
impl View {
    fn current(ui: &AppWindow) -> Self {
        Self(
            ui.get_active_nav(),
            ui.get_settings_tab(),
            ui.get_drawer_open(),
            ui.get_editor_open(),
        )
    }
}

fn scroll(window: &slint::Window, position: LogicalPosition, delta_y: f32) {
    if delta_y != 0. {
        let _ = window.dispatch_event_with_result(slint::platform::WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y,
        });
    }
}

#[derive(Default)]
pub(super) struct Middle {
    cursor: Cell<Option<LogicalPosition>>,
    current: Cell<Option<(Gesture, View)>>,
    timer: Timer,
}
impl Middle {
    #[cfg(test)]
    pub(super) fn timer_running(&self) -> bool {
        self.timer.running()
    }
    fn stop(&self, ui: &AppWindow) {
        self.current.set(None);
        self.timer.stop();
        ui.set_middle_active(false);
    }
    pub(super) fn press(self: &Rc<Self>, ui: &AppWindow, now: Instant) {
        if self.current.get().is_some() {
            self.stop(ui);
            return;
        }
        let Some(pos) = self.cursor.get() else { return };
        if pos.y < ui.global::<super::Theme>().get_title_height() || ui.get_sort_menu_open() {
            return;
        }
        self.current
            .set(Some((Gesture::new(pos, now), View::current(ui))));
        ui.set_middle_x(pos.x);
        ui.set_middle_y(pos.y);
        ui.set_middle_active(true);
        let weak = ui.as_weak();
        let state = Rc::downgrade(self);
        self.timer
            .start(TimerMode::Repeated, Duration::from_millis(16), move || {
                if let (Some(ui), Some(state)) = (weak.upgrade(), state.upgrade()) {
                    state.tick(&ui, Instant::now());
                }
            });
    }
    pub(super) fn moved(&self, ui: &AppWindow, pos: LogicalPosition) {
        // Captured moves can follow CursorLeft with out-of-bounds coordinates.
        let window = ui.window();
        let size = window.size().to_logical(window.scale_factor());
        let inside = pos.x >= 0. && pos.y >= 0. && pos.x < size.width && pos.y < size.height;
        self.cursor.set(inside.then_some(pos));
        if let Some((mut gesture, view)) = self.current.get() {
            if view != View::current(ui) {
                self.stop(ui);
                return;
            }
            gesture.moved(pos.y);
            self.current.set(Some((gesture, view)));
        }
    }
    pub(super) fn release(&self, ui: &AppWindow, now: Instant) {
        let Some((g, view)) = self.current.get() else {
            return;
        };
        let Some(auto) = g.release(now).filter(|_| self.cursor.get().is_some()) else {
            self.stop(ui);
            return;
        };
        self.current.set(Some((auto, view)));
    }
    pub(super) fn tick(&self, ui: &AppWindow, now: Instant) {
        self.tick_with_pointer(ui, now, frcm_win_backend::work_area::middle_scroll_pointer);
    }
    pub(super) fn tick_with_pointer(
        &self,
        ui: &AppWindow,
        now: Instant,
        sample: impl FnOnce() -> Option<(i32, bool)>,
    ) {
        let Some((mut gesture, view)) = self.current.get() else {
            return;
        };
        if view != View::current(ui) || !ui.window().is_visible() || ui.get_sort_menu_open() {
            self.stop(ui);
            return;
        }
        // A released middle button no longer gets captured movement. Sample only
        // while the gesture is active and winit lacks an in-window cursor.
        if self.cursor.get().is_none() && !gesture.outside(sample(), ui.window().scale_factor()) {
            self.stop(ui);
            return;
        }
        let delta = gesture.tick(now);
        self.current.set(Some((gesture, view)));
        scroll(ui.window(), gesture.anchor, delta);
    }
    pub(super) fn handle(self: &Rc<Self>, ui: &AppWindow, event: &WindowEvent) -> EventResult {
        use WindowEvent::*;
        match event {
            CursorMoved { position, .. } => {
                let pos = position.to_logical::<f32>(ui.window().scale_factor() as f64);
                self.moved(ui, LogicalPosition::new(pos.x, pos.y));
            }
            MouseInput {
                button: MouseButton::Middle,
                state,
                ..
            } => {
                match state {
                    ElementState::Pressed => self.press(ui, Instant::now()),
                    ElementState::Released => self.release(ui, Instant::now()),
                }
                return EventResult::PreventDefault;
            }
            CursorLeft { .. } => self.cursor.set(None),
            Focused(false)
            | CloseRequested
            | Occluded(true)
            | Destroyed
            | Resized(_)
            | ScaleFactorChanged { .. } => {
                self.cursor.set(None);
                self.stop(ui);
            }
            MouseWheel { .. }
            | MouseInput {
                state: ElementState::Pressed,
                ..
            } => self.stop(ui),
            KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && self.current.get().is_some() =>
            {
                self.stop(ui);
                if event.logical_key == Key::Named(NamedKey::Escape) {
                    return EventResult::PreventDefault;
                }
            }
            _ => {}
        }
        EventResult::Propagate
    }
}

pub(super) fn bind(ui: &AppWindow) {
    let state = Rc::new(Middle::default());
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        weak.upgrade()
            .map_or(EventResult::Propagate, |ui| state.handle(&ui, event))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_scrolls_continuously_at_a_fixed_offset_and_stops_on_release() {
        let now = Instant::now();
        let mut gesture = Gesture::new(LogicalPosition::new(210., 80.), now);
        let frame = Duration::from_millis(16);
        gesture.moved(84.);
        assert_eq!(gesture.tick(now + frame), 0.);
        gesture.moved(90.);
        let slow = gesture.tick(now + frame * 2);
        assert!(slow < 0.);
        assert_eq!(gesture.tick(now + frame * 3), slow);
        gesture.moved(120.);
        let fast = gesture.tick(now + frame * 4);
        assert!(fast < slow);
        gesture.moved(40.);
        assert_eq!(gesture.tick(now + frame * 5), -fast);
        gesture.moved(80.);
        assert_eq!(gesture.tick(now + frame * 6), 0.);
        assert!(gesture.release(now + frame * 7).is_none());
        assert!(Gesture::new(gesture.anchor, now)
            .release(now + TAP)
            .is_none());
    }

    #[test]
    fn hold_and_tap_share_speed_even_at_different_frame_rates() {
        let now = Instant::now();
        let mut held = Gesture::new(LogicalPosition::new(60., 200.), now);
        let mut tapped = held.release(now).unwrap();
        held.moved(225.);
        tapped.moved(225.);
        let a = held.tick(now + Duration::from_millis(32));
        let b = tapped.tick(now + Duration::from_millis(16))
            + tapped.tick(now + Duration::from_millis(32));
        assert!(a < 0.);
        assert_eq!(a, b);
        assert!(held.release(now + Duration::from_millis(40)).is_none());
    }

    #[test]
    fn outside_uses_unclamped_client_coordinates_and_the_same_logical_speed() {
        let now = Instant::now();
        let mut held = Gesture::new(LogicalPosition::new(50., 60.), now);
        let mut latched = held.release(now).unwrap();
        let frame = Duration::from_millis(16);
        assert!(held.outside(Some((-60, true)), 1.5));
        assert!(latched.outside(Some((-80, false)), 2.));
        let up = held.tick(now + frame);
        assert!(up > 0.);
        assert_eq!(latched.tick(now + frame), up);
        assert!(held.outside(Some((240, true)), 1.5));
        assert_eq!(held.tick(now + frame * 2), -up);
        assert!(!held.outside(Some((240, false)), 1.5));
        assert!(!latched.outside(Some((-80, true)), 2.));
        assert!(!latched.outside(None, 1.));
    }

    #[test]
    fn velocity_accelerates_on_long_lists_but_preserves_fine_control() {
        assert_eq!(velocity(5.), 0.);
        assert!((60.0..80.0).contains(&velocity(10.)));
        assert!((1350.0..1450.0).contains(&velocity(50.)));
        assert!((4900.0..5100.0).contains(&velocity(100.)));
        assert!(velocity(150.) > 10_000.);
        for px in 1..=300 {
            let d = px as f32;
            assert!(velocity(d) >= velocity(d - 1.));
            assert_eq!(velocity(d), -velocity(-d));
            assert!(velocity(d) <= MAX_SPEED);
        }
    }
    #[test]
    fn tap_scroll_has_a_neutral_zone_direction_and_speed_limit() {
        let mut now = Instant::now();
        let mut gesture = Gesture::new(LogicalPosition::new(50., 200.), now)
            .release(now)
            .unwrap();
        for (y, sign) in [(205., 0.), (100., 1.), (285., -1.), (200., 0.)] {
            now += Duration::from_millis(16);
            gesture.moved(y);
            let delta = gesture.tick(now);
            if sign == 0. {
                assert_eq!(delta, 0.)
            } else {
                assert_eq!(delta.signum(), sign)
            }
        }
        gesture.moved(1400.);
        assert_eq!(gesture.tick(now + Duration::from_secs(1)), -600.);
    }
}
