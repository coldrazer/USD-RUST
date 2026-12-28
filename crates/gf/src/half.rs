/// IEEE 754 binary16.
#[derive(Clone, Copy, Default)]
pub struct Half(pub u16);

impl Half {
    pub fn from_bits(b: u16) -> Self {
        Half(b)
    }
    pub fn to_bits(self) -> u16 {
        self.0
    }

    /// Convert from `f32`, rounding to nearest with ties to even.
    pub fn from_f32(f: f32) -> Self {
        let x = f.to_bits();
        let sign = ((x >> 16) & 0x8000) as u16;
        let exp = ((x >> 23) & 0xff) as i32;
        let man = x & 0x007f_ffff;
        if exp == 0xff {
            // Infinity or NaN; keep NaN-ness by leaving a mantissa bit set.
            let m = if man != 0 { 0x0200 | (man >> 13) as u16 } else { 0 };
            return Half(sign | 0x7c00 | m);
        }
        let e = exp - 127 + 15;
        if e >= 0x1f {
            return Half(sign | 0x7c00);
        }
        if e <= 0 {
            if e < -10 {
                return Half(sign);
            }
            let m = man | 0x0080_0000;
            let shift = (14 - e) as u32;
            let half = 1u32 << (shift - 1);
            let rem = m & ((1 << shift) - 1);
            let mut r = m >> shift;
            if rem > half || (rem == half && r & 1 == 1) {
                r += 1;
            }
            return Half(sign | r as u16);
        }
        let mut r = ((e as u32) << 10) | (man >> 13);
        let rem = man & 0x1fff;
        if rem > 0x1000 || (rem == 0x1000 && r & 1 == 1) {
            r += 1; // May carry into the exponent, which is correct.
        }
        Half(sign | r as u16)
    }

    pub fn from_f64(f: f64) -> Self {
        Half::from_f32(f as f32)
    }

    pub fn to_f32(self) -> f32 {
        let h = self.0 as u32;
        let sign = (h & 0x8000) << 16;
        let exp = (h >> 10) & 0x1f;
        let man = h & 0x3ff;
        let bits = match (exp, man) {
            (0, 0) => sign,
            (0, m) => {
                let shift = m.leading_zeros() - 21;
                let m = (m << shift) & 0x3ff;
                sign | ((113 - shift) << 23) | (m << 13)
            }
            (0x1f, m) => sign | 0x7f80_0000 | (m << 13),
            (e, m) => sign | ((e + 112) << 23) | (m << 13),
        };
        f32::from_bits(bits)
    }

    pub fn to_f64(self) -> f64 {
        self.to_f32() as f64
    }
}

impl PartialEq for Half {
    fn eq(&self, o: &Self) -> bool {
        self.to_f32() == o.to_f32()
    }
}

impl std::fmt::Debug for Half {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_f32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_half_round_trips_through_f32() {
        for b in 0..=u16::MAX {
            let h = Half(b);
            if h.to_f32().is_nan() {
                assert!(Half::from_f32(h.to_f32()).to_f32().is_nan());
            } else {
                assert_eq!(Half::from_f32(h.to_f32()).0, b);
            }
        }
    }

    #[test]
    fn rounding() {
        assert_eq!(Half::from_f32(65504.0).0, 0x7bff);
        assert_eq!(Half::from_f32(65520.0).0, 0x7c00);
        assert_eq!(Half::from_f32(1.0 + 1.0 / 2048.0).0, 0x3c00); // tie to even
        assert_eq!(Half::from_f32(5.960_464_5e-8).0, 1);
    }
}
