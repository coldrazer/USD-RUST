//! Number formatting that matches the reference implementation byte for byte.
//!
//! `float` and `double` print as the shortest string that round-trips
//! (`TfStringify`); half floats and time codes go through a C++ `ostream` at its
//! default precision instead, which is `%g` with six significant digits.

use std::fmt::Write;

fn special(v: f64) -> Option<&'static str> {
    if v.is_nan() {
        Some("nan")
    } else if v == f64::INFINITY {
        Some("inf")
    } else if v == f64::NEG_INFINITY {
        Some("-inf")
    } else {
        None
    }
}

fn exponent(sci: &str) -> i32 {
    sci.rsplit('e').next().and_then(|e| e.parse().ok()).unwrap_or(0)
}

/// When the exact value lies halfway between two equally short candidates, Rust
/// rounds the last digit up while the reference rounds it to even.
fn ties_to_even(mut s: String, v: f64) -> String {
    let (mantissa, _) = s.split_once('e').unwrap_or((&s, ""));
    let end = mantissa.len();
    let last = s.as_bytes()[end - 1];
    if !mantissa.contains('.') || !matches!(last, b'1' | b'3' | b'5' | b'7' | b'9') {
        return s;
    }
    let digits = mantissa.bytes().filter(u8::is_ascii_digit).count()
        - mantissa.bytes().take_while(|b| matches!(b, b'0' | b'.' | b'-')).filter(|b| *b == b'0').count();
    // A tie needs the exact expansion to end right after one more digit, a 5.
    // Values with that few significant bits scale to a small integer.
    let exact = format!("{v:.*e}", digits + 12);
    let tail: String =
        exact.split('e').next().unwrap().bytes().filter(u8::is_ascii_digit).skip(digits).map(char::from).collect();
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        // The exact digits are the lower candidate, which is the even one.
        s.replace_range(end - 1..end, &((last - 1) as char).to_string());
    }
    s
}

/// True if `v` has a short exact decimal expansion, the only case that can tie.
fn may_tie(v: f64, single: bool) -> bool {
    let bits = v.to_bits() & ((1 << 52) - 1);
    let exp = ((v.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let fraction_bits = 52 - if bits == 0 { 52 } else { bits.trailing_zeros() as i32 } - exp;
    // An odd multiple of 2^-n has exactly n decimals. A tie has one digit more
    // than the shortest text, which has at most 9 or 17.
    let (lo, digits) = if single { (4, 11) } else { (10, 19) };
    // Digits before the point only make ties rarer, so leave them out first.
    fraction_bits >= lo && fraction_bits <= 52 && v.abs() < 10f64.powi(digits - fraction_bits)
}

macro_rules! shortest {
    ($name:ident, $write:ident, $t:ty, $single:literal) => {
        /// Shortest text that reads back as the same number.
        pub fn $name(v: $t) -> String {
            let mut s = String::new();
            $write(&mut s, v);
            s
        }
        /// Append the shortest text that reads back as the same number.
        pub fn $write(out: &mut String, v: $t) {
            let wide = v as f64;
            if let Some(s) = special(wide) {
                return out.push_str(s);
            }
            // Scientific notation starts where a C++ stream would switch.
            let plain = v == 0.0 || (1e-6..1e15).contains(&v.abs());
            if may_tie(wide, $single) {
                let s = if plain { format!("{v}") } else { format!("{v:e}") };
                return out.push_str(&ties_to_even(s, wide));
            }
            let _ = if plain { write!(out, "{v}") } else { write!(out, "{v:e}") };
        }
    };
}
shortest!(fmt_f64, write_f64, f64, false);
shortest!(fmt_f32, write_f32, f32, true);

/// C's `%g` with the default precision of six.
pub fn fmt_g6(v: f64) -> String {
    if let Some(s) = special(v) {
        return s.into();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{v:.5e}");
    let e = exponent(&sci);
    let trim = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if (-4..6).contains(&e) {
        trim(&format!("{:.*}", (5 - e) as usize, v))
    } else {
        let mantissa = trim(sci.split('e').next().unwrap());
        let sign = if e < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", e.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected strings were produced by Pixar's build.
    #[test]
    fn matches_reference() {
        for (v, d, g) in [
            (0.1, "0.1", "0.1"),
            (1e15, "1e15", "1e+15"),
            (1e14, "100000000000000", "1e+14"),
            (123456789012345678.0, "1.2345678901234568e17", "1.23457e+17"),
            (1e-6, "0.000001", "1e-06"),
            (1e-7, "1e-7", "1e-07"),
            (1.0 / 3.0, "0.3333333333333333", "0.333333"),
            (-0.0, "-0", "-0"),
            (f64::NEG_INFINITY, "-inf", "-inf"),
        ] {
            assert_eq!(fmt_f64(v), d);
            assert_eq!(fmt_g6(v), g);
        }
        assert_eq!(fmt_f32(123456789012345678.0), "1.2345679e17");
        assert_eq!(fmt_f32(6.20703125), "6.2070312");
        assert_eq!(fmt_f32(0.0625), "0.0625");
        assert_eq!(fmt_g6(999999.5), "1e+06");
        assert_eq!(fmt_g6(100000.0), "100000");
    }
}
