//! `.usdz` packages: zip archives whose entries are stored uncompressed with
//! their data aligned to 64 bytes.

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const ALIGN: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    /// Where the data sits in the archive.
    pub range: std::ops::Range<usize>,
    /// 0 for stored. Anything else is invalid in a usdz package.
    pub method: u16,
    pub encrypted: bool,
    pub crc: u32,
}

/// List the entries of an archive in the order they are stored.
pub fn read_zip(b: &[u8]) -> Option<Vec<ZipEntry>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    // The end record is last, apart from a comment of up to 64K.
    let last = b.len().checked_sub(22)?;
    let end = (last.saturating_sub(0xffff)..=last).rev().find(|&i| u32_at(i) == Some(END))?;
    let count = u16_at(end + 10)? as usize;
    let mut at = u32_at(end + 16)? as usize;
    let mut out = vec![];
    for _ in 0..count {
        if u32_at(at)? != CENTRAL {
            return None;
        }
        let (flags, method, crc) = (u16_at(at + 8)?, u16_at(at + 10)?, u32_at(at + 16)?);
        let size = u32_at(at + 20)? as usize;
        let (n, x, c) = (u16_at(at + 28)? as usize, u16_at(at + 30)? as usize, u16_at(at + 32)? as usize);
        let local = u32_at(at + 42)? as usize;
        let name = String::from_utf8_lossy(b.get(at + 46..at + 46 + n)?).into_owned();
        if u32_at(local)? != LOCAL {
            return None;
        }
        // The local header has its own extra field, used for alignment.
        let start = local + 30 + u16_at(local + 26)? as usize + u16_at(local + 28)? as usize;
        let range = start..start.checked_add(size)?;
        if range.end > b.len() {
            return None;
        }
        out.push((local, ZipEntry { name, range, method, encrypted: flags & 1 != 0, crc }));
        at += 46 + n + x + c;
    }
    out.sort_by_key(|(l, _)| *l);
    Some(out.into_iter().map(|(_, e)| e).collect())
}

/// Build a package. The first file is the package's root layer. Packages can
/// hold at most 4 GiB and 65,535 files.
pub fn write_zip(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let size: usize = files.iter().map(|(n, d)| d.len() + 2 * n.len() + 256).sum();
    if size >= u32::MAX as usize || files.len() > u16::MAX as usize {
        return Err("too much data for one package".into());
    }
    let mut out: Vec<u8> = vec![];
    let mut central: Vec<u8> = vec![];
    // A fixed timestamp, 1980-01-01, keeps output reproducible.
    const DATE: u32 = 0x0021_0000;
    for (name, data) in files {
        let at = out.len();
        let crc = crc32(data);
        let bare = at + 30 + name.len();
        // Pad with an extra field, whose own header takes four bytes.
        let mut pad = (ALIGN - bare % ALIGN) % ALIGN;
        if pad > 0 && pad < 4 {
            pad += ALIGN;
        }
        let common = |b: &mut Vec<u8>, extra: usize| {
            b.extend(10u16.to_le_bytes()); // Version needed.
            b.extend([0; 4]); // Flags and method: stored.
            b.extend(DATE.to_le_bytes());
            b.extend(crc.to_le_bytes());
            b.extend((data.len() as u32).to_le_bytes());
            b.extend((data.len() as u32).to_le_bytes());
            b.extend((name.len() as u16).to_le_bytes());
            b.extend((extra as u16).to_le_bytes());
        };
        out.extend(LOCAL.to_le_bytes());
        common(&mut out, pad);
        out.extend(name.as_bytes());
        if pad > 0 {
            out.extend(0x1986u16.to_le_bytes());
            out.extend((pad as u16 - 4).to_le_bytes());
            out.resize(out.len() + pad - 4, 0);
        }
        out.extend(data);

        central.extend(CENTRAL.to_le_bytes());
        central.extend(10u16.to_le_bytes());
        common(&mut central, 0);
        central.extend([0; 10]); // Comment, disk and attributes.
        central.extend((at as u32).to_le_bytes());
        central.extend(name.as_bytes());
    }
    let start = out.len();
    out.extend(&central);
    out.extend(END.to_le_bytes());
    out.extend([0; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend((start as u32).to_le_bytes());
    out.extend([0; 2]);
    Ok(out)
}

pub fn crc32(b: &[u8]) -> u32 {
    static TABLE: std::sync::LazyLock<[u32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            (0..8).fold(i as u32, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
        })
    });
    !b.iter().fold(!0, |c, x| TABLE[((c ^ *x as u32) & 0xff) as usize] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_aligned() {
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
        let files: Vec<(String, Vec<u8>)> =
            (0..9).map(|i| (format!("dir/{}.bin", "n".repeat(i * 7)), vec![i as u8; i * 37])).collect();
        let z = write_zip(&files).unwrap();
        let r = read_zip(&z).unwrap();
        assert_eq!(r.len(), files.len());
        for (e, (n, d)) in r.iter().zip(&files) {
            assert_eq!((&e.name, &z[e.range.clone()]), (n, d.as_slice()));
            assert_eq!(e.range.start % 64, 0);
            assert_eq!(e.crc, crc32(d));
        }
        assert!(read_zip(&z[..z.len() - 30]).is_none());
    }
}
