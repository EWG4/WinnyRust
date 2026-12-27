//! Springs. A value that changes swings to its new place instead of jumping there.
//!
//! Nothing runs while everything rests: a window asks for another frame only as long as one of
//! its springs is moving.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::atomic::{AtomicU8, Ordering},
};

use rs_ipc::config::Movement;

use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};

/// How a spring moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    stiffness: f32,
    damping: f32,
}

impl Feel {
    /// Quick and without overshoot, for things under the pointer.
    pub const SNAPPY: Self = Self { stiffness: 620.0, damping: 46.0 };
    /// Soft, for things that travel.
    pub const SMOOTH: Self = Self { stiffness: 260.0, damping: 30.0 };
    /// Overshoots a little, like a drop of water.
    pub const BOUNCY: Self = Self { stiffness: 340.0, damping: 20.0 };
}

struct Spring {
    value: f32,
    velocity: f32,
    used: bool,
}

pub struct Motion {
    springs: HashMap<u64, Spring>,
    enabled: bool,
    moving: bool,
    /// Seconds since the last frame.
    step: f32,
}

impl Default for Motion {
    fn default() -> Self {
        Self { springs: HashMap::new(), enabled: enabled(), moving: false, step: 0.0 }
    }
}

static MOVEMENT: AtomicU8 = AtomicU8::new(0);

/// How windows are minimized, from the settings.
pub fn set_movement(movement: Movement) {
    MOVEMENT.store(movement as u8, Ordering::Relaxed);
}

/// The same, and [`Movement::Off`] if Windows is told not to animate anything.
pub fn movement() -> Movement {
    let chosen = MOVEMENT.load(Ordering::Relaxed);
    let chosen = Movement::ALL.iter().find(|(movement, ..)| *movement as u8 == chosen);
    chosen.filter(|_| enabled()).map_or(Movement::Off, |(movement, ..)| *movement)
}

/// "Animation effects" in the Windows settings.
pub fn enabled() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: the parameter is a BOOL, and `on` is one.
    let _ = unsafe {
        let data = Some((&raw mut on).cast());
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, data, Default::default())
    };
    on.as_bool()
}

pub fn key(name: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

/// One step of a damped spring, exact enough for steps of any length.
pub fn advance(value: &mut f32, velocity: &mut f32, target: f32, feel: Feel, seconds: f32) {
    const STEP: f32 = 0.004;
    let mut left = seconds.min(0.05);
    while left > 0.0 {
        let step = left.min(STEP);
        *velocity += ((target - *value) * feel.stiffness - *velocity * feel.damping) * step;
        *value += *velocity * step;
        left -= step;
    }
}

/// Close enough that nobody can see the rest of the way.
pub fn is_settled(value: f32, velocity: f32, target: f32) -> bool {
    let near = if target.abs() > 2.0 || value.abs() > 2.0 { 0.12 } else { 0.004 };
    (value - target).abs() < near && velocity.abs() < near * 25.0
}

impl Motion {
    pub fn begin(&mut self, seconds: f32) {
        self.step = seconds;
        self.moving = false;
    }

    /// Forgets the springs that this frame did not use. Returns whether another frame is needed.
    pub fn end(&mut self) -> bool {
        self.springs.retain(|_, spring| std::mem::take(&mut spring.used));
        self.moving
    }

    pub fn value(&mut self, key: u64, start: f32, target: f32, feel: Feel) -> f32 {
        if !self.enabled {
            return target;
        }
        let spring =
            self.springs.entry(key).or_insert(Spring { value: start, velocity: 0.0, used: false });
        // A spring asked twice in one frame moves once.
        if !std::mem::replace(&mut spring.used, true) {
            advance(&mut spring.value, &mut spring.velocity, target, feel, self.step);
            if is_settled(spring.value, spring.velocity, target) {
                (spring.value, spring.velocity) = (target, 0.0);
            } else {
                self.moving = true;
            }
        }
        spring.value
    }

    /// Pushes a spring, which then swings back by itself.
    pub fn kick(&mut self, key: u64, velocity: f32) {
        if self.enabled {
            let spring = self.springs.entry(key).or_insert(Spring {
                value: 0.0,
                velocity: 0.0,
                used: false,
            });
            spring.velocity += velocity;
            self.moving = true;
        }
    }

    pub fn velocity(&self, key: u64) -> f32 {
        self.springs.get(&key).map_or(0.0, |spring| spring.velocity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(feel: Feel) -> (f32, u32) {
        let mut motion = Motion { enabled: true, ..Motion::default() };
        let (mut highest, mut frames) = (0.0f32, 0);
        motion.begin(0.0);
        motion.value(1, 0.0, 1.0, feel);
        while motion.end() {
            motion.begin(1.0 / 60.0);
            highest = highest.max(motion.value(1, 0.0, 1.0, feel));
            frames += 1;
            assert!(frames < 200, "never comes to rest");
        }
        assert_eq!(motion.value(1, 0.0, 1.0, feel), 1.0);
        (highest, frames)
    }

    #[test]
    fn springs_come_to_rest() {
        let (snappy, frames) = run(Feel::SNAPPY);
        assert!(snappy < 1.01 && frames < 30, "{snappy} {frames}");
        let (bouncy, frames) = run(Feel::BOUNCY);
        assert!(bouncy > 1.02 && bouncy < 1.3 && frames < 60, "{bouncy} {frames}");
    }

    #[test]
    fn a_new_value_starts_where_it_belongs() {
        let mut motion = Motion { enabled: true, ..Motion::default() };
        motion.begin(0.016);
        assert_eq!(motion.value(1, 5.0, 5.0, Feel::SMOOTH), 5.0);
        assert!(!motion.end());
        motion.begin(0.016);
        assert!(!motion.end() && motion.springs.is_empty(), "unused springs are forgotten");
    }
}
