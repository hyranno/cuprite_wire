//! The complex values of an AC analysis: [`Complex`].

use std::ops::{Add, Div, Mul, Neg, Sub};

/// A complex value of an AC analysis, or the amplitude and phase of a sine in a waveform
/// ([`Signal::phasor`](crate::spice::measure::Signal::phasor)). `+`, `-`, `*` and `/` compute with
/// them, e.g. the ratio of two for a transfer function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Complex {
    /// The real part.
    pub re: f64,
    /// The imaginary part.
    pub im: f64,
}

impl Complex {
    /// The magnitude.
    pub fn norm(self) -> f64 {
        self.re.hypot(self.im)
    }

    /// The magnitude in decibels, `20 log10 |z|` (as `vdb()` of ngspice).
    pub fn db(self) -> f64 {
        20.0 * self.norm().log10()
    }

    /// The phase in radians, from -π to π (as `vp()` and `ph()` of ngspice).
    pub fn phase(self) -> f64 {
        self.im.atan2(self.re)
    }

    /// The phase in degrees, from -180 to 180.
    pub fn phase_degrees(self) -> f64 {
        self.phase().to_degrees()
    }
}

impl Add for Complex {
    type Output = Complex;

    fn add(self, other: Complex) -> Complex {
        Complex {
            re: self.re + other.re,
            im: self.im + other.im,
        }
    }
}

impl Sub for Complex {
    type Output = Complex;

    fn sub(self, other: Complex) -> Complex {
        Complex {
            re: self.re - other.re,
            im: self.im - other.im,
        }
    }
}

impl Mul for Complex {
    type Output = Complex;

    fn mul(self, other: Complex) -> Complex {
        Complex {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }
}

impl Div for Complex {
    type Output = Complex;

    fn div(self, other: Complex) -> Complex {
        let d = other.re * other.re + other.im * other.im;
        Complex {
            re: (self.re * other.re + self.im * other.im) / d,
            im: (self.im * other.re - self.re * other.im) / d,
        }
    }
}

impl Neg for Complex {
    type Output = Complex;

    fn neg(self) -> Complex {
        Complex {
            re: -self.re,
            im: -self.im,
        }
    }
}

/// The phases of `values` in radians without the jumps of 2π of [`Complex::phase`]: the first
/// one from -π to π, and each step to the next taken between -π and π.
pub(crate) fn continuous_phase(values: &[Complex]) -> Vec<f64> {
    let mut phase = Vec::with_capacity(values.len());
    let mut previous: Option<f64> = None;
    for value in values {
        let wrapped = value.phase();
        let continuous = match previous {
            None => wrapped,
            Some(previous) => {
                let step = wrapped - previous;
                let turns = (step / std::f64::consts::TAU).round();
                previous + step - turns * std::f64::consts::TAU
            }
        };
        phase.push(continuous);
        previous = Some(continuous);
    }
    phase
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_complex_arithmetic() {
        let (a, b) = (Complex { re: 1.0, im: 2.0 }, Complex { re: 3.0, im: -4.0 });
        assert_eq!(a + b, Complex { re: 4.0, im: -2.0 });
        assert_eq!(a - b, Complex { re: -2.0, im: 6.0 });
        assert_eq!(a * b, Complex { re: 11.0, im: 2.0 });
        assert_eq!(a / b, Complex { re: -0.2, im: 0.4 });
        assert_eq!(-a, Complex { re: -1.0, im: -2.0 });
    }

    #[test]
    fn test_phase_degrees() {
        assert_eq!(Complex { re: 0.0, im: -1.0 }.phase_degrees(), -90.0);
        assert_eq!(Complex { re: -1.0, im: 0.0 }.phase_degrees(), 180.0);
    }
}
