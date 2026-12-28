use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

/// An immutable, cheaply cloned string, playing the role of `TfToken`.
///
/// Clones share storage and compare by pointer first. There is no global
/// table, so tokens never leak and need no locking.
#[derive(Clone)]
pub struct Token(Arc<str>);

impl Token {
    pub fn new(s: &str) -> Self {
        Token(Arc::from(s))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl Default for Token {
    fn default() -> Self {
        Token::new("")
    }
}
impl Deref for Token {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl Borrow<str> for Token {
    fn borrow(&self) -> &str {
        &self.0
    }
}
impl From<&str> for Token {
    fn from(s: &str) -> Self {
        Token::new(s)
    }
}
impl From<String> for Token {
    fn from(s: String) -> Self {
        Token(Arc::from(s))
    }
}
impl From<&Token> for Token {
    fn from(t: &Token) -> Self {
        t.clone()
    }
}
impl PartialEq for Token {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || self.0 == o.0
    }
}
impl Eq for Token {}
impl PartialEq<str> for Token {
    fn eq(&self, o: &str) -> bool {
        &*self.0 == o
    }
}
impl PartialEq<&str> for Token {
    fn eq(&self, o: &&str) -> bool {
        &*self.0 == *o
    }
}
impl std::hash::Hash for Token {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.hash(h)
    }
}
impl PartialOrd for Token {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Token {
    fn cmp(&self, o: &Self) -> Ordering {
        self.0.cmp(&o.0)
    }
}
impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", &*self.0)
    }
}

/// `TfDictionaryLessThan`: case-insensitive, with digit runs compared as
/// numbers and `_` ahead of letters.
pub fn dictionary_cmp(l: &str, r: &str) -> Ordering {
    if l == r {
        Ordering::Equal
    } else if dictionary_less(l.as_bytes(), r.as_bytes()) {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

fn dictionary_less(ls: &[u8], rs: &[u8]) -> bool {
    let digit = |b: Option<&u8>| b.is_some_and(u8::is_ascii_digit);
    let (mut i, mut j) = (0, 0);
    loop {
        while i < ls.len() && j < rs.len() && ls[i] == rs[j] {
            i += 1;
            j += 1;
        }
        if i >= ls.len() || j >= rs.len() {
            break;
        }
        let (l, r) = (ls[i], rs[j]);
        let (ld, rd) = (l.is_ascii_digit(), r.is_ascii_digit());
        if l < 0x80 && r < 0x80 && (l & !0x20) != (r & !0x20) && l >= 0x40 && r >= 0x40 {
            return (l.wrapping_add(5) & 31) < (r.wrapping_add(5) & 31);
        } else if ld && rd {
            // Compare the whole digit runs as numbers, ignoring leading zeros.
            let run = |s: &[u8], mut k: usize| {
                while k > 0 && s[k - 1].is_ascii_digit() {
                    k -= 1;
                }
                let mut e = k;
                while digit(s.get(e)) {
                    e += 1;
                }
                while k < e && s[k] == b'0' {
                    k += 1;
                }
                (k, e)
            };
            let ((a, ae), (b, be)) = (run(ls, i), run(rs, j));
            let (x, y) = (&ls[a..ae], &rs[b..be]);
            if x != y {
                return (x.len(), x) < (y.len(), y);
            }
            i = ae;
            j = be;
        } else if ld || rd {
            if i == 0 {
                return l < r;
            }
            return if ls[i - 1].is_ascii_digit() { rd } else { ld };
        } else if !l.is_ascii_alphabetic() || !r.is_ascii_alphabetic() {
            return l < r;
        } else {
            i += 1; // Letters that differ only in case.
            j += 1;
        }
    }
    if i < ls.len() || j < rs.len() {
        return i >= ls.len();
    }
    // Only case or leading zeros differ, so the first raw difference decides.
    let k = ls.iter().zip(rs).position(|(a, b)| a != b).unwrap_or(ls.len().min(rs.len()));
    let (l, r) = (ls.get(k).copied().unwrap_or(0), rs.get(k).copied().unwrap_or(0));
    r == b'0' || (l != b'0' && l < r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_order_matches_reference() {
        // Order produced by Pixar's build.
        let want = [
            "_x", "A", "a", "A1", "a1", "a01", "a2", "a10", "a:b", "a_b", "aB", "ab", "B", "b",
        ];
        let mut got = want.to_vec();
        got.reverse();
        got.sort_by(|a, b| dictionary_cmp(a, b));
        assert_eq!(got, want);
    }
}
