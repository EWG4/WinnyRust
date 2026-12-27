//! Vectors and rotations.

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

/// Places in the solar system need more digits than what is drawn.
pub type Place = [f64; 3];

pub fn between(from: Place, to: Place) -> V3 {
    v3((to[0] - from[0]) as f32, (to[1] - from[1]) as f32, (to[2] - from[2]) as f32)
}

pub fn moved(place: Place, by: V3) -> Place {
    [place[0] + f64::from(by.x), place[1] + f64::from(by.y), place[2] + f64::from(by.z)]
}

impl V3 {
    #[inline(always)]
    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Self) -> Self {
        v3(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    #[inline(always)]
    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    #[inline(always)]
    pub fn unit(self) -> Self {
        self * (1.0 / self.length().max(1e-20))
    }

    #[inline(always)]
    pub fn mix(self, to: Self, share: f32) -> Self {
        self + (to - self) * share
    }

    /// Along the shortest way around, both of length 1.
    pub fn swing(self, to: Self, share: f32) -> Self {
        let angle = self.dot(to).clamp(-1.0, 1.0).acos();
        if angle < 1e-3 {
            return self.mix(to, share).unit();
        }
        let side = to - self * self.dot(to);
        // Opposite each other: any way around is as good.
        let side = if side.length() < 1e-3 { self.aside() } else { side.unit() };
        let (sin, cos) = (angle * share).sin_cos();
        self * cos + side * sin
    }

    /// Something at a right angle.
    pub fn aside(self) -> Self {
        let other = if self.z.abs() < 0.9 { v3(0.0, 0.0, 1.0) } else { v3(1.0, 0.0, 0.0) };
        other.cross(self).unit()
    }

    /// Around an axis of length 1.
    pub fn turned(self, axis: Self, angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        self * cos + axis.cross(self) * sin + axis * (axis.dot(self) * (1.0 - cos))
    }
}

impl Add for V3 {
    type Output = Self;
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        v3(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl Sub for V3 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        v3(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl Neg for V3 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        v3(-self.x, -self.y, -self.z)
    }
}

impl Mul<f32> for V3 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, by: f32) -> Self {
        v3(self.x * by, self.y * by, self.z * by)
    }
}

/// A rotation: the axes of a body, seen from the solar system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    pub x: V3,
    pub y: V3,
    pub z: V3,
}

impl Axes {
    /// From the solar system into the body.
    #[inline(always)]
    pub fn inward(&self, v: V3) -> V3 {
        v3(self.x.dot(v), self.y.dot(v), self.z.dot(v))
    }

    /// From the body into the solar system.
    pub fn outward(&self, v: V3) -> V3 {
        self.x * v.x + self.y * v.y + self.z * v.z
    }
}

#[inline(always)]
pub fn smooth(from: f32, to: f32, at: f32) -> f32 {
    // With fixed ends the quotient is worked out while compiling.
    let x = ((at - from) * (1.0 / (to - from))).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub fn mix(from: f32, to: f32, share: f32) -> f32 {
    from + (to - from) * share
}

/// The library has a careful one for this, which is many times slower.
#[inline(always)]
pub fn length(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// Good to about 0.05, which is enough to choose a map.
#[inline(always)]
pub fn log2(value: f32) -> f32 {
    value.max(1e-20).to_bits() as f32 * 1.192_092_9e-7 - 126.96
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swinging_ends_where_it_should() {
        let (a, b) = (v3(1.0, 0.0, 0.0), v3(0.0, 0.6, 0.8));
        assert!((a.swing(b, 1.0) - b).length() < 1e-5);
        assert!((a.swing(b, 0.5).length() - 1.0).abs() < 1e-5);
        assert!((a.swing(-a, 1.0) + a).length() < 1e-5);
    }
}
