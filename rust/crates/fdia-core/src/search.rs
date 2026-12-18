//! The face candidate search (task F5), as fdia/face/search.py (FdiaSetup 0x1007edd4 / 0x1007b7d8 with the list code: add_nodes
//! 0x1007a898, merge 0x1007c83c, rescale 0x1007caa0, verify_nodes 0x1007d488, scan 0x1007be74) and detect.py (0x1007e718).
//!
//! The doubly linked node list is an arena (`List`, a Vec of nodes linked by indices); an unlinked node stays in the arena,
//! as Python's stays in memory, unreachable. Python ints become i64 with the explicit s16/s32 wraps of search.py; `cdiv`
//! truncates, `//` floors; merge's size test is in float32 as in Python. The cascade is reached through `Dispatch`
//! (`RustCascade` = cascade.rs; a caller may plug in another dispatcher with the same lists), the verifier is verify.rs.
//! Nothing Fuji is compiled in: the corner table pose_box is read from the cascade table image, the verifier tables come
//! as verify::Tables. Where Python raises (division by zero, an index out of range) this returns Err.

use crate::cascade::{self, Level, Program};
use crate::pyramid::Grey;
use crate::{detector_input, skin, verify};

type R<T> = Result<T, String>;

pub const SCALE_Q10: [i64; 3] = [1024, 813, 645];
pub const LEVEL_LAST: usize = 3;
pub const ANGLE: [i32; 4] = [0, -30, 30, 0];
pub const POSE_OF: [i64; 4] = [0, 1, 3, 2];
pub const MAXREC: usize = 20;
pub const PATCH_BUF: usize = 0xcb1;
pub const ORDER: [i64; 12] = [0, 3, 9, 0xb, 1, 0xa, 8, 2, 4, 6, 5, 7];
pub const SHORT: i64 = 384;
const POSE_BOX_VA: usize = 0x101de720;

fn pass_of(k: i64) -> (usize, usize) {
    match k { 0 => (0, 0), 1 => (0, 2), 2 => (1, 1), 3 => (1, 0), 4 => (1, 2), 5 => (3, 1), 6 => (3, 0), 7 => (3, 2), 8 => (2, 1), 9 => (2, 0), 10 => (2, 2), 11 => (0, 1), _ => (0, 0) }
}

fn cdiv(a: i64, b: i64) -> R<i64> { if b == 0 { Err("division by zero".into()) } else { Ok(a / b) } }
fn fdiv(a: i64, b: i64) -> R<i64> {
    if b == 0 { return Err("division by zero".into()); }
    let q = a / b;
    Ok(if a % b != 0 && ((a < 0) != (b < 0)) { q - 1 } else { q })
}
fn s16(v: i64) -> i64 { v as u16 as i16 as i64 }
fn s32(v: i64) -> i64 { v as u32 as i32 as i64 }
fn round16(v: i64) -> i64 { (v + (((v >> 3) & 0xffff_ffff) >> 28)) >> 4 }

/// The node corner table (12 x 4 int16, Q10) from the cascade table image (va - 0x10000000).
pub type PoseBox = [[i16; 4]; 12];
pub fn pose_box(image: &[u8]) -> R<PoseBox> {
    let o = POSE_BOX_VA - 0x1000_0000;
    let b = image.get(o..o + 96).ok_or("pose_box outside the image")?;
    let mut t = [[0i16; 4]; 12];
    for (i, v) in b.as_chunks::<2>().0.iter().enumerate() { t[i / 4][i % 4] = i16::from_le_bytes([v[0], v[1]]); }
    Ok(t)
}

/// A node (search.Node fields; prev/next are arena indices).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub prev: Option<usize>, pub next: Option<usize>,
    pub y: i64, pub x: i64, pub size: i64, pub score: i64, pub kind: i64, pub pose: i64,
    pub c6: i64, pub c7: i64, pub c8: i64, pub c9: i64, pub group: i64, pub level: i64, pub flag: i64,
}

/// The node arena.
#[derive(Clone, Debug, Default)]
pub struct List { pub n: Vec<Node> }

impl List {
    pub fn new_node(&mut self) -> usize { self.n.push(Node { flag: -1, ..Node::default() }); self.n.len() - 1 }
    pub fn head_of(&self, mut i: usize) -> usize { while let Some(p) = self.n[i].prev { i = p; } i }
    pub fn tail_of(&self, mut i: usize) -> usize { while let Some(p) = self.n[i].next { i = p; } i }
    /// the nodes from the head of `i` to the blank end node, in list order
    pub fn chain(&self, i: usize) -> Vec<&Node> {
        let mut o = vec![]; let mut c = Some(self.head_of(i));
        while let Some(k) = c { o.push(&self.n[k]); c = self.n[k].next; }
        o
    }
    /// 0x1007b7a8
    pub fn count_verified(&self, i: usize) -> usize {
        let mut n = self.head_of(i); let mut k = 0;
        while let Some(nx) = self.n[n].next { if self.n[n].flag == 0 { k += 1; } n = nx; }
        k
    }
    /// 0x1007c7d4: returns the node after n (None when n was the end node)
    fn unlink(&mut self, n: usize) -> Option<usize> {
        let (nxt, prv) = (self.n[n].next, self.n[n].prev);
        match (prv, nxt) {
            (None, Some(x)) => self.n[x].prev = None,
            (None, None) => return None,
            (Some(p), None) => self.n[p].next = None,
            (Some(p), Some(x)) => { self.n[p].next = Some(x); self.n[x].prev = Some(p); }
        }
        nxt
    }
}

/// A candidate list as the cascade passes it: (xs, ys, scores).
pub type Lst = [Vec<i16>; 3];

/// 0x1007a898: one node per entry whose score exceeds thr; returns the new blank end node
pub fn add_nodes(l: &mut List, lst: &Lst, tail: usize, scale: i64, angle: i64, pose: i64, thr: i64, group: i64, level: i64, pb: &PoseBox) -> R<usize> {
    let (xs, ys, sc) = (&lst[0], &lst[1], &lst[2]);
    let mut p6 = tail;
    for i in 0..sc.len() {
        l.n[p6].score = sc[i] as i64;
        let mut p3 = p6;
        if thr < l.n[p6].score {
            p3 = l.new_node();
            let a = cdiv((ys[i] as i64 * 16 + 0x100) * 0x400 + 0x2000, scale)?;
            let b = cdiv((xs[i] as i64 * 16 + 0x100) * 0x400 + 0x2000, scale)?;
            let t = *pb.get(((cdiv(angle, 0x1e)? + 1 + pose * 3) & 0xffff) as usize).ok_or("pose_box index")?;
            let (c9, c7) = (s32(cdiv((t[0] as i64) << 10, scale)? - 8 + b), s32(cdiv((t[1] as i64) << 10, scale)? - 8 + a));
            let (c8, c6) = (s32(cdiv((t[2] as i64) << 10, scale)? - 8 + b), s32(cdiv((t[3] as i64) << 10, scale)? - 8 + a));
            let n = &mut l.n[p6];
            n.flag = -1; n.y = s32(a - 8); n.size = s16(scale); n.x = s32(b - 8); n.group = group; n.level = level;
            n.c9 = c9; n.c7 = c7; n.c8 = c8; n.c6 = c6;
            n.kind = s16(pose * 0x5a + angle); n.pose = pose;
            n.next = Some(p3); l.n[p3].prev = Some(p6);
        }
        p6 = p3;
    }
    Ok(p6)
}

/// 0x1007c83c: drop candidates that lie inside a larger or better neighbour; returns the head
pub fn merge(l: &mut List, mut head: usize) -> R<usize> {
    if l.n[head].next.is_none() { return Ok(head); }
    let mut local10 = head; let mut p6 = head;
    loop {
        let mut p3 = l.head_of(local10);
        if l.n[p3].next.is_some() {
            loop {
                if p3 == p6 {
                    p3 = l.n[p3].next.ok_or("merge: past the end")?;
                } else {
                    let (a, b) = (&l.n[p6], &l.n[p3]);
                    let f1 = a.size as f32 as f64; let f2 = b.size as f32 as f64; let c = 0.5f64;
                    if f1 < ((f2 * c) as f32) as f64 && (((f1 * c) as f32) as f64) < f2 {
                        p3 = l.n[p3].next.ok_or("merge: past the end")?;
                    } else {
                        let dy = round16(a.y - b.y); let dy = if dy == 0 { 0 } else { s32(dy * dy) };
                        let dx = round16(a.x - b.x); let dx = if dx == 0 { 0 } else { s32(dx * dx) };
                        let r = cdiv(0x8000, a.size)? + cdiv(0x8000, b.size)?;
                        let r = if r == 0 { 0 } else { s32(r * r) };
                        if round16(r) <= s32(dy + dx) {
                            p3 = l.n[p3].next.ok_or("merge: past the end")?;
                        } else {
                            let (fa, fb) = (b.flag, a.flag);
                            let lt = a.score < b.score;
                            let drop = match (fa, fb) {
                                (1, 1) | (0, 0) | (-1, -1) => !lt,
                                (1, 0) => true,
                                _ => fa == -1 && fb == 0,
                            };
                            if !drop {
                                p3 = l.n[p3].next.ok_or("merge: past the end")?;
                            } else {
                                p3 = l.unlink(p3).ok_or("merge: unlinked the end node")?;
                                if l.n[p3].prev.is_none() { local10 = p3; }
                            }
                        }
                    }
                }
                if l.n[p3].next.is_none() { break; }
            }
        }
        p6 = l.n[p6].next.ok_or("merge: past the end")?; head = local10;
        if l.n[p6].next.is_none() { break; }
    }
    Ok(head)
}

/// 0x1007caa0: node coordinates from the working size back to the input size
pub fn rescale(l: &mut List, head: usize, scale: i64) -> R<()> {
    let mut n = head;
    let q = |v: i64| -> R<i64> { Ok(s32(cdiv(v * 0x400 + 0x2000, scale)? - 8)) };
    while let Some(nx) = l.n[n].next {
        let m = &mut l.n[n];
        m.y = q(m.y)?; m.x = q(m.x)?; m.size = s16(cdiv(m.size * scale, 1024)?);
        m.c6 = q(m.c6)?; m.c8 = q(m.c8)?; m.c7 = q(m.c7)?; m.c9 = q(m.c9)?;
        n = nx;
    }
    Ok(())
}

/// 0x1007cb78: copy a w x h window (clipped to the image) into buf; returns the clipped (w, h)
fn crop(img: &Grey, x0: i64, y0: i64, w: i64, h: i64, buf: &mut [u8]) -> R<(i64, i64)> {
    let (hh, ww) = (img.h as i64, img.w as i64);
    let (x, y) = (x0.max(0), y0.max(0));
    let (mut w, mut h) = (w, h);
    if ww - 1 < x + w { w = ww - x - 1; }
    if hh - 1 < y + h { h = hh - y - 1; }
    if w > 0 && h > 0 {
        for r in 0..h {
            let s = ((y + r) * ww + x) as usize;
            let src = img.p.get(s..s + w as usize).ok_or("crop source")?;
            buf.get_mut((r * w) as usize..((r + 1) * w) as usize).ok_or("crop larger than the patch buffer")?.copy_from_slice(src);
        }
    }
    Ok((w, h))
}

fn patch_origin(n: &Node) -> (i64, i64) {
    let mut a = n.x * n.size; let mut b = n.size * n.y;
    a += ((a >> 3) & 0xffff_ffff) >> 28; b += ((b >> 3) & 0xffff_ffff) >> 28;
    let f = |v: i64| ((((v >> 13) & 0xffff_ffff) >> 22) + (v >> 4)) >> 10;
    (f(a), f(b))
}

fn level(sets: &[Vec<Grey>], g: i64, lv: i64) -> R<&Grey> {
    if g < 0 || lv < 0 { return Err(format!("set {g} level {lv}")); }
    sets.get(g as usize).and_then(|s| s.get(lv as usize)).ok_or_else(|| format!("set {g} level {lv}"))
}

/// 0x1007d488: second-stage test of every untested node, own level first, then the next and the previous level; returns the verified count
pub fn verify_nodes(l: &mut List, sets: &[Vec<Grey>], head: usize, vt: &verify::Tables) -> R<usize> {
    let mut buf = vec![0u8; PATCH_BUF]; let mut cnt = 0; let mut cur = Some(head);
    while let Some(n) = cur {
        let Some(nxt) = l.n[n].next else { break };
        if l.n[n].flag != -1 {
            if l.n[n].flag == 0 { cnt += 1; }
            cur = Some(nxt); continue;
        }
        l.n[n].flag = 1;
        let nd = l.n[n].clone();
        let img = level(sets, nd.group, nd.level)?;
        let side: i64 = if nd.kind.rem_euclid(0x5a) == 0 { 0x2c } else { 0x39 };
        let (qx, qy) = patch_origin(&nd);
        let attempt = |im: &Grey, x0: i64, y0: i64, buf: &mut [u8]| -> R<Option<i64>> {
            let (w, h) = crop(im, x0, y0, side, side, buf)?;
            if w > 0x20 && h > 0x20 {
                let (r, sc) = verify::check_patch(vt, buf, w as usize, h as usize, nd.pose as i32, nd.kind as i32)?;
                if r == 1 { return Ok(Some(sc.ok_or("accepted without a score")? as i64)); }
            }
            Ok(None)
        };
        let mut found = attempt(img, qx - (side >> 1), qy - (side >> 1), &mut buf)?;
        if found.is_none() {
            let (mut g, mut lv) = (nd.group + 1, nd.level);
            if g == 3 { g = 0; lv += 1; }
            let im2 = level(sets, g, lv)?;
            let x0 = cdiv(qx * im2.w as i64, img.w as i64)? - (side >> 1); let y0 = cdiv(qy * im2.h as i64, img.h as i64)? - (side >> 1);
            found = attempt(im2, x0, y0, &mut buf)?;
            if found.is_none() {
                let (mut g, mut lv) = (nd.group - 1, nd.level);
                if g == -1 { g = 2; lv -= 1; }
                if lv >= 0 {
                    let im3 = level(sets, g, lv)?;
                    let x0 = cdiv(qx * im3.w as i64, img.w as i64)? - (side >> 1); let y0 = cdiv(qy * im3.h as i64, img.h as i64)? - (side >> 1);
                    found = attempt(im3, x0, y0, &mut buf)?;
                }
            }
        }
        if let Some(sc) = found { l.n[n].flag = 0; l.n[n].score = s16(sc); cnt += 1; }
        cur = Some(nxt);
    }
    Ok(cnt)
}

/// A (mh, mw) skin mask, row-major.
#[derive(Clone, Copy)]
pub struct MaskRef<'a> { pub m: &'a [u8], pub mh: i64, pub mw: i64 }

/// the 3-pixel scan grid of one level image: (xs, ys) row-major, restricted to the skin mask
fn candidates(rows: i64, cols: i64, last: bool, mask: Option<MaskRef>) -> R<(Vec<i64>, Vec<i64>)> {
    let off = if last { 0x19 } else { 0x20 };
    let (ymax, xmax) = (rows - off, cols - off);
    let (mut xs, mut ys) = (vec![], vec![]);
    if ymax < 0 || xmax < 0 { return Ok((xs, ys)); }
    for y in (0..=ymax).step_by(3) {
        for x in (0..=xmax).step_by(3) {
            if let Some(m) = mask {
                let my = fdiv(y * (m.mh - 1), rows - 1)?; let mx = fdiv(x * (m.mw - 1), cols - 1)?;
                if !(mx < m.mw && my < m.mh) { continue; }
                if my < 0 || mx < 0 { return Err("mask index below 0".into()); }
                if *m.m.get((my * m.mw + mx) as usize).ok_or("mask index")? == 0 { continue; }
            }
            xs.push(x); ys.push(y);
        }
    }
    Ok((xs, ys))
}

/// neighbours (dy -1..1, dx -1..1, not 0/0) of every entry with score above 9
fn refine_list(xs: &[i16], ys: &[i16], sc: &[i16], ymax: i64, xmax: i64) -> (Vec<i16>, Vec<i16>) {
    let (mut ox, mut oy) = (vec![], vec![]);
    for i in 0..xs.len() {
        if sc[i] <= 9 { continue; }
        for dy in -1..=1i64 {
            for dx in -1..=1i64 {
                if dy == 0 && dx == 0 { continue; }
                let (y, x) = (ys[i] as i64 + dy, xs[i] as i64 + dx);
                if y >= 0 && y <= ymax && x >= 0 && x <= xmax { ox.push(x as i16); oy.push(y as i16); }
            }
        }
    }
    (ox, oy)
}

/// The cascade dispatcher (cascade.dispatch(Levels(levels, first), n, lst, variant, pose, kind)).
pub trait Dispatch {
    fn dispatch(&mut self, levels: &[Level], first: usize, n: usize, lst: [&[i16]; 3], variant: usize, pose: i32, kind: usize) -> R<Lst>;
}

/// cascade.rs as the dispatcher.
pub struct RustCascade<'a> { pub p: &'a Program, pub image: &'a [u8] }
impl Dispatch for RustCascade<'_> {
    fn dispatch(&mut self, levels: &[Level], first: usize, n: usize, lst: [&[i16]; 3], variant: usize, pose: i32, kind: usize) -> R<Lst> {
        cascade::dispatch(self.p, self.image, levels, first, n, lst, variant, pose, kind)
    }
}

/// What search needs besides the images: the dispatcher, the verifier tables and the corner table.
pub struct Ctx<'a> { pub d: &'a mut dyn Dispatch, pub vt: &'a verify::Tables, pub pb: &'a PoseBox }

/// 0x1007be74: scan the pyramid sets, level 3 down to 0, set 2 down to 0, with the two cascade passes; returns the new blank end node
pub fn scan(l: &mut List, cx: &mut Ctx, sets: &[Vec<Grey>], tail: usize, variant: usize, pose: i64, mask: Option<MaskRef>) -> R<usize> {
    if l.n[tail].next.is_some() { return Err("scan: list does not end in a blank node".into()); }
    let angle = ANGLE[variant] as i64; let mut found = 0; let mut head = tail;
    for lev in (0..=3usize).rev() {
        for st in (0..=2usize).rev() {
            if found > 0 { found += 1; if found > 3 { break; } }
            let set = sets.get(st).ok_or("set")?;
            let img = set.get(lev).ok_or("level")?;
            let (rows, cols) = (img.h as i64, img.w as i64);
            let (xs, ys) = candidates(rows, cols, lev == LEVEL_LAST, mask)?;
            let off = if lev == LEVEL_LAST { 0x19 } else { 0x20 };
            let (ymax, xmax) = (rows - off, cols - off);
            let levels: Vec<Level> = (0..3).filter_map(|r| set.get(lev + r)).map(|g| Level { p: &g.p, rows: g.h, stride: g.w }).collect();
            let scale = SCALE_Q10[st] >> lev;
            let xs16: Vec<i16> = xs.iter().map(|&v| v as i16).collect(); let ys16: Vec<i16> = ys.iter().map(|&v| v as i16).collect();
            let z = vec![0i16; xs16.len()];
            let lst = cx.d.dispatch(&levels, lev, lev, [&xs16, &ys16, &z], pose as usize, angle as i32, 0)?;
            if !lst[0].is_empty() {
                head = merge(l, l.head_of(head))?;
                head = add_nodes(l, &lst, l.tail_of(head), scale, angle, pose, 0x50, st as i64, lev as i64, cx.pb)?;
                head = merge(l, l.head_of(head))?;
                let c = verify_nodes(l, sets, l.head_of(head), cx.vt)?; head = l.tail_of(head);
                if c >= 1 && found == 0 { found = 1; }
            }
            let (x2, y2) = refine_list(&lst[0], &lst[1], &lst[2], ymax, xmax);
            let z2 = vec![0i16; x2.len()];
            let l2 = cx.d.dispatch(&levels, lev, lev, [&x2, &y2, &z2], pose as usize, angle as i32, 1)?;
            if !l2[0].is_empty() {
                head = add_nodes(l, &l2, l.tail_of(head), scale, angle, pose, 0x5a, st as i64, lev as i64, cx.pb)?;
                head = merge(l, l.head_of(head))?;
                let c = verify_nodes(l, sets, l.head_of(head), cx.vt)?; head = l.tail_of(head);
                if c >= 1 && found == 0 { found = 1; }
            }
        }
    }
    Ok(l.tail_of(head))
}

/// 0x1007b7d8: the scan passes named by `order` (stops at 0xff or after 12) until one node is verified; returns (list, head)
pub fn search(cx: &mut Ctx, sets: &[Vec<Grey>], scale_q10: i64, order: &[i64], mask: Option<MaskRef>) -> R<(List, usize)> {
    let mut l = List::default();
    let mut tail = l.new_node();
    if !order.is_empty() && order[0] != 0xff {
        let mut k = 0;
        while l.count_verified(tail) == 0 {
            let (a, b) = pass_of(order[k]);
            tail = scan(&mut l, cx, sets, tail, b, POSE_OF[a], mask)?;
            k += 1;
            if k == 12 || *order.get(k).ok_or("order index")? == 0xff { break; }
        }
    }
    let head = l.head_of(tail);
    rescale(&mut l, head, scale_q10)?;
    let head = merge(&mut l, head)?;
    Ok((l, head))
}

/// 0x1007edd4 tail: [cx, cy, w, h, weight] of every verified node, at most MAXREC
pub fn records(l: &List, head: usize) -> R<Vec<[i64; 5]>> {
    let mut out = vec![]; let mut cur = Some(head);
    while let Some(n) = cur {
        let Some(nxt) = l.n[n].next else { break };
        if out.len() >= MAXREC { break; }
        let m = &l.n[n];
        if m.flag == 0 {
            let (mut cx, mut cy) = (round16(m.x + 8), round16(m.y + 8));
            let v = cdiv(0x5000, m.size)?; let d = fdiv(v, 6)?;
            match m.pose { 0 => cy -= d, 2 => cy += d, 1 => cx += d, 3 => cx -= d, _ => {} }
            out.push([cx, cy, v, v, m.score]);
        }
        cur = Some(nxt);
    }
    Ok(out)
}

/// detect.detect(img8 (h, w, 3) u8, order): skin mask, the three-set pyramid, search, records
pub fn detect(cx: &mut Ctx, img8: &[u8], w: usize, h: usize, order: &[i64]) -> R<Vec<[i64; 5]>> {
    let mask = skin::prestage(img8, w, h, 0)?.2;
    if !mask.m.iter().any(|&v| v != 0) { return Ok(vec![]); }
    let sets = detector_input::nodes_from_img8(img8, w, h)?.nodes;
    let s = if h < w { h } else { w };
    if s == 0 { return Err("empty image".into()); }
    let scale = (1024.0 * (SHORT as f64 / s as f64)) as i64;
    let mr = MaskRef { m: &mask.m, mh: mask.rows as i64, mw: mask.cols as i64 };
    let (l, head) = search(cx, &sets, scale, order, Some(mr))?;
    records(&l, head)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(round16(-17), -1); assert_eq!(round16(17), 1); assert_eq!(round16(-16), -1);
        assert_eq!(s16(0x18000), -0x8000); assert_eq!(s32(1 << 31), -(1 << 31));
        assert_eq!(fdiv(-7, 2).unwrap(), -4); assert_eq!(fdiv(7, -2).unwrap(), -4); assert_eq!(fdiv(-6, 3).unwrap(), -2);
        assert_eq!(cdiv(-7, 2).unwrap(), -3); assert!(cdiv(1, 0).is_err());
    }
    #[test]
    fn unlink_and_count() {
        let mut l = List::default();
        let a = l.new_node(); let b = l.new_node(); let c = l.new_node();
        l.n[a].next = Some(b); l.n[b].prev = Some(a); l.n[b].next = Some(c); l.n[c].prev = Some(b);
        l.n[a].flag = 0; l.n[b].flag = 0; l.n[c].flag = 0;
        assert_eq!(l.count_verified(c), 2);
        assert_eq!(l.unlink(a), Some(b)); assert_eq!(l.head_of(c), b);
    }
}
