//! Compression used inside crate files: LZ4 blocks with a chunk header
//! (`TfFastCompression`) and delta-coded integers (`Sdf_IntegerCompression`).

/// Largest input LZ4 accepts in one block.
const MAX_BLOCK: usize = 0x7E00_0000;

/// LZ4 block compression: greedy matching with a single-entry hash table.
fn lz4_compress(src: &[u8], out: &mut Vec<u8>) {
    const MIN_MATCH: usize = 4;
    const LAST_LITERALS: usize = 5;
    const MATCH_LIMIT: usize = 12;
    let n = src.len();
    let word = |i: usize| u32::from_le_bytes(src[i..i + 4].try_into().unwrap());
    let hash = |w: u32| (w.wrapping_mul(2654435761) >> 18) as usize;
    let length = |out: &mut Vec<u8>, mut l: usize| {
        while l >= 255 {
            out.push(255);
            l -= 255;
        }
        out.push(l as u8);
    };
    let mut table = vec![0u32; 1 << 14]; // Position + 1; 0 means empty.
    let mut anchor = 0;
    let mut i = 0;
    if n > MATCH_LIMIT {
        let limit = n - MATCH_LIMIT;
        while i <= limit {
            let w = word(i);
            let h = hash(w);
            let cand = table[h] as usize;
            table[h] = (i + 1) as u32;
            if cand == 0 || i + 1 - cand > 0xffff || word(cand - 1) != w {
                // Skip faster through data that does not compress.
                i += 1 + ((i - anchor) >> 6);
                continue;
            }
            let m = cand - 1;
            let mut l = MIN_MATCH;
            while i + l < n - LAST_LITERALS && src[m + l] == src[i + l] {
                l += 1;
            }
            let lit = i - anchor;
            let extra = l - MIN_MATCH;
            out.push((lit.min(15) << 4 | extra.min(15)) as u8);
            if lit >= 15 {
                length(out, lit - 15);
            }
            out.extend_from_slice(&src[anchor..i]);
            out.extend_from_slice(&((i - m) as u16).to_le_bytes());
            if extra >= 15 {
                length(out, extra - 15);
            }
            i += l;
            anchor = i;
        }
    }
    let lit = n - anchor;
    out.push((lit.min(15) << 4) as u8);
    if lit >= 15 {
        length(out, lit - 15);
    }
    out.extend_from_slice(&src[anchor..]);
}

fn lz4_decompress(src: &[u8], out: &mut Vec<u8>, max: usize) -> Option<()> {
    let start = out.len();
    let mut i = 0;
    let length = |i: &mut usize, base: usize| {
        let mut l = base;
        if base == 15 {
            loop {
                let b = *src.get(*i)?;
                *i += 1;
                l += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        Some(l)
    };
    loop {
        let token = *src.get(i)?;
        i += 1;
        let lit = length(&mut i, (token >> 4) as usize)?;
        out.extend_from_slice(src.get(i..i.checked_add(lit)?)?);
        i += lit;
        if i == src.len() {
            return (out.len() - start <= max).then_some(());
        }
        let off = u16::from_le_bytes(src.get(i..i + 2)?.try_into().ok()?) as usize;
        i += 2;
        let l = length(&mut i, (token & 15) as usize)? + 4;
        let have = out.len() - start;
        if off == 0 || off > have || have + l > max {
            return None;
        }
        let from = out.len() - off;
        if off >= l {
            out.extend_from_within(from..from + l);
        } else {
            for k in 0..l {
                out.push(out[from + k]);
            }
        }
    }
}

pub fn compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2 + 16);
    if src.len() <= MAX_BLOCK {
        out.push(0);
        lz4_compress(src, &mut out);
    } else {
        out.push(src.len().div_ceil(MAX_BLOCK) as u8);
        for chunk in src.chunks(MAX_BLOCK) {
            let at = out.len();
            out.extend([0; 4]);
            lz4_compress(chunk, &mut out);
            let n = (out.len() - at - 4) as i32;
            out[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
    }
    out
}

/// Decompress to at most `max` bytes.
pub fn decompress(src: &[u8], max: usize) -> Option<Vec<u8>> {
    let (&chunks, mut rest) = src.split_first()?;
    // LZ4 cannot expand by more than about 255 times, so do not trust larger
    // claims about the output size.
    let mut out = Vec::with_capacity(max.min(src.len().saturating_mul(255)));
    if chunks == 0 {
        lz4_decompress(rest, &mut out, max)?;
        return Some(out);
    }
    for _ in 0..chunks {
        let (n, tail) = rest.split_first_chunk::<4>()?;
        let n = usize::try_from(i32::from_le_bytes(*n)).ok()?;
        if n > tail.len() {
            return None;
        }
        let left = max - out.len();
        lz4_decompress(&tail[..n], &mut out, left)?;
        rest = &tail[n..];
    }
    Some(out)
}

macro_rules! int_codec {
    ($encode:ident, $decode:ident, $s:ty, $small:ty, $medium:ty) => {
        /// Delta-code: the commonest delta, 2-bit size codes, then the rest.
        pub fn $encode(v: &[$s]) -> Vec<u8> {
            if v.is_empty() {
                return compress(&[]);
            }
            let deltas = {
                let mut prev: $s = 0;
                let d: Vec<$s> = v
                    .iter()
                    .map(|&x| x.wrapping_sub(std::mem::replace(&mut prev, x)))
                    .collect();
                d
            };
            // Ties go to the largest value, which saves the most bytes.
            let mut counts = std::collections::HashMap::new();
            let (mut common, mut best) = (0, 0usize);
            for &d in &deltas {
                let c = counts.entry(d).or_insert(0usize);
                *c += 1;
                if *c > best || (*c == best && d > common) {
                    (common, best) = (d, *c);
                }
            }
            let codes_len = v.len().div_ceil(4);
            let mut out = common.to_le_bytes().to_vec();
            let at = out.len();
            out.resize(at + codes_len, 0);
            for (i, &d) in deltas.iter().enumerate() {
                let code = if d == common {
                    0
                } else if let Ok(x) = <$small>::try_from(d) {
                    out.extend(x.to_le_bytes());
                    1
                } else if let Ok(x) = <$medium>::try_from(d) {
                    out.extend(x.to_le_bytes());
                    2
                } else {
                    out.extend(d.to_le_bytes());
                    3
                };
                out[at + i / 4] |= code << (2 * (i % 4));
            }
            compress(&out)
        }

        pub fn $decode(src: &[u8], count: usize) -> Option<Vec<$s>> {
            if count == 0 {
                return Some(vec![]);
            }
            const W: usize = std::mem::size_of::<$s>();
            let codes_len = count.div_ceil(4);
            let max = count.checked_mul(W)?.checked_add(W + codes_len)?;
            let b = decompress(src, max)?;
            let common = <$s>::from_le_bytes(b.get(..W)?.try_into().ok()?);
            let codes = b.get(W..W + codes_len)?;
            let mut rest = &b[W + codes_len..];
            let mut out = Vec::with_capacity(count);
            let mut prev: $s = 0;
            for i in 0..count {
                let d = match codes[i / 4] >> (2 * (i % 4)) & 3 {
                    0 => common,
                    1 => {
                        let (x, r) = rest.split_first_chunk()?;
                        rest = r;
                        <$small>::from_le_bytes(*x) as $s
                    }
                    2 => {
                        let (x, r) = rest.split_first_chunk()?;
                        rest = r;
                        <$medium>::from_le_bytes(*x) as $s
                    }
                    _ => {
                        let (x, r) = rest.split_first_chunk()?;
                        rest = r;
                        <$s>::from_le_bytes(*x)
                    }
                };
                prev = prev.wrapping_add(d);
                out.push(prev);
            }
            Some(out)
        }
    };
}
int_codec!(encode_i32, decode_i32, i32, i8, i16);
int_codec!(encode_i64, decode_i64, i64, i16, i32);

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, modulus: u64) -> Vec<u64> {
        let mut x = 0x9E3779B97F4A7C15u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x % modulus
            })
            .collect()
    }

    #[test]
    fn lz4_round_trips() {
        for n in [0, 1, 4, 5, 12, 13, 14, 100, 5000, 200_000] {
            for m in [1, 3, 256] {
                let v: Vec<u8> = noise(n, m).iter().map(|x| *x as u8).collect();
                assert_eq!(decompress(&compress(&v), n).unwrap(), v, "{n} {m}");
            }
        }
        let text = "abcabcabcabcabc hello hello hello ".repeat(500).into_bytes();
        let c = compress(&text);
        assert!(c.len() < text.len() / 20);
        assert_eq!(decompress(&c, text.len()).unwrap(), text);
        assert!(decompress(&c, text.len() - 1).is_none());
    }

    #[test]
    fn truncated_input_is_rejected() {
        let c = compress(&noise(1000, 7).iter().map(|x| *x as u8).collect::<Vec<_>>());
        for n in 0..c.len() {
            let _ = decompress(&c[..n], 1000); // Must not panic.
        }
    }

    #[test]
    fn ints_round_trip() {
        for m in [1, 5, 300, 70_000, u64::MAX] {
            let v: Vec<i64> = noise(777, m).iter().map(|x| *x as i64).collect();
            assert_eq!(decode_i64(&encode_i64(&v), v.len()).unwrap(), v);
            let v: Vec<i32> = v.iter().map(|x| *x as i32).collect();
            assert_eq!(decode_i32(&encode_i32(&v), v.len()).unwrap(), v);
        }
    }
}
