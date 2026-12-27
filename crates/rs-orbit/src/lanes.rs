//! Eight numbers at once, as two vectors of four: every 64-bit processor has instructions for those.

use std::{
    arch::x86_64::{self as cpu, __m128},
    ops::{Add, Div, Mul, Neg, Sub},
};

use crate::math::V3;

pub const LANES: usize = 8;

/// The instructions this needs. SSE2 is a part of every 64-bit processor.
macro_rules! instruction {
    ($name:ident($($argument:ident),*) => $code:expr) => {
        #[inline(always)]
        fn $name($($argument: __m128),*) -> __m128 {
            // SAFETY: needs nothing but SSE2, and touches no memory.
            unsafe { $code }
        }
    };
}

instruction!(add(a, b) => cpu::_mm_add_ps(a, b));
instruction!(sub(a, b) => cpu::_mm_sub_ps(a, b));
instruction!(mul(a, b) => cpu::_mm_mul_ps(a, b));
instruction!(div(a, b) => cpu::_mm_div_ps(a, b));
instruction!(least(a, b) => cpu::_mm_min_ps(a, b));
instruction!(most(a, b) => cpu::_mm_max_ps(a, b));
instruction!(above(a, b) => cpu::_mm_cmpgt_ps(a, b));
instruction!(and(a, b) => cpu::_mm_and_ps(a, b));
instruction!(or(a, b) => cpu::_mm_or_ps(a, b));
instruction!(flip(a, b) => cpu::_mm_xor_ps(a, b));
// What is in `b` and not in `a`.
instruction!(without(a, b) => cpu::_mm_andnot_ps(a, b));
instruction!(root(a) => cpu::_mm_sqrt_ps(a));
instruction!(cut(a) => cpu::_mm_cvtepi32_ps(cpu::_mm_cvttps_epi32(a)));
// A whole number as the power of two of a float.
instruction!(power(a) => cpu::_mm_castsi128_ps(cpu::_mm_slli_epi32::<23>(cpu::_mm_cvttps_epi32(a))));

#[inline(always)]
fn four(value: f32) -> __m128 {
    // SAFETY: as above.
    unsafe { cpu::_mm_set1_ps(value) }
}

#[derive(Debug, Clone, Copy)]
pub struct F8(__m128, __m128);

#[inline(always)]
pub fn f8(value: f32) -> F8 {
    let all = four(value);
    F8(all, all)
}

impl From<[f32; LANES]> for F8 {
    #[inline(always)]
    fn from([a, b, c, d, e, f, g, h]: [f32; LANES]) -> Self {
        // SAFETY: as for all instructions here.
        unsafe { Self(cpu::_mm_setr_ps(a, b, c, d), cpu::_mm_setr_ps(e, f, g, h)) }
    }
}

macro_rules! operator {
    ($name:ident, $call:ident, $does:ident) => {
        impl $name for F8 {
            type Output = Self;
            #[inline(always)]
            fn $call(self, other: Self) -> Self {
                Self($does(self.0, other.0), $does(self.1, other.1))
            }
        }

        impl $name<f32> for F8 {
            type Output = Self;
            #[inline(always)]
            fn $call(self, other: f32) -> Self {
                self.$call(f8(other))
            }
        }
    };
}

operator!(Add, add, add);
operator!(Sub, sub, sub);
operator!(Mul, mul, mul);
operator!(Div, div, div);

impl Neg for F8 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        self.both(|part| flip(part, four(-0.0)))
    }
}

/// One of two numbers, by a mask of bits.
#[inline(always)]
fn pick(mask: __m128, yes: __m128, no: __m128) -> __m128 {
    or(and(mask, yes), without(mask, no))
}

impl F8 {
    #[inline(always)]
    fn both(self, change: impl Fn(__m128) -> __m128) -> Self {
        Self(change(self.0), change(self.1))
    }

    #[inline(always)]
    pub fn array(self) -> [f32; LANES] {
        // SAFETY: both are nothing but eight numbers.
        unsafe { std::mem::transmute(self) }
    }

    #[inline(always)]
    pub fn sqrt(self) -> Self {
        self.both(root)
    }

    #[inline(always)]
    pub fn abs(self) -> Self {
        self.both(|part| without(four(-0.0), part))
    }

    /// For numbers that fit into 32 bits.
    #[inline(always)]
    pub fn floor(self) -> Self {
        self.both(|part| {
            let cut = cut(part);
            sub(cut, and(above(cut, part), four(1.0)))
        })
    }

    #[inline(always)]
    pub fn min(self, most: f32) -> Self {
        {
            let end = four(most);
            self.both(|part| least(part, end))
        }
    }

    #[inline(always)]
    pub fn max(self, least: f32) -> Self {
        {
            let end = four(least);
            self.both(|part| most(part, end))
        }
    }

    #[inline(always)]
    pub fn clamp(self, least: f32, most: f32) -> Self {
        self.max(least).min(most)
    }

    /// Between 0 and 1.
    #[inline(always)]
    pub fn unit(self) -> Self {
        self.clamp(0.0, 1.0)
    }

    /// 1 where it is above, 0 elsewhere.
    #[inline(always)]
    pub fn above(self, other: f32) -> Self {
        self.both(|part| and(above(part, four(other)), four(1.0)))
    }

    /// From this one at 0 to the other at 1.
    #[inline(always)]
    pub fn mix(self, to: Self, share: Self) -> Self {
        self + (to - self) * share
    }

    /// Like [`crate::math::smooth`], for fixed ends.
    #[inline(always)]
    pub fn smooth(self, from: f32, to: f32) -> Self {
        let x = ((self - from) * (1.0 / (to - from))).unit();
        x * x * (f8(3.0) - x * 2.0)
    }

    /// Without what is behind the point, for numbers that fit into 32 bits.
    #[inline(always)]
    pub fn whole(self) -> [i32; LANES] {
        // SAFETY: SSE2 is there, and both are nothing but eight numbers.
        unsafe {
            std::mem::transmute([cpu::_mm_cvttps_epi32(self.0), cpu::_mm_cvttps_epi32(self.1)])
        }
    }

    /// Four bytes for each lane, as four times eight numbers from 0 to 255.
    #[inline(always)]
    pub fn bytes(packed: [u32; LANES]) -> [Self; 4] {
        // SAFETY: as above.
        unsafe {
            let [a, b]: [cpu::__m128i; 2] = std::mem::transmute(packed);
            let low = cpu::_mm_set1_epi32(0xff);
            let part = |all: cpu::__m128i| cpu::_mm_cvtepi32_ps(cpu::_mm_and_si128(all, low));
            [
                Self(part(a), part(b)),
                Self(part(cpu::_mm_srli_epi32::<8>(a)), part(cpu::_mm_srli_epi32::<8>(b))),
                Self(part(cpu::_mm_srli_epi32::<16>(a)), part(cpu::_mm_srli_epi32::<16>(b))),
                Self(part(cpu::_mm_srli_epi32::<24>(a)), part(cpu::_mm_srli_epi32::<24>(b))),
            ]
        }
    }

    /// Whether one of them is above 0.
    #[inline(always)]
    pub fn any(self) -> bool {
        let zero = four(0.0);
        let found = or(above(self.0, zero), above(self.1, zero));
        // SAFETY: as for all instructions here.
        unsafe { cpu::_mm_movemask_ps(found) != 0 }
    }

    #[inline(always)]
    pub fn mean(self) -> f32 {
        self.array().iter().sum::<f32>() * (1.0 / LANES as f32)
    }

    /// e to this power, for what is not above 60. Good to a tenth of a percent.
    #[inline(always)]
    pub fn exp(self) -> Self {
        let turns = self.max(-60.0) * std::f32::consts::LOG2_E;
        let whole = turns.floor();
        let part = turns - whole;
        let rest =
            ((part * 0.079_441_54 + 0.227_411_28) * part + std::f32::consts::LN_2) * part + 1.0;
        // The whole part goes right into the bits that hold the power of two.
        (whole + 127.0).both(power) * rest
    }

    /// Multiplied by itself so many times: to the power of 2, 4, 8 and so on.
    #[inline(always)]
    pub fn squared(self, times: u32) -> Self {
        (0..times).fold(self, |value, _| value * value)
    }
}

/// The angle of points around the middle as a share of a turn, from -0.5 to 0.5. Wrong by less than a
/// tenth of a pixel of the largest map.
#[inline(always)]
pub fn turn(y: F8, x: F8) -> F8 {
    let part = |y: __m128, x: __m128| {
        let sign = four(-0.0);
        let (along, across) = (without(sign, x), without(sign, y));
        let (small, large) = (least(along, across), most(along, across));
        let a = div(small, add(large, four(1e-20)));
        let s = mul(a, a);
        let step = |sum: __m128, more: f32| add(mul(sum, s), four(more));
        let sum = step(step(four(-0.046_496_475), 0.159_314_22), -0.327_622_76);
        let angle = add(mul(mul(sum, s), a), a);
        let steep = above(across, along);
        let quarter = four(std::f32::consts::FRAC_PI_2);
        let angle = pick(steep, sub(quarter, angle), angle);
        let back = above(four(0.0), x);
        let angle = pick(back, sub(four(std::f32::consts::PI), angle), angle);
        let angle = or(angle, and(sign, y));
        mul(angle, four(0.5 * std::f32::consts::FRAC_1_PI))
    };
    F8(part(y.0, x.0), part(y.1, x.1))
}

/// Four numbers that belong together, such as a color, from two entries of a list, a share of the way
/// from one to the other.
#[derive(Clone, Copy)]
pub struct Four(__m128);

impl Four {
    #[inline(always)]
    pub fn between(from: &[f32; 4], to: &[f32; 4], share: f32) -> Self {
        // SAFETY: both have four numbers.
        let (from, to) =
            unsafe { (cpu::_mm_loadu_ps(from.as_ptr()), cpu::_mm_loadu_ps(to.as_ptr())) };
        Self(add(from, mul(sub(to, from), four(share))))
    }

    #[inline(always)]
    pub fn mix(self, to: Self, share: f32) -> Self {
        Self(add(self.0, mul(sub(to.0, self.0), four(share))))
    }

    #[inline(always)]
    pub fn less(self, other: Self) -> Self {
        Self(sub(self.0, other.0))
    }

    /// From one of these in each lane to four times eight numbers.
    #[inline(always)]
    pub fn turned(lanes: [Self; LANES]) -> [F8; 4] {
        let part = |a: __m128, b: __m128, c: __m128, d: __m128| -> [__m128; 4] {
            // SAFETY: as for all instructions here.
            unsafe {
                let (low, high) = (cpu::_mm_unpacklo_ps(a, b), cpu::_mm_unpackhi_ps(a, b));
                let (more, last) = (cpu::_mm_unpacklo_ps(c, d), cpu::_mm_unpackhi_ps(c, d));
                [
                    cpu::_mm_movelh_ps(low, more),
                    cpu::_mm_movehl_ps(more, low),
                    cpu::_mm_movelh_ps(high, last),
                    cpu::_mm_movehl_ps(last, high),
                ]
            }
        };
        let [a, b, c, d, e, f, g, h] = lanes.map(|lane| lane.0);
        let (one, two) = (part(a, b, c, d), part(e, f, g, h));
        [F8(one[0], two[0]), F8(one[1], two[1]), F8(one[2], two[2]), F8(one[3], two[3])]
    }
}

/// While this lives, numbers next to zero are zero on this thread. Otherwise the processor takes a
/// hundred times longer for them, and light that fades away is full of them.
pub struct RoundToZero(u32);

impl RoundToZero {
    pub fn new() -> Self {
        /// "Flush to zero" and "denormals are zero".
        const BITS: u32 = 0x8040;
        let mut before = 0u32;
        // SAFETY: reads and writes the settings for floats of this thread. They are put back below, and
        // nothing in between counts on numbers that small.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut before, options(nostack));
            let now = before | BITS;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const now, options(nostack, readonly));
        }
        Self(before)
    }
}

impl Drop for RoundToZero {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe {
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const self.0, options(nostack, readonly));
        }
    }
}

/// Eight points, directions or colors.
#[derive(Debug, Clone, Copy)]
pub struct P8 {
    pub x: F8,
    pub y: F8,
    pub z: F8,
}

#[inline(always)]
pub fn p8(x: F8, y: F8, z: F8) -> P8 {
    P8 { x, y, z }
}

impl P8 {
    #[inline(always)]
    pub fn all(v: V3) -> Self {
        Self { x: f8(v.x), y: f8(v.y), z: f8(v.z) }
    }

    pub fn nothing() -> Self {
        Self::all(V3::default())
    }

    #[inline(always)]
    pub fn dot(self, other: Self) -> F8 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    #[inline(always)]
    pub fn dot1(self, other: V3) -> F8 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    #[inline(always)]
    pub fn unit(self) -> Self {
        self * (f8(1.0) / self.dot(self).max(1e-20).sqrt())
    }

    #[inline(always)]
    pub fn mix(self, to: Self, share: F8) -> Self {
        p8(self.x.mix(to.x, share), self.y.mix(to.y, share), self.z.mix(to.z, share))
    }

    #[inline(always)]
    pub fn times(self, by: Self) -> Self {
        p8(self.x * by.x, self.y * by.y, self.z * by.z)
    }
}

impl Add for P8 {
    type Output = Self;
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        p8(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl Sub for P8 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        p8(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl Mul<F8> for P8 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, by: F8) -> Self {
        p8(self.x * by, self.y * by, self.z * by)
    }
}

impl Mul<f32> for P8 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, by: f32) -> Self {
        p8(self.x * by, self.y * by, self.z * by)
    }
}

/// One color, eight times with different strength.
#[inline(always)]
pub fn glow(color: V3, strength: F8) -> P8 {
    p8(strength * color.x, strength * color.y, strength * color.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_and_angles_are_close() {
        for step in 0..500 {
            let at = (step as f32 * 0.13 - 60.0).min(4.0);
            let real = at.exp();
            assert!((f8(at).exp().array()[3] - real).abs() <= real * 2e-3, "{at}");
            let angle = (step as f32 / 500.0 - 0.499) * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            let found = turn(f8(sin * 3.0), f8(cos * 3.0)).array()[5];
            assert!((found - angle / std::f32::consts::TAU).abs() < 5e-5);
        }
    }

    #[test]
    fn colors_are_turned() {
        let lanes = std::array::from_fn(|lane| {
            let at = lane as f32 * 10.0;
            Four::between(&[at, at + 1.0, at + 2.0, at + 3.0], &[at + 2.0; 4], 0.0)
        });
        let [a, _, c, d] = Four::turned(lanes).map(F8::array);
        assert_eq!((a[0], a[7], c[1], c[5], d[3]), (0.0, 70.0, 12.0, 52.0, 33.0));
    }

    #[test]
    fn lanes_do_not_mix() {
        let a = F8::from([1.5, 2.0, -3.5, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!((a * 2.0 - a).array(), a.array());
        assert_eq!(a.above(4.5).array(), [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]);
        assert_eq!(a.floor().array(), [1.0, 2.0, -4.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!((-a).abs().array()[2], 3.5);
        assert_eq!(a.whole()[2], -3);
        assert_eq!(
            F8::bytes([0xff80_0201; LANES]).map(|part| part.array()[6]),
            [1.0, 2.0, 128.0, 255.0]
        );
        assert!(a.any() && !f8(0.0).any() && !f8(-1.0).any());
        let unit = p8(a, a, a).unit();
        assert!((unit.dot(unit).array()[0] - 1.0).abs() < 1e-5);
    }
}
