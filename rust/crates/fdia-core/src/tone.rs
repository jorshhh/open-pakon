//! gui/engine.render's Hard/Soft gradation step: x10 += L[Y] / 4, pointwise, no blur. Python is the reference.
//!
//! Y = (40*R + 48*G + 40*B) >> 7 on the 10-bit codes; out = clip((4*x + L[Y]) >> 2, 0, 1023). All integer
//! (i64, arithmetic >> like numpy). L is tone_lut(mode): 1024 entries, from Python. A Y outside 0..1023 is an
//! error here (numpy would wrap a negative index), so the caller must pass in-range codes.

/// x: n*3 codes (i64, from the Python int64 array); l: 1024 table values. Returns n*3 i64.
pub fn tone_codes(x: &[i64], l: &[i64]) -> Result<Vec<i64>, String> {
    if !x.len().is_multiple_of(3) { return Err("tone: x must be n*3".into()); }
    if l.len() != 1024 { return Err(format!("tone: L must have 1024 entries, got {}", l.len())); }
    let mut out = Vec::with_capacity(x.len());
    for px in x.as_chunks::<3>().0.iter() {
        let y = (40 * px[0] + 48 * px[1] + 40 * px[2]) >> 7;
        if !(0..1024).contains(&y) { return Err(format!("tone: luminance index {} outside L (codes {:?})", y, px)); }
        let lv = l[y as usize];
        for &c in px { out.push(((4 * c + lv) >> 2).clamp(0, 1023)); }
    }
    Ok(out)
}

/// tone_codes on little-endian i64 bytes in and out (the interface of the other stages).
/// x: n*3 i64 bytes; l: 1024 i64 bytes.
pub fn tone(x: &[u8], l: &[u8]) -> Result<Vec<u8>, String> {
    if !x.len().is_multiple_of(24) { return Err("tone: x must be n*3 i64".into()); }
    if l.len() != 8192 { return Err("tone: L must be 1024 i64".into()); }
    let xs: Vec<i64> = x.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect();
    let ls: Vec<i64> = l.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect();
    Ok(tone_codes(&xs, &ls)?.into_iter().flat_map(i64::to_le_bytes).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_table_is_a_shift() {
        let l = vec![0i64; 1024];
        // (4*c)>>2 == c for every code
        assert_eq!(tone_codes(&[0, 0, 0, 1023, 1023, 1023, 5, 600, 7], &l).unwrap(), vec![0, 0, 0, 1023, 1023, 1023, 5, 600, 7]);
    }
    #[test]
    fn table_entry_and_clip() {
        let mut l = vec![0i64; 1024];
        l[1023] = 100; // luminance index 1023 for 1023,1023,1023: (40+48+40)*1023>>7 = 1023
        assert_eq!(tone_codes(&[1023, 1023, 1023], &l).unwrap(), vec![1023, 1023, 1023]);
        l[0] = -7; // index 0 for 0,0,0; (0 - 7) >> 2 = -2 -> clip 0
        assert_eq!(tone_codes(&[0, 0, 0], &l).unwrap(), vec![0, 0, 0]);
        assert!(tone_codes(&[0, 0, 0], &vec![0i64; 1023]).is_err());
    }
}
