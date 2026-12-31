//! The balance's "SFS" weights (`Makesfs`, `FUN_102ac820`): how much a sample counts towards the grey
//! estimate, by its colour. Six hue ranges give a radius each; between them the radius runs along a
//! straight line in the colour plane. A sample's weight falls from 100 at grey to the range's floor
//! at its radius.

use super::{div_round, hue, isqrt};

/// The table's size: green-magenta steps by illuminant steps, 16 code values each, grey in the middle.
pub const ROWS: usize = 50;
pub const COLS: usize = 83;

/// sin(3 degrees x) in thousandths (`DAT_105a8830`), 0 <= x <= 60.
fn sine(x: usize) -> i32 {
    ((x as f64 * 3.0).to_radians().sin() * 1000.0).round() as i32
}

/// The weights, ROWS x COLS, from an `Sfs/` file's text: lines of `start radius end floor` (hues on the
/// 120-step circle), up to six, ended by zeros.
pub fn weights(text: &str) -> Result<Vec<i8>, String> {
    let mut ranges: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut ended = false;
    for line in text.lines() {
        let v: Vec<i32> = line
            .split_whitespace()
            .take(4)
            .map(|x| x.parse().map_err(|_| format!("SFS table: not an integer: {x:?}")))
            .collect::<Result<_, _>>()?;
        match v[..] {
            [] => continue,
            _ if v.iter().all(|&x| x == 0) => ended = true,
            _ if ended => return Err(format!("SFS table: {line:?} after its end")),
            [start, radius, end, floor] if (1..=120).contains(&start) && (1..=120).contains(&end) && (1..=2000).contains(&radius) && (0..=100).contains(&floor) => {
                ranges.push((start, radius, end, floor))
            }
            _ => return Err(format!("SFS table: bad line {line:?}")),
        }
    }
    if ranges.is_empty() || ranges.len() > 6 {
        return Err(format!("SFS table: {} hue ranges", ranges.len()));
    }
    // As the DLL checks them (`FUN_102b7280`): in rising order, none reaching into the next.
    for (k, &(start, _, end, _)) in ranges.iter().enumerate() {
        let next = ranges[(k + 1) % ranges.len()].0;
        let apart = if start <= end { next < start || next > end } else { next < start && next > end };
        if k + 1 < ranges.len() && next <= start || ranges.len() > 1 && !apart {
            return Err(format!("SFS table: the range from {start} to {end} meets the next, from {next}"));
        }
    }
    if let [(start, _, end, _)] = ranges[..] {
        if (end - start).rem_euclid(120) < 60 {
            return Err(format!("SFS table: a single range from {start} to {end}"));
        }
    }

    // Radius and floor for each hue (`FUN_102ac590`).
    let mut by_hue = [(1i32, 0i32); 120];
    for (k, &(start, radius, end, floor)) in ranges.iter().enumerate() {
        for i in 0..=(end - start).rem_euclid(120) {
            by_hue[((start - 1 + i) % 120) as usize] = (radius, floor);
        }
        let (next, next_radius, _, next_floor) = ranges[(k + 1) % ranges.len()];
        let gap = if next < end { next - end + 120 } else { next - end };
        if gap > 59 {
            return Err(format!("SFS table: no range within {gap} hues of {end}"));
        }
        for i in 1..gap {
            let across = sine((gap - i) as usize) * next_radius + sine(i as usize) * radius;
            let r = (across / 2 + sine(gap as usize) * next_radius * radius) / across;
            by_hue[((end - 1 + i) % 120) as usize] = (r, div_round(i * (next_floor - floor), gap) + floor);
        }
    }

    // `FUN_102ac430`: each cell's hue, from its R, G, B in ten-thousandths.
    let mut out = Vec::with_capacity(ROWS * COLS);
    for row in 0..ROWS as i32 {
        let gm = (row - 24) * 16;
        for col in 0..COLS as i32 {
            let ill = (col - 41) * 16;
            let h = hue(-gm * 4082 - ill * 7071, gm * 8165, ill * 7071 - gm * 4082);
            let (radius, floor) = by_hue[h as usize - 1];
            let distance = isqrt((ill * ill + gm * gm) * 100);
            out.push((100 - (distance + radius / 2) / radius).max(floor) as i8);
        }
    }
    Ok(out)
}
