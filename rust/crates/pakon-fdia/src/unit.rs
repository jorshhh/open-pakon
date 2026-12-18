//! Per-unit FDIA input matrix (fdia-port `fdia/rpd.py` unit_matrix, docs/RPD_INPUT.md "Per-unit input matrix").
//!
//! FDIA's Pakon matrix and fits were made on one reference unit's scans. Another unit gets
//! `M_U = M · J_ref(d_mid)⁻¹ · J_U(d_mid)`, with `J` the Jacobian of a unit's EEPROM NegMatrix at a typical C-41
//! midtone. Only the reference's 3×3 Jacobian ships (`oem/fdia/unit_ref_jacobian.f64`), not its NegMatrix. On the
//! reference unit itself M_U is M exactly. Linearising at D_MID costs at most about 0.006 in M_U on the units
//! checked. This is the one place the input conversion is decided, so direct RPD could replace it later (an exact
//! bridge through the reference's NegMatrix would need that NegMatrix).

/// Median d3500 = 3500·log10(16383/x) of the 7 reference rolls on the reference unit.
pub const D_MID: [f64; 3] = [3570.0, 3369.0, 3217.0];

/// The NegMatrix from an EEPROM section A copy (`u32 length, u32 crc32, payload`; 30 f32 at 0x26).
pub fn negmatrix_section_a(b: &[u8]) -> Result<[[f32; 10]; 3], String> {
    if b.len() < 0x26 + 120 { return Err(format!("section A: {} bytes", b.len())); }
    let n = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(b[4..8].try_into().unwrap());
    if n != b.len() || pakon_proto::eeprom::crc32(&b[8..n]) != crc { return Err("section A: length or CRC check failed".into()); }
    let mut m = [[0f32; 10]; 3];
    for (i, v) in m.iter_mut().flatten().enumerate() {
        let o = 0x26 + 4 * i;
        *v = f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    }
    if !m.iter().flatten().all(|v| v.is_finite()) { return Err("section A: NegMatrix is not finite".into()); }
    Ok(m)
}

/// d(poly_unit)/d(d3500) at d (rpd.jacobian), row-major.
pub fn jacobian(m: &[[f32; 10]; 3], d: [f64; 3]) -> [f64; 9] {
    let [r, g, b] = d;
    let dt: [[f64; 3]; 10] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [2. * r, 0., 0.], [0., 2. * g, 0.], [0., 0., 2. * b],
                              [g, r, 0.], [b, 0., r], [0., b, g], [0., 0., 0.]];
    let mut j = [0f64; 9];
    for i in 0..3 { for c in 0..3 { j[i * 3 + c] = (0..10).map(|t| m[i][t] as f64 * dt[t][c]).sum(); } }
    j
}

fn mul(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut o = [0f64; 9];
    for i in 0..3 { for j in 0..3 { o[i * 3 + j] = (0..3).map(|k| a[i * 3 + k] * b[k * 3 + j]).sum(); } }
    o
}

fn inv(a: &[f64; 9]) -> Result<[f64; 9], String> {
    let c = |i: usize, j: usize| a[i * 3 + j];
    let co = [c(1, 1) * c(2, 2) - c(1, 2) * c(2, 1), c(0, 2) * c(2, 1) - c(0, 1) * c(2, 2), c(0, 1) * c(1, 2) - c(0, 2) * c(1, 1),
              c(1, 2) * c(2, 0) - c(1, 0) * c(2, 2), c(0, 0) * c(2, 2) - c(0, 2) * c(2, 0), c(0, 2) * c(1, 0) - c(0, 0) * c(1, 2),
              c(1, 0) * c(2, 1) - c(1, 1) * c(2, 0), c(0, 1) * c(2, 0) - c(0, 0) * c(2, 1), c(0, 0) * c(1, 1) - c(0, 1) * c(1, 0)];
    let det = c(0, 0) * co[0] + c(0, 1) * co[3] + c(0, 2) * co[6];
    if det.abs() < 1e-12 { return Err("unit matrix: singular reference Jacobian".into()); }
    Ok(co.map(|v| v / det))
}

/// M_U for a unit's NegMatrix (rpd.unit_matrix). `base` is the profile's matrix (row-major), `j_ref` the reference
/// unit's Jacobian at [`D_MID`]. Exactly `base` on the reference unit.
pub fn unit_matrix(m_unit: &[[f32; 10]; 3], base: &[f64; 9], j_ref: &[f64; 9]) -> Result<[f64; 9], String> {
    let j = jacobian(m_unit, D_MID);
    if &j == j_ref { return Ok(*base); }
    Ok(mul(base, &mul(&inv(j_ref)?, &j)))
}

/// The input matrix for a roll: M_U from the unit's NegMatrix when it is there and valid, else the profile's matrix
/// as fitted (the reference unit's).
pub fn input_matrix(neg: Option<&[[f32; 10]; 3]>, base: &[f64; 9], j_ref: &[f64; 9]) -> [f64; 9] {
    match neg.filter(|m| m.iter().flatten().all(|v| v.is_finite())) {
        Some(m) => unit_matrix(m, base, j_ref).unwrap_or(*base),
        None => *base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAKON: [f64; 9] = [0.65, 0., 0., 0., 0.69, 0., 0., 0., 0.79];
    fn fixture(p: &str) -> Vec<u8> { std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../test/fixtures/eeprom/").to_string() + p).unwrap() }
    fn j_ref() -> [f64; 9] {
        let b = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../oem/fdia/unit_ref_jacobian.f64")).unwrap();
        std::array::from_fn(|i| f64::from_le_bytes(b[8 * i..8 * i + 8].try_into().unwrap()))
    }
    fn close(a: &[f64; 9], b: [[f64; 3]; 3], tol: f64) {
        for i in 0..9 { assert!((a[i] - b[i / 3][i % 3]).abs() <= tol, "{:?} vs {:?}", a, b); }
    }

    #[test]
    fn reference_jacobian_at_mid() {
        close(&j_ref().map(|v| 3.5 * v), [[0.941, 0.032, -0.024], [0.009, 1.111, -0.083], [0.006, -0.199, 1.172]], 6e-4);
    }

    #[test]
    fn reference_unit_is_base() {
        // a unit whose Jacobian is the reference's gets the profile's matrix exactly
        let m = negmatrix_section_a(&fixture("F135-2233/eeprom_0x52_sectionA_primary.bin")).unwrap();
        assert_eq!(unit_matrix(&m, &PAKON, &jacobian(&m, D_MID)).unwrap(), PAKON);
    }

    #[test]
    fn unit_16402() {   // its primary copy is corrupt: the backup, as the OEM does
        assert!(negmatrix_section_a(&fixture("F135plus-16402/eeprom_0x52_sectionA_primary.bin")).is_err());
        let m = negmatrix_section_a(&fixture("F135plus-16402/eeprom_0x52_sectionA_backup.bin")).unwrap();
        close(&unit_matrix(&m, &PAKON, &j_ref()).unwrap(), [[0.656, -0.009, 0.006], [-0.002, 0.677, 0.008], [0.000, 0.021, 0.767]], 6e-4);
    }

    #[test]
    fn unit_2233() {
        let m = negmatrix_section_a(&fixture("F135-2233/eeprom_0x52_sectionA_primary.bin")).unwrap();
        close(&unit_matrix(&m, &PAKON, &j_ref()).unwrap(), [[0.658, -0.007, 0.009], [-0.021, 0.631, 0.057], [-0.019, 0.151, 0.624]], 6e-4);
    }

    #[test]
    fn bad_crc_and_fallback() {
        let mut b = fixture("F135-2233/eeprom_0x52_sectionA_primary.bin");
        b[0x30] ^= 0xFF;
        assert!(negmatrix_section_a(&b).is_err());
        assert_eq!(input_matrix(None, &PAKON, &j_ref()), PAKON);
    }
}
