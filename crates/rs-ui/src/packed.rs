//! Finished pictures that are copied into every frame. Most of a window has one color, so runs of
//! the same pixel take little memory, and are written faster than they could be read.

/// The end of a run, and its pixel.
type Run = (u32, u32);

pub enum Packed {
    Runs(Vec<Run>),
    /// Where hardly two pixels are the same.
    Pixels(Vec<u32>),
}

impl Default for Packed {
    fn default() -> Self {
        Self::Pixels(Vec::new())
    }
}

fn runs(pixels: &[u32]) -> impl Iterator<Item = Run> + '_ {
    let mut end = 0;
    pixels.chunk_by(|a, b| a == b).map(move |run| {
        end += run.len() as u32;
        (end, run[0])
    })
}

impl Packed {
    /// Like `other`: what lies on a busy picture is no calmer.
    pub fn like(other: Option<&Self>, pixels: &[u32]) -> Self {
        match other {
            Some(Self::Pixels(_)) => Self::Pixels(pixels.to_vec()),
            _ => Self::new(pixels),
        }
    }

    pub fn new(pixels: &[u32]) -> Self {
        // With shorter runs, copying takes longer than it is worth.
        const SHORTEST: usize = 6;
        let count = pixels.windows(2).filter(|pair| pair[0] != pair[1]).count() + 1;
        if pixels.is_empty() || count * SHORTEST > pixels.len() {
            return Self::Pixels(pixels.to_vec());
        }
        let mut packed = Vec::with_capacity(count);
        packed.extend(runs(pixels));
        Self::Runs(packed)
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Pixels(pixels) if pixels.is_empty())
    }

    /// `to` has as many pixels as there were.
    pub fn copy_to(&self, to: &mut [u32]) {
        match self {
            Self::Pixels(pixels) => to.copy_from_slice(pixels),
            Self::Runs(runs) => {
                let mut start = 0;
                for &(end, pixel) in runs {
                    let end = end as usize;
                    // Most are short. Writing a few too many is quicker than counting, and the
                    // next run writes over them.
                    match to.get_mut(start..).and_then(|to| to.first_chunk_mut::<16>()) {
                        Some(few) if end - start <= 16 => *few = [pixel; 16],
                        _ => to[start..end].fill(pixel),
                    }
                    start = end;
                }
            }
        }
    }

    /// Only the pixels from `start` on, as many as there is room for.
    pub fn copy_part(&self, start: usize, to: &mut [u32]) {
        match self {
            Self::Pixels(pixels) => to.copy_from_slice(&pixels[start..start + to.len()]),
            Self::Runs(runs) => {
                let first = runs.partition_point(|&(end, _)| end as usize <= start);
                let mut done = 0;
                for &(end, pixel) in &runs[first..] {
                    let until = (end as usize - start).min(to.len());
                    to[done..until].fill(pixel);
                    done = until;
                    if done == to.len() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_lost() {
        let flat = [vec![1; 100], vec![2; 1], vec![4; 15], vec![3; 60], vec![5; 3]].concat();
        let busy: Vec<u32> = (0..100).collect();
        for (pixels, small) in [(&flat, true), (&busy, false)] {
            let packed = Packed::new(pixels);
            assert_eq!(matches!(packed, Packed::Runs(_)), small);
            let mut copy = vec![9; pixels.len()];
            packed.copy_to(&mut copy);
            assert_eq!(&copy, pixels);
            for start in 0..pixels.len() {
                for end in start..=pixels.len() {
                    let mut part = vec![9; end - start];
                    packed.copy_part(start, &mut part);
                    assert_eq!(part, pixels[start..end]);
                }
            }
        }
        assert!(Packed::new(&[]).is_empty() && !Packed::new(&flat).is_empty());
    }
}
