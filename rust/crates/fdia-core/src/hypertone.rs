//! hypertone_np.hypertone (FdiaHyperTone, 10-bit path), copied exactly. numpy works in int32 there; so does this.

pub struct Params { pub w: [i32; 3], pub ta: Vec<i32>, pub tb: Vec<i32>, pub n: usize, pub f1: (i32, i32), pub f2: (i32, i32) }

/// One 1-pole IIR pass along each row of a rows x cols image (rev: right to left), as hypertone_np._pass.
fn pass(x: &[i32], rows: usize, cols: usize, a: i32, init: i32, rev: bool) -> Vec<i32> {
    let g = 128 - a;
    let mut out = vec![0i32; x.len()];
    for r in 0..rows {
        let row = &x[r * cols..(r + 1) * cols];
        let o = &mut out[r * cols..(r + 1) * cols];
        let at = |i: usize| if rev { cols - 1 - i } else { i };
        let mut acc = row[at(0)].wrapping_mul(init);
        for i in 0..cols {
            let j = at(i);
            acc = (acc.wrapping_mul(a) >> 7).wrapping_add(row[j] << 7);
            o[j] = (g.wrapping_mul(acc) >> 14).min(1023);
        }
    }
    out
}

/// hypertone_np._zp: extend each row by n copies of its last sample, forward then backward pass, crop.
fn zp(y: &[i32], rows: usize, cols: usize, n: usize, a: i32, init: i32) -> Vec<i32> {
    let ec = cols + n;
    let mut ext = Vec::with_capacity(rows * ec);
    for r in 0..rows {
        let row = &y[r * cols..(r + 1) * cols];
        ext.extend_from_slice(row);
        ext.extend(std::iter::repeat_n(row[cols - 1], n));
    }
    let b = pass(&pass(&ext, rows, ec, a, init, false), rows, ec, a, init, true);
    let mut out = Vec::with_capacity(rows * cols);
    for r in 0..rows { out.extend_from_slice(&b[r * ec..r * ec + cols]); }
    out
}

fn transpose(y: &[i32], rows: usize, cols: usize) -> Vec<i32> {
    let mut t = vec![0i32; y.len()];
    for r in 0..rows { for c in 0..cols { t[c * rows + r] = y[r * cols + c]; } }
    t
}

/// hypertone_np._blur: rows, then columns.
fn blur(y: &[i32], h: usize, w: usize, n: usize, a: i32, init: i32) -> Vec<i32> {
    let r = zp(y, h, w, n, a, init);
    transpose(&zp(&transpose(&r, h, w), w, h, n, a, init), w, h)
}

/// x: h*w*3 i32 10-bit codes; returns h*w*3 i32.
pub fn apply(x: &[u8], h: usize, w: usize, p: &Params) -> Result<Vec<u8>, String> {
    let x: Vec<i32> = x.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if x.len() != h * w * 3 || h == 0 || w == 0 { return Err("hypertone: bad image size".into()); }
    if p.ta.len() != 1024 || p.tb.len() != 1024 { return Err("hypertone: TA/TB must have 1024 entries".into()); }
    let y: Vec<i32> = x.as_chunks::<3>().0.iter().map(|q| (p.w[0].wrapping_mul(q[0]).wrapping_add(p.w[1].wrapping_mul(q[1])).wrapping_add(p.w[2].wrapping_mul(q[2]))) >> 7).collect();
    let y1 = if p.f1.0 == 0 { y.clone() } else { blur(&y, h, w, p.n, p.f1.0, p.f1.1) };
    let y2 = if p.f2.0 == 0 { y.clone() } else { blur(&y, h, w, p.n, p.f2.0, p.f2.1) };
    let mut out = Vec::with_capacity(x.len() * 4);
    for i in 0..h * w {
        let d = y1[i] - y2[i];
        let t = d.signum() * p.tb[d.unsigned_abs().min(511) as usize];
        let z = (y1[i] - t).clamp(0, 1023) as usize;
        for c in 0..3 {
            let v = ((4 * x[i * 3 + c] + p.ta[z]) >> 2).clamp(0, 1023);
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    Ok(out)
}
