use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const POLL_ACTIVE: Duration = Duration::from_millis(8);
pub const POLL_IDLE: Duration = Duration::from_millis(250);
pub const REPEAT_INITIAL_DELAY: Duration = Duration::from_millis(320);
pub const REPEAT_INTERVAL: Duration = Duration::from_millis(105);

pub const STICK_ENTER_THRESHOLD: f32 = 0.50;
pub const STICK_EXIT_THRESHOLD: f32 = 0.32;
pub const RIGHT_STICK_DEADZONE: f32 = 0.28;
pub const TRIGGER_THRESHOLD: f32 = 0.55;
pub const RIGHT_STICK_SCROLL_SCALE: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavDirection {
    Up,
    Down,
    Left,
    Right,
}

impl NavDirection {
    const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Left, Self::Right];

    const fn index(self) -> usize {
        match self {
            Self::Up => 0,
            Self::Down => 1,
            Self::Left => 2,
            Self::Right => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadButton {
    South,
    East,
    West,
    North,
    LeftBumper,
    RightBumper,
    LeftTrigger,
    RightTrigger,
    Select,
    Start,
    LeftStick,
    RightStick,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GamepadEvent {
    Connected { id: usize, name: String },
    Disconnected { id: usize },
    Nav { dir: NavDirection, repeated: bool },
    Action { button: GamepadButton },
    Scroll { delta_y: f32 },
}

#[derive(Debug, Default)]
struct PadState {
    dpad_held: [bool; 4],
    dpad_suppressed: [bool; 4],
    raw_left_x: f32,
    raw_left_y: f32,
    stick_x_dir: Option<NavDirection>,
    stick_y_dir: Option<NavDirection>,
    stick_x_suppressed: bool,
    stick_y_suppressed: bool,
    raw_right_y: f32,
    right_scroll_suppressed: bool,
    buttons_held: HashSet<GamepadButton>,
    buttons_suppressed: HashSet<GamepadButton>,
    repeat_dir: Option<NavDirection>,
    repeat_next_at: Option<Instant>,
    repeat_started: bool,
}

impl PadState {
    fn is_dir_active(&self, dir: NavDirection) -> bool {
        let dpad = self.dpad_held[dir.index()] && !self.dpad_suppressed[dir.index()];
        let stick = self.stick_x_dir == Some(dir) || self.stick_y_dir == Some(dir);
        dpad || stick
    }

    fn first_active_dir(&self) -> Option<NavDirection> {
        NavDirection::ALL
            .into_iter()
            .find(|&dir| self.is_dir_active(dir))
    }

    fn start_repeat(&mut self, dir: NavDirection, now: Instant) {
        self.repeat_dir = Some(dir);
        self.repeat_next_at = Some(now + REPEAT_INITIAL_DELAY);
        self.repeat_started = false;
    }

    fn sync_repeat_after_release(&mut self, now: Instant) {
        if let Some(active) = self.repeat_dir
            && self.is_dir_active(active)
        {
            return;
        }
        if let Some(fallback) = self.first_active_dir() {
            self.start_repeat(fallback, now);
        } else {
            self.repeat_dir = None;
            self.repeat_next_at = None;
            self.repeat_started = false;
        }
    }

    fn suppress_all_held(&mut self) {
        self.repeat_dir = None;
        self.repeat_next_at = None;
        self.repeat_started = false;
        self.stick_x_dir = None;
        self.stick_y_dir = None;
        self.dpad_suppressed = self.dpad_held;
        self.buttons_suppressed = self.buttons_held.clone();
        self.stick_x_suppressed = self.raw_left_x.abs() > STICK_EXIT_THRESHOLD;
        self.stick_y_suppressed = self.raw_left_y.abs() > STICK_EXIT_THRESHOLD;
        self.right_scroll_suppressed = self.raw_right_y.abs() > RIGHT_STICK_DEADZONE;
    }
}

/// Pure deterministic multi-gamepad state machine with left-stick hysteresis (`0.50`/`0.32`),
/// right-stick deadzone scroll (`0.28`), edge-triggered triggers (`0.55`), repeat (`320`/`105ms`),
/// and a foreground release gate.
#[derive(Debug)]
pub struct GamepadStateMachine {
    focused: bool,
    pads: HashMap<usize, PadState>,
}

impl Default for GamepadStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl GamepadStateMachine {
    pub fn new() -> Self {
        Self {
            focused: true,
            pads: HashMap::new(),
        }
    }

    pub fn is_window_focused(&self) -> bool {
        self.focused
    }

    pub fn has_connected_pads(&self) -> bool {
        !self.pads.is_empty()
    }

    pub fn recommended_poll_interval(&self) -> Duration {
        if self.focused && self.has_connected_pads() {
            POLL_ACTIVE
        } else {
            POLL_IDLE
        }
    }

    /// Drops active repeats/held states on blur and suppresses still-held physical inputs
    /// on refocus until physically released (`<= 0.32` / button up).
    pub fn set_window_focused(&mut self, focused: bool) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        for pad in self.pads.values_mut() {
            pad.suppress_all_held();
        }
    }

    pub fn on_connected(&mut self, id: usize, name: impl Into<String>) -> GamepadEvent {
        self.pads.entry(id).or_default();
        GamepadEvent::Connected {
            id,
            name: name.into(),
        }
    }

    pub fn on_disconnected(&mut self, id: usize) -> GamepadEvent {
        self.pads.remove(&id);
        GamepadEvent::Disconnected { id }
    }

    pub fn on_button(
        &mut self,
        id: usize,
        button: GamepadButton,
        pressed: bool,
    ) -> Vec<GamepadEvent> {
        let pad = self.pads.entry(id).or_default();
        let mut events = Vec::new();
        if pressed {
            let newly_pressed = pad.buttons_held.insert(button);
            if !self.focused {
                pad.buttons_suppressed.insert(button);
            } else if newly_pressed && !pad.buttons_suppressed.contains(&button) {
                events.push(GamepadEvent::Action { button });
            }
        } else {
            pad.buttons_held.remove(&button);
            pad.buttons_suppressed.remove(&button);
        }
        events
    }

    pub fn on_trigger(&mut self, id: usize, is_right: bool, value: f32) -> Vec<GamepadEvent> {
        let button = if is_right {
            GamepadButton::RightTrigger
        } else {
            GamepadButton::LeftTrigger
        };
        self.on_button(id, button, value >= TRIGGER_THRESHOLD)
    }

    pub fn on_dpad(
        &mut self,
        id: usize,
        dir: NavDirection,
        pressed: bool,
        now: Instant,
    ) -> Vec<GamepadEvent> {
        let pad = self.pads.entry(id).or_default();
        let idx = dir.index();
        let mut events = Vec::new();

        if pressed {
            let was_held = pad.dpad_held[idx];
            pad.dpad_held[idx] = true;
            if !self.focused {
                pad.dpad_suppressed[idx] = true;
            } else if !was_held && !pad.dpad_suppressed[idx] {
                pad.start_repeat(dir, now);
                events.push(GamepadEvent::Nav {
                    dir,
                    repeated: false,
                });
            }
        } else {
            pad.dpad_held[idx] = false;
            pad.dpad_suppressed[idx] = false;
            pad.sync_repeat_after_release(now);
        }

        events
    }

    /// Updates left-stick axes (`+x` = Right, `+y` = Up in standard `gilrs` coordinates).
    pub fn on_left_stick(
        &mut self,
        id: usize,
        x: f32,
        y: f32,
        now: Instant,
    ) -> Vec<GamepadEvent> {
        let pad = self.pads.entry(id).or_default();
        pad.raw_left_x = x;
        pad.raw_left_y = y;
        let mut events = Vec::new();

        update_stick_axis(
            x,
            NavDirection::Right,
            NavDirection::Left,
            self.focused,
            &mut pad.stick_x_dir,
            &mut pad.stick_x_suppressed,
            &mut events,
        );
        update_stick_axis(
            y,
            NavDirection::Up,
            NavDirection::Down,
            self.focused,
            &mut pad.stick_y_dir,
            &mut pad.stick_y_suppressed,
            &mut events,
        );

        if let Some(GamepadEvent::Nav { dir, .. }) = events.last() {
            pad.start_repeat(*dir, now);
        } else if self.focused {
            pad.sync_repeat_after_release(now);
        }

        events
    }

    /// Updates right-stick Y (`+y` = Up, `-y` = Down). Scroll events are emitted in [`Self::tick`].
    pub fn on_right_stick_y(&mut self, id: usize, y: f32) {
        let pad = self.pads.entry(id).or_default();
        pad.raw_right_y = y;
        if y.abs() <= RIGHT_STICK_DEADZONE {
            pad.right_scroll_suppressed = false;
        } else if !self.focused {
            pad.right_scroll_suppressed = true;
        }
    }

    /// Advances key-repeat timers and emits continuous right-stick scroll deltas while focused.
    pub fn tick(&mut self, now: Instant) -> Vec<GamepadEvent> {
        if !self.focused {
            return Vec::new();
        }
        let mut events = Vec::new();
        for pad in self.pads.values_mut() {
            if let (Some(dir), Some(next_at)) = (pad.repeat_dir, pad.repeat_next_at)
                && now >= next_at
                && pad.is_dir_active(dir)
            {
                events.push(GamepadEvent::Nav {
                    dir,
                    repeated: true,
                });
                pad.repeat_started = true;
                pad.repeat_next_at = Some(now + REPEAT_INTERVAL);
            }

            let ry = pad.raw_right_y;
            if !pad.right_scroll_suppressed && ry.abs() > RIGHT_STICK_DEADZONE {
                let normalized = (ry.abs() - RIGHT_STICK_DEADZONE) / (1.0 - RIGHT_STICK_DEADZONE);
                // Invert Y: pushing stick down (negative ry) scrolls down (positive delta_y).
                let delta_y = -ry.signum() * normalized.min(1.0) * RIGHT_STICK_SCROLL_SCALE;
                events.push(GamepadEvent::Scroll { delta_y });
            }
        }
        events
    }
}

fn update_stick_axis(
    value: f32,
    pos_dir: NavDirection,
    neg_dir: NavDirection,
    focused: bool,
    latched: &mut Option<NavDirection>,
    suppressed: &mut bool,
    events: &mut Vec<GamepadEvent>,
) {
    let mag = value.abs();
    if *suppressed {
        if mag <= STICK_EXIT_THRESHOLD {
            *suppressed = false;
        }
        return;
    }

    if !focused {
        if mag > STICK_EXIT_THRESHOLD {
            *suppressed = true;
        }
        *latched = None;
        return;
    }

    match *latched {
        None => {
            if mag >= STICK_ENTER_THRESHOLD {
                let dir = if value > 0.0 { pos_dir } else { neg_dir };
                *latched = Some(dir);
                events.push(GamepadEvent::Nav {
                    dir,
                    repeated: false,
                });
            }
        }
        Some(current) => {
            if mag <= STICK_EXIT_THRESHOLD {
                *latched = None;
            } else if mag >= STICK_ENTER_THRESHOLD {
                let next_dir = if value > 0.0 { pos_dir } else { neg_dir };
                if next_dir != current {
                    *latched = Some(next_dir);
                    events.push(GamepadEvent::Nav {
                        dir: next_dir,
                        repeated: false,
                    });
                }
            }
        }
    }
}

fn map_gilrs_button(btn: gilrs::Button) -> Option<GamepadButton> {
    use gilrs::Button;
    match btn {
        Button::South => Some(GamepadButton::South),
        Button::East => Some(GamepadButton::East),
        Button::West => Some(GamepadButton::West),
        Button::North => Some(GamepadButton::North),
        Button::LeftTrigger => Some(GamepadButton::LeftBumper),
        Button::RightTrigger => Some(GamepadButton::RightBumper),
        Button::Select => Some(GamepadButton::Select),
        Button::Start => Some(GamepadButton::Start),
        Button::LeftThumb => Some(GamepadButton::LeftStick),
        Button::RightThumb => Some(GamepadButton::RightStick),
        _ => None,
    }
}

fn map_gilrs_dpad(btn: gilrs::Button) -> Option<NavDirection> {
    use gilrs::Button;
    match btn {
        Button::DPadUp => Some(NavDirection::Up),
        Button::DPadDown => Some(NavDirection::Down),
        Button::DPadLeft => Some(NavDirection::Left),
        Button::DPadRight => Some(NavDirection::Right),
        _ => None,
    }
}

/// Dedicated background polling thread wrapping `gilrs`. Gracefully becomes a no-op
/// if `gilrs::Gilrs::new()` fails (e.g., headless CI without HID/XInput).
pub struct GamepadPoller {
    running: Arc<AtomicBool>,
    focused: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl GamepadPoller {
    pub fn start<F>(on_event: F) -> Self
    where
        F: Fn(GamepadEvent) + Send + 'static,
    {
        let running = Arc::new(AtomicBool::new(true));
        let focused = Arc::new(AtomicBool::new(true));
        let enabled = Arc::new(AtomicBool::new(true));

        let r = Arc::clone(&running);
        let f = Arc::clone(&focused);
        let e = Arc::clone(&enabled);

        let worker = thread::Builder::new()
            .name("nuvio-gamepad".into())
            .spawn(move || {
                let mut gilrs = match gilrs::Gilrs::new() {
                    Ok(g) => g,
                    Err(err) => {
                        tracing::info!(%err, "gamepad backend unavailable; continuing without controller");
                        return;
                    }
                };

                let mut sm = GamepadStateMachine::new();
                for (id, pad) in gilrs.gamepads() {
                    if pad.is_connected() {
                        on_event(sm.on_connected(usize::from(id), pad.name()));
                    }
                }

                let mut stick_axes: HashMap<usize, (f32, f32)> = HashMap::new();

                while r.load(Ordering::Acquire) {
                    let is_enabled = e.load(Ordering::Acquire);
                    let is_focused = f.load(Ordering::Acquire) && is_enabled;
                    sm.set_window_focused(is_focused);

                    let now = Instant::now();
                    while let Some(ev) = gilrs.next_event() {
                        let id = usize::from(ev.id);
                        match ev.event {
                            gilrs::EventType::Connected => {
                                let name = gilrs.gamepad(ev.id).name().to_string();
                                on_event(sm.on_connected(id, name));
                            }
                            gilrs::EventType::Disconnected => {
                                stick_axes.remove(&id);
                                on_event(sm.on_disconnected(id));
                            }
                            gilrs::EventType::ButtonPressed(btn, _) => {
                                if let Some(dir) = map_gilrs_dpad(btn) {
                                    for out in sm.on_dpad(id, dir, true, now) {
                                        on_event(out);
                                    }
                                } else if let Some(mapped) = map_gilrs_button(btn) {
                                    for out in sm.on_button(id, mapped, true) {
                                        on_event(out);
                                    }
                                }
                            }
                            gilrs::EventType::ButtonReleased(btn, _) => {
                                if let Some(dir) = map_gilrs_dpad(btn) {
                                    for out in sm.on_dpad(id, dir, false, now) {
                                        on_event(out);
                                    }
                                } else if let Some(mapped) = map_gilrs_button(btn) {
                                    for out in sm.on_button(id, mapped, false) {
                                        on_event(out);
                                    }
                                }
                            }
                            gilrs::EventType::ButtonChanged(btn, value, _) => {
                                match btn {
                                    gilrs::Button::LeftTrigger2 => {
                                        for out in sm.on_trigger(id, false, value) {
                                            on_event(out);
                                        }
                                    }
                                    gilrs::Button::RightTrigger2 => {
                                        for out in sm.on_trigger(id, true, value) {
                                            on_event(out);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            gilrs::EventType::AxisChanged(axis, value, _) => {
                                match axis {
                                    gilrs::Axis::LeftStickX => {
                                        let entry = stick_axes.entry(id).or_default();
                                        entry.0 = value;
                                        for out in sm.on_left_stick(id, entry.0, entry.1, now) {
                                            on_event(out);
                                        }
                                    }
                                    gilrs::Axis::LeftStickY => {
                                        let entry = stick_axes.entry(id).or_default();
                                        entry.1 = value;
                                        for out in sm.on_left_stick(id, entry.0, entry.1, now) {
                                            on_event(out);
                                        }
                                    }
                                    gilrs::Axis::RightStickY => sm.on_right_stick_y(id, value),
                                    gilrs::Axis::DPadX => {
                                        for out in sm.on_dpad(id, NavDirection::Left, value < -0.5, now) {
                                            on_event(out);
                                        }
                                        for out in sm.on_dpad(id, NavDirection::Right, value > 0.5, now) {
                                            on_event(out);
                                        }
                                    }
                                    gilrs::Axis::DPadY => {
                                        for out in sm.on_dpad(id, NavDirection::Up, value > 0.5, now) {
                                            on_event(out);
                                        }
                                        for out in sm.on_dpad(id, NavDirection::Down, value < -0.5, now) {
                                            on_event(out);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }

                    for out in sm.tick(now) {
                        on_event(out);
                    }

                    let sleep_for = if is_enabled {
                        sm.recommended_poll_interval()
                    } else {
                        POLL_IDLE
                    };
                    thread::sleep(sleep_for);
                }
            })
            .ok();

        Self {
            running,
            focused,
            enabled,
            worker,
        }
    }

    pub fn set_window_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for GamepadPoller {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_stick_hysteresis_enter_50_exit_32() {
        let t0 = Instant::now();
        let mut sm = GamepadStateMachine::new();
        sm.on_connected(1, "Pad");

        assert!(sm.on_left_stick(1, 0.49, 0.0, t0).is_empty());
        assert_eq!(
            sm.on_left_stick(1, 0.50, 0.0, t0),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Right,
                repeated: false
            }]
        );
        // Stays latched above 0.32 -> no re-fire
        assert!(sm.on_left_stick(1, 0.33, 0.0, t0).is_empty());
        assert!(sm.on_left_stick(1, 0.60, 0.0, t0).is_empty());
        // Exits latch at <= 0.32
        assert!(sm.on_left_stick(1, 0.32, 0.0, t0).is_empty());
        // Can re-enter at >= 0.50
        assert_eq!(
            sm.on_left_stick(1, 0.51, 0.0, t0),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Right,
                repeated: false
            }]
        );
    }

    #[test]
    fn repeat_cadence_320ms_initial_then_105ms() {
        let t0 = Instant::now();
        let mut sm = GamepadStateMachine::new();
        sm.on_connected(0, "Pad");

        assert_eq!(
            sm.on_dpad(0, NavDirection::Down, true, t0),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Down,
                repeated: false
            }]
        );
        assert!(sm.tick(t0 + Duration::from_millis(319)).is_empty());
        assert_eq!(
            sm.tick(t0 + Duration::from_millis(320)),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Down,
                repeated: true
            }]
        );
        assert!(sm.tick(t0 + Duration::from_millis(424)).is_empty());
        assert_eq!(
            sm.tick(t0 + Duration::from_millis(425)),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Down,
                repeated: true
            }]
        );
        assert!(sm.on_dpad(0, NavDirection::Down, false, t0 + Duration::from_millis(430)).is_empty());
        assert!(sm.tick(t0 + Duration::from_millis(600)).is_empty());
    }

    #[test]
    fn triggers_are_edge_triggered_at_55() {
        let mut sm = GamepadStateMachine::new();
        assert!(sm.on_trigger(0, false, 0.54).is_empty());
        assert_eq!(
            sm.on_trigger(0, false, 0.55),
            vec![GamepadEvent::Action {
                button: GamepadButton::LeftTrigger
            }]
        );
        assert!(sm.on_trigger(0, false, 0.99).is_empty());
        assert!(sm.on_trigger(0, false, 0.40).is_empty());
        assert_eq!(
            sm.on_trigger(0, true, 0.70),
            vec![GamepadEvent::Action {
                button: GamepadButton::RightTrigger
            }]
        );
        assert_eq!(
            sm.on_trigger(0, false, 0.60),
            vec![GamepadEvent::Action {
                button: GamepadButton::LeftTrigger
            }]
        );
    }

    #[test]
    fn foreground_release_gate_suppresses_held_inputs_until_released() {
        let t0 = Instant::now();
        let mut sm = GamepadStateMachine::new();
        sm.on_connected(0, "Pad");

        assert_eq!(
            sm.on_button(0, GamepadButton::South, true),
            vec![GamepadEvent::Action {
                button: GamepadButton::South
            }]
        );
        assert_eq!(
            sm.on_left_stick(0, 0.85, 0.0, t0),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Right,
                repeated: false
            }]
        );
        sm.on_right_stick_y(0, -0.8);
        assert!(!sm.tick(t0 + Duration::from_millis(10)).is_empty());

        // Blur drops repeats and scroll.
        sm.set_window_focused(false);
        assert_eq!(sm.recommended_poll_interval(), POLL_IDLE);
        assert!(sm.tick(t0 + Duration::from_millis(500)).is_empty());

        // Refocus while still physically held suppresses until release.
        sm.set_window_focused(true);
        assert_eq!(sm.recommended_poll_interval(), POLL_ACTIVE);
        assert!(sm.on_button(0, GamepadButton::South, true).is_empty());
        assert!(sm.on_left_stick(0, 0.40, 0.0, t0 + Duration::from_millis(510)).is_empty());
        assert!(sm.on_left_stick(0, 0.90, 0.0, t0 + Duration::from_millis(520)).is_empty());
        assert!(sm.tick(t0 + Duration::from_millis(1000)).is_empty());

        // Release clears gate for each input independently.
        assert!(sm.on_button(0, GamepadButton::South, false).is_empty());
        assert_eq!(
            sm.on_button(0, GamepadButton::South, true),
            vec![GamepadEvent::Action {
                button: GamepadButton::South
            }]
        );

        assert!(sm.on_left_stick(0, 0.30, 0.0, t0 + Duration::from_millis(1010)).is_empty());
        assert_eq!(
            sm.on_left_stick(0, 0.70, 0.0, t0 + Duration::from_millis(1020)),
            vec![GamepadEvent::Nav {
                dir: NavDirection::Right,
                repeated: false
            }]
        );

        sm.on_right_stick_y(0, 0.0);
        sm.on_right_stick_y(0, -1.0);
        let scroll = sm.tick(t0 + Duration::from_millis(1030));
        assert!(matches!(scroll.as_slice(), [GamepadEvent::Scroll { delta_y }] if *delta_y > 0.0 && *delta_y <= 10.0));
    }

    #[test]
    fn analog_triggers_excluded_from_digital_button_mapping() {
        assert_eq!(map_gilrs_button(gilrs::Button::LeftTrigger2), None);
        assert_eq!(map_gilrs_button(gilrs::Button::RightTrigger2), None);
        assert_eq!(
            map_gilrs_button(gilrs::Button::LeftTrigger),
            Some(GamepadButton::LeftBumper)
        );
    }

    #[test]
    fn poll_interval_switches_between_8ms_and_250ms() {
        let mut sm = GamepadStateMachine::new();
        assert_eq!(sm.recommended_poll_interval(), POLL_IDLE);
        sm.on_connected(0, "Xbox");
        assert_eq!(sm.recommended_poll_interval(), POLL_ACTIVE);
        sm.on_disconnected(0);
        assert_eq!(sm.recommended_poll_interval(), POLL_IDLE);
    }
}
