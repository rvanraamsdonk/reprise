//! Turning a raw fader position into a clean, shaped value.

use serde::{Deserialize, Serialize};

/// Response curve applied to a normalised position (0.0 to 1.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Curve {
    #[default]
    Linear,
    /// `position ^ gamma`. Above 1 gives finer control at the low end,
    /// below 1 at the high end.
    Gamma(f32),
    /// Straight lines between `[position, value]` points, both 0.0 to 1.0.
    Points(Vec<[f32; 2]>),
}

impl Curve {
    pub fn apply(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Curve::Linear => x,
            Curve::Gamma(g) => {
                if *g > 0.0 {
                    x.powf(*g)
                } else {
                    x
                }
            }
            Curve::Points(points) => {
                let mut pts: Vec<[f32; 2]> = points.clone();
                pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
                let (Some(first), Some(last)) = (pts.first(), pts.last()) else {
                    return x;
                };
                if x <= first[0] {
                    return first[1].clamp(0.0, 1.0);
                }
                if x >= last[0] {
                    return last[1].clamp(0.0, 1.0);
                }
                for pair in pts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if x >= a[0] && x <= b[0] {
                        let span = b[0] - a[0];
                        let t = if span > 0.0 { (x - a[0]) / span } else { 0.0 };
                        return (a[1] + t * (b[1] - a[1])).clamp(0.0, 1.0);
                    }
                }
                x
            }
        }
    }
}

/// How a raw 0..255 position is cleaned up before shaping.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConditioning {
    /// Raw steps a fader must move against its last direction before the
    /// change counts. Stops a resting fader from flickering.
    pub jitter: u8,
    /// Raw positions at or below this read as fully down.
    pub low: u8,
    /// Raw positions at or above this read as fully up.
    pub high: u8,
}

impl Default for InputConditioning {
    fn default() -> Self {
        // A resting fader was seen flickering by one raw step on hardware.
        InputConditioning { jitter: 1, low: 2, high: 253 }
    }
}

impl InputConditioning {
    pub fn normalise(&self, raw: u8) -> f32 {
        let (low, high) = (self.low as f32, self.high as f32);
        if high <= low {
            return raw as f32 / 255.0;
        }
        ((raw as f32 - low) / (high - low)).clamp(0.0, 1.0)
    }
}

/// Direction-aware hysteresis on raw positions.
///
/// Moving on in the same direction passes every step. A step against the
/// last direction only passes once it exceeds the jitter amount.
#[derive(Debug, Clone, Default)]
pub struct JitterFilter {
    last: Option<u8>,
    direction: i16,
}

impl JitterFilter {
    /// Sets the resting position without reporting a change.
    pub fn prime(&mut self, raw: u8) {
        self.last = Some(raw);
        self.direction = 0;
    }

    pub fn last(&self) -> Option<u8> {
        self.last
    }

    /// Returns the position if it counts as a real move.
    pub fn accept(&mut self, raw: u8, jitter: u8) -> Option<u8> {
        let Some(last) = self.last else {
            self.last = Some(raw);
            return Some(raw);
        };
        let delta = raw as i16 - last as i16;
        if delta == 0 {
            return None;
        }
        let same_direction = self.direction != 0 && delta.signum() == self.direction;
        if same_direction || delta.abs() > jitter as i16 {
            self.direction = delta.signum();
            self.last = Some(raw);
            Some(raw)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resting_flicker_is_ignored() {
        let mut f = JitterFilter::default();
        f.prime(0);
        for raw in [1, 0, 1, 0, 1] {
            assert_eq!(f.accept(raw, 1), None);
        }
    }

    #[test]
    fn steady_movement_passes_every_step() {
        let mut f = JitterFilter::default();
        f.prime(10);
        assert_eq!(f.accept(12, 1), Some(12));
        assert_eq!(f.accept(13, 1), Some(13));
        assert_eq!(f.accept(14, 1), Some(14));
    }

    #[test]
    fn reversal_needs_more_than_the_jitter_amount() {
        let mut f = JitterFilter::default();
        f.prime(10);
        assert_eq!(f.accept(12, 1), Some(12));
        assert_eq!(f.accept(11, 1), None);
        assert_eq!(f.accept(10, 1), Some(10));
        assert_eq!(f.accept(9, 1), Some(9));
    }

    #[test]
    fn first_reading_passes() {
        let mut f = JitterFilter::default();
        assert_eq!(f.accept(77, 1), Some(77));
    }

    #[test]
    fn ends_of_travel_reach_zero_and_one() {
        let c = InputConditioning::default();
        assert_eq!(c.normalise(0), 0.0);
        assert_eq!(c.normalise(2), 0.0);
        assert_eq!(c.normalise(253), 1.0);
        assert_eq!(c.normalise(255), 1.0);
        assert!((c.normalise(128) - 0.502).abs() < 0.01);
    }

    #[test]
    fn gamma_bends_the_middle_and_keeps_the_ends() {
        let c = Curve::Gamma(2.0);
        assert_eq!(c.apply(0.0), 0.0);
        assert_eq!(c.apply(1.0), 1.0);
        assert!((c.apply(0.5) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn points_interpolate_and_clamp() {
        let c = Curve::Points(vec![[0.0, 0.2], [0.5, 0.4], [1.0, 1.0]]);
        assert!((c.apply(0.0) - 0.2).abs() < 1e-6);
        assert!((c.apply(0.25) - 0.3).abs() < 1e-6);
        assert!((c.apply(0.75) - 0.7).abs() < 1e-6);
        assert!((c.apply(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn curve_reads_from_json() {
        assert_eq!(serde_json::from_str::<Curve>("\"linear\"").unwrap(), Curve::Linear);
        assert_eq!(serde_json::from_str::<Curve>("{\"gamma\": 1.5}").unwrap(), Curve::Gamma(1.5));
    }
}
