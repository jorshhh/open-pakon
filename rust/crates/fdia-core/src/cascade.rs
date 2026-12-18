//! The face detector's cascade (task F3): an interpreter for the 80 stage kernels and 8 selectors of FdiaSetup.dll
//! (0x10070360..0x10079b54, 0x100714ec..), and the dispatcher 0x10079c1c (fdia/face/cascade.py `dispatch` / `wrapper`,
//! cascade_c.py `casc_stages`).
//!
//! Nothing Fuji is compiled in: the kernels arrive as the IR bytes of fdia/face/cascade_bytes.py `program()` (kernels.json
//! decoded the way gen_cascade_c.py translates it to C) and the tables as the sparse image `image()` (va - 0x10000000).
//! Semantics are those of cascade.c: uint32 registers with wraparound, stack slots as per-offset uint32 variables with the
//! 11 arguments preloaded, flags = the last cmp/test operands compared as int32, memory through a region table (first
//! region holding the whole access; a store to a read-only region or an access outside every region is an error).
//! The IR is lowered at decode (`lower`) to specialised op forms over one value array; a bad memory access is recorded and raised at the
//! next taken jump, ret or end, so every error still returns Err.

use std::collections::HashMap;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug)]
enum Opd {
    None,
    Reg(u8),
    RegMask(u8, u32),
    Imm(u32),
    Slot(u16),
    SlotMask(u16, u32),
    SlotSx(u16, u8),
    SubSx(u8, u8),
    Mem { size: u8, signed: bool, r1: i8, k1: u32, r2: i8, k2: u32, disp: u32, site: u32 },
}

#[derive(Clone, Copy, Debug)]
struct Op { opc: u8, aux: u8, tgt: u32, d: Opd, a: Opd, b: Opd }


/// The decoded kernels and selectors.
#[derive(Clone, Debug)]
pub struct Program { funcs: Vec<Func>, kernels: HashMap<u32, usize>, selectors: HashMap<u32, usize>, nsites: usize }

fn word(b: &[u8], i: &mut usize) -> R<i32> {
    let o = *i * 4;
    if o + 4 > b.len() { return Err("cascade program truncated".into()); }
    *i += 1;
    Ok(i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]))
}

fn reg(v: i32) -> R<u8> { if (0..8).contains(&v) { Ok(v as u8) } else { Err(format!("register {v}")) } }

fn opd(w: &[i32], nslots: usize, sites: &mut u32) -> R<Opd> {
    let slot = |s: i32| -> R<u16> { if s >= 0 && (s as usize) < nslots { Ok(s as u16) } else { Err(format!("slot {s}")) } };
    Ok(match w[0] {
        0 => Opd::None,
        1 => Opd::Reg(reg(w[1])?),
        2 => Opd::RegMask(reg(w[1])?, w[2] as u32),
        3 => Opd::Imm(w[1] as u32),
        4 => Opd::Slot(slot(w[1])?),
        5 => Opd::SlotMask(slot(w[1])?, w[2] as u32),
        6 => Opd::SlotSx(slot(w[1])?, w[2] as u8),
        7 => Opd::SubSx(reg(w[1])?, w[2] as u8),
        8 => {
            let size = (w[1] & 15) as u8;
            if ![1, 2, 4].contains(&size) { return Err(format!("access size {size}")); }
            let r = |v: i32| -> R<i8> { if v == -1 { Ok(-1) } else { Ok(reg(v)? as i8) } };
            *sites += 1;
            Opd::Mem { size, signed: w[1] & 16 != 0, r1: r(w[2])?, k1: w[3] as u32, r2: r(w[4])?, k2: w[5] as u32, disp: w[6] as u32, site: *sites - 1 }
        }
        k => return Err(format!("operand kind {k}")),
    })
}

impl Program {
    /// decode cascade_bytes.program()
    pub fn decode(b: &[u8]) -> R<Program> {
        let mut i = 0usize;
        if word(b, &mut i)? != 0x5249_4346 || word(b, &mut i)? != 1 { return Err("not a cascade program (FCIR v1)".into()); }
        let n = word(b, &mut i)?;
        let (mut funcs, mut kernels, mut selectors) = (Vec::new(), HashMap::new(), HashMap::new());
        let mut sites = 0u32;
        for _ in 0..n {
            let kind = word(b, &mut i)?;
            let va = word(b, &mut i)? as u32;
            let ns = word(b, &mut i)?;
            if !(0..65536).contains(&ns) { return Err("slot count".into()); }
            let mut init = Vec::with_capacity(ns as usize);
            for _ in 0..ns {
                let k = word(b, &mut i)?;
                if !(-1..11).contains(&k) { return Err(format!("slot argument {k}")); }
                init.push(k);
            }
            let no = word(b, &mut i)?;
            if no < 0 { return Err("op count".into()); }
            let mut ops = Vec::with_capacity(no as usize);
            for _ in 0..no {
                let mut w = [0i32; 24];
                for x in w.iter_mut() { *x = word(b, &mut i)?; }
                let opc = w[0];
                if !(0..12).contains(&opc) { return Err(format!("opcode {opc}")); }
                if (opc == 8 || opc == 9) && !(0..no).contains(&w[2]) { return Err(format!("jump target {}", w[2])); }
                ops.push(Op { opc: opc as u8, aux: w[1] as u8, tgt: w[2].max(0) as u32, d: opd(&w[3..10], ns as usize, &mut sites)?, a: opd(&w[10..17], ns as usize, &mut sites)?, b: opd(&w[17..24], ns as usize, &mut sites)? });
            }
            let fi = funcs.len();
            funcs.push(lower(va, &init, &ops)?);
            if kind == 1 { selectors.insert(va, fi); } else { kernels.insert(va, fi); }
        }
        if i * 4 != b.len() { return Err("cascade program: trailing bytes".into()); }
        Ok(Program { funcs, kernels, selectors, nsites: sites as usize })
    }
    /// kernel addresses, sorted
    pub fn kernel_vas(&self) -> Vec<u32> { let mut v: Vec<u32> = self.kernels.keys().copied().collect(); v.sort(); v }
}

/// Locals of a kernel: registers 0..8, slots 8..8+nslots, the constant zero cell Z (an absent address register). Indices are checked
/// at decode to be < NV, so `v[i & (NV - 1)]` never leaves the array.
const NV: usize = 64;
const Z: u8 = (NV - 1) as u8;

/// A source operand lowered for the interpreter: local, immediate, local & mask, sign-extended local, memory (index into `md`),
/// or an absent operand (reading it is an error).
#[derive(Clone, Copy, Debug)]
enum Src { L(u8), I(u32), LM(u8, u32), LSx(u8, u8), M(u16), Bad }
#[derive(Clone, Copy, Debug)]
enum Dst { L(u8), M(u16), Bad }

/// A memory operand: disp + k1 * v[r1] + k2 * v[r2] (Z for an absent register), size, signedness, its site (region hint).
#[derive(Clone, Copy, Debug)]
struct MD { size: u8, signed: bool, r1: u8, r2: u8, k1: u32, k2: u32, disp: u32, site: u32 }

/// The ops in specialised forms for the common shapes (local/immediate operands, register loads and stores), the generic forms
/// for the rest. Fail(i) raises f.errs[i] when executed (an op cascade.c would reject at run time); End is past the last op.
#[derive(Clone, Copy, Debug)]
enum F {
    MovLL(u8, u8), MovLI(u8, u32), LdL(u8, u16), Ld4(u8, u16), Ld2s(u8, u16), Ld2u(u8, u16), Ld1s(u8, u16), Ld1u(u8, u16), StL(u16, u8), StI(u16, u32),
    AddLLI(u8, u8, u32), AddLLL(u8, u8, u8), SubLLL(u8, u8, u8), LeaL(u8, u16),
    MovLM(u8, u8, u32), MovLSx(u8, u8, u8), StLM(u16, u8, u32), AluLLL(u8, u8, u8, u8), MulLLL(u8, u8, u8), SarLLM(u8, u8, u8, u32),
    CmpLL(u8, u8), CmpLI(u8, u32), TestLL(u8, u8),
    /// cmp/test fused with the jcc after it (that jcc stays in place, as a jump target): sets the flags, jumps or skips it
    CjLL(u8, u8, u8, u32), CjLI(u8, u8, u32, u32), TjLL(u8, u8, u8, u32),
    J(u32), Jcc(u8, u32), Ret,
    Mov(Dst, Src), Lea(Dst, u16), Alu(u8, Dst, Src, Src), Neg(Dst, Src), Sar(Dst, Src, Src), Mul(Dst, Src, Src), Cmp(Src, Src), Test(Src, Src),
    Nop, Fail(u16), End,
}

#[derive(Clone, Debug)]
struct Func { va: u32, init: Vec<(u8, u8)>, ops: Vec<F>, md: Vec<MD>, errs: Vec<String> }

fn lower(va: u32, init: &[i32], src: &[Op]) -> R<Func> {
    let ns = init.len();
    if 8 + ns >= NV { return Err(format!("kernel {va:x}: {ns} slots")); }
    let mut f = Func { va, init: init.iter().enumerate().filter(|(_, k)| **k >= 0).map(|(i, &k)| ((8 + i) as u8, k as u8)).collect(), ops: Vec::new(), md: Vec::new(), errs: Vec::new() };
    let loc = |r: u8| r;
    let slot = |s: u16| (8 + s) as u8;
    let mut mem = |f: &mut Func, o: Opd| -> R<u16> {
        if let Opd::Mem { size, signed, r1, k1, r2, k2, disp, site } = o {
            let rr = |r: i8| if r < 0 { Z } else { r as u8 };
            f.md.push(MD { size, signed, r1: rr(r1), r2: rr(r2), k1, k2, disp, site });
            u16::try_from(f.md.len() - 1).map_err(|_| "too many memory operands".to_string())
        } else { Err("not a memory operand".into()) }
    };
    for op in src {
        let s = |f: &mut Func, o: Opd, mem: &mut dyn FnMut(&mut Func, Opd) -> R<u16>| -> R<Src> { Ok(match o {
            Opd::None => Src::Bad,
            Opd::Reg(r) => Src::L(loc(r)), Opd::RegMask(r, k) => Src::LM(loc(r), k), Opd::Imm(v) => Src::I(v),
            Opd::Slot(s) => Src::L(slot(s)), Opd::SlotMask(s, k) => Src::LM(slot(s), k), Opd::SlotSx(s, b) => Src::LSx(slot(s), b),
            Opd::SubSx(r, b) => Src::LSx(loc(r), b), Opd::Mem { .. } => Src::M(mem(f, o)?),
        }) };
        let d = match op.d { Opd::Reg(r) => Dst::L(loc(r)), Opd::Slot(s) => Dst::L(slot(s)), Opd::Mem { .. } => Dst::M(mem(&mut f, op.d)?), _ => Dst::Bad };
        let fail = |f: &mut Func, e: String| -> R<F> { f.errs.push(e); Ok(F::Fail(u16::try_from(f.errs.len() - 1).map_err(|_| "errors")?)) };
        // an op whose execution raises in cascade.c: reading an absent operand, writing a non-writable one (after the reads)
        let x = match op.opc {
            0 => match (d, s(&mut f, op.a, &mut mem)?) {
                (_, Src::Bad) => fail(&mut f, "read of no operand".into())?,
                (Dst::L(d), Src::L(a)) => F::MovLL(d, a), (Dst::L(d), Src::I(v)) => F::MovLI(d, v), (Dst::L(d), Src::M(m)) => match f.md.get(m as usize).map(|x| (x.size, x.signed)) { Some((4, _)) => F::Ld4(d, m), Some((2, true)) => F::Ld2s(d, m), Some((2, false)) => F::Ld2u(d, m), Some((1, true)) => F::Ld1s(d, m), Some((1, false)) => F::Ld1u(d, m), _ => F::LdL(d, m) },
                (Dst::M(m), Src::L(a)) => F::StL(m, a), (Dst::M(m), Src::I(v)) => F::StI(m, v),
                (Dst::L(d), Src::LM(a, k)) => F::MovLM(d, a, k), (Dst::L(d), Src::LSx(a, b)) => F::MovLSx(d, a, b), (Dst::M(m), Src::LM(a, k)) => F::StLM(m, a, k),
                (d, a) => F::Mov(d, a),
            },
            1 => match (d, op.a) {
                (Dst::L(d), Opd::Mem { .. }) => F::LeaL(d, mem(&mut f, op.a)?),
                (d, Opd::Mem { .. }) => F::Lea(d, mem(&mut f, op.a)?),
                _ => fail(&mut f, "lea operand".into())?,
            },
            2..=7 => {
                let a = s(&mut f, op.a, &mut mem)?;
                let b = s(&mut f, op.b, &mut mem)?;
                if matches!(a, Src::Bad) || matches!(b, Src::Bad) && op.opc != 3 { fail(&mut f, "read of no operand".into())? }
                else { match op.opc {
                    2 => match (op.aux, d, a, b) {
                        (k, _, _, _) if k > 4 => fail(&mut f, format!("alu {k}"))?,
                        (0, Dst::L(d), Src::L(a), Src::I(v)) => F::AddLLI(d, a, v),
                        (1, Dst::L(d), Src::L(a), Src::I(v)) => F::AddLLI(d, a, 0u32.wrapping_sub(v)),
                        (0, Dst::L(d), Src::L(a), Src::L(b)) => F::AddLLL(d, a, b),
                        (1, Dst::L(d), Src::L(a), Src::L(b)) => F::SubLLL(d, a, b),
                        (k, Dst::L(d), Src::L(a), Src::L(b)) => F::AluLLL(k, d, a, b),
                        (k, d, a, b) => F::Alu(k, d, a, b),
                    },
                    3 => F::Neg(d, a),
                    4 => match (d, a, b) { (Dst::L(d), Src::L(a), Src::LM(c, k)) => F::SarLLM(d, a, c, k), (Dst::L(d), Src::L(a), Src::L(c)) => F::SarLLM(d, a, c, !0), _ => F::Sar(d, a, b) },
                    5 => match (d, a, b) { (Dst::L(d), Src::L(a), Src::L(b)) => F::MulLLL(d, a, b), _ => F::Mul(d, a, b) },
                    6 => match (a, b) { (Src::L(a), Src::L(b)) => F::CmpLL(a, b), (Src::L(a), Src::I(v)) => F::CmpLI(a, v), (a, b) => F::Cmp(a, b) },
                    _ => match (a, b) { (Src::L(a), Src::L(b)) => F::TestLL(a, b), (a, b) => F::Test(a, b) },
                } }
            }
            8 => F::J(op.tgt),
            9 => if op.aux <= 5 { F::Jcc(op.aux, op.tgt) } else { fail(&mut f, format!("jcc {}", op.aux))? },
            10 => F::Ret,
            _ => F::Nop,
        };
        f.ops.push(x);
    }
    f.ops.push(F::End);
    for i in 0..f.ops.len() - 1 {
        if let F::Jcc(c, t) = f.ops[i + 1] {
            f.ops[i] = match f.ops[i] { F::CmpLL(a, b) => F::CjLL(c, a, b, t), F::CmpLI(a, x) => F::CjLI(c, a, x, t), F::TestLL(a, b) => F::TjLL(c, a, b, t), o => o };
        }
    }
    Ok(f)
}

/// A region as the interpreter sees it: read-only or writable bytes.
enum RB<'r> { R(&'r [u8]), W(&'r mut [u8]) }
impl RB<'_> {
    #[inline(always)]
    fn r(&self) -> &[u8] { match self { RB::R(b) => b, RB::W(b) => b } }
}

/// A memory region: base address, bytes, writable.
pub struct Region<'a> { pub base: u32, pub buf: Buf<'a>, pub w: bool }
pub enum Buf<'a> { B(&'a [u8]), V(Vec<u8>) }
impl Region<'_> {
    fn bytes(&self) -> &[u8] { match &self.buf { Buf::B(b) => b, Buf::V(v) => v } }
    pub fn into_vec(self) -> Vec<u8> { match self.buf { Buf::B(b) => b.to_vec(), Buf::V(v) => v } }
}

/// the region table with one cached region per load/store site, as cascade.c's SC[]. A bad access sets `err` (the load reads 0,
/// the store is dropped); exec raises it at the next taken jump or ret, before anything leaves the kernel.
struct Mem<'r> { regs: Vec<(u32, RB<'r>)>, hints: Vec<u16>, err: Option<String> }

impl<'r> Mem<'r> {
    fn new<'a: 'r>(regs: &'r mut [Region<'a>], nsites: usize) -> Self {
        let regs = regs.iter_mut().map(|r| (r.base, match (&mut r.buf, r.w) { (Buf::V(v), true) => RB::W(&mut v[..]), (Buf::V(v), false) => RB::R(&v[..]), (Buf::B(b), _) => RB::R(b) })).collect();
        Mem { regs, hints: vec![0; nsites], err: None }
    }
    #[inline(always)]
    fn load(&mut self, a: u32, size: u8, signed: bool, site: u32) -> u32 {
        let h = self.hints.get(site as usize).copied().unwrap_or(0) as usize;
        if let Some((b, rb)) = self.regs.get(h) && a >= *b {
            let o = (a - b) as usize;
            let s = rb.r();
            match size {
                4 => if let Some(x) = s.get(o..o + 4) { return u32::from_le_bytes([x[0], x[1], x[2], x[3]]); },
                2 => if let Some(x) = s.get(o..o + 2) { let v = u16::from_le_bytes([x[0], x[1]]); return if signed { v as i16 as i32 as u32 } else { v as u32 }; },
                _ => if let Some(&x) = s.get(o) { return if signed { x as i8 as i32 as u32 } else { x as u32 }; },
            }
        }
        self.load_slow(a, size, signed, site)
    }
    #[inline(always)]
    fn store(&mut self, a: u32, size: u8, v: u32, site: u32) {
        let h = self.hints.get(site as usize).copied().unwrap_or(0) as usize;
        if let Some((b, RB::W(s))) = self.regs.get_mut(h) && a >= *b {
            let o = (a - *b) as usize;
            let n = size as usize;
            if let Some(x) = s.get_mut(o..o + n) { x.copy_from_slice(&v.to_le_bytes()[..n]); return; }
        }
        self.store_slow(a, size, v, site)
    }
    /// the first region holding [a, a + sz): hint it for the site; None (and err set) if there is none or a store hits a read-only one
    #[cold]
    #[inline(never)]
    fn scan(&mut self, a: u32, sz: u8, w: bool, site: u32) -> Option<usize> {
        let e = a as u64 + sz as u64;
        for (i, (b, rb)) in self.regs.iter().enumerate() {
            if a >= *b && e <= *b as u64 + rb.r().len() as u64 {
                if w && !matches!(rb, RB::W(_)) { break; }
                if let Some(h) = self.hints.get_mut(site as usize) { *h = i as u16; }
                return Some(i);
            }
        }
        if self.err.is_none() { self.err = Some(format!("{} address {a:#x}", if w { "store to unmapped or read-only" } else { "load from unmapped" })); }
        None
    }
    #[cold]
    #[inline(never)]
    fn load_slow(&mut self, a: u32, size: u8, signed: bool, site: u32) -> u32 {
        match self.scan(a, size, false, site) { Some(_) => self.load(a, size, signed, site), None => 0 }
    }
    #[cold]
    #[inline(never)]
    fn store_slow(&mut self, a: u32, size: u8, v: u32, site: u32) {
        if self.scan(a, size, true, site).is_some() { self.store(a, size, v, site) }
    }
}

#[inline(always)]
fn sx(v: u32, bits: u8) -> u32 { if bits == 8 { v as u8 as i8 as i32 as u32 } else { v as u16 as i16 as i32 as u32 } }

#[inline(always)]
fn cond(c: u8, fa: i32, fb: i32) -> bool { match c { 0 => fa < fb, 1 => fa >= fb, 2 => fa <= fb, 3 => fa > fb, 4 => fa == fb, _ => fa != fb } }

fn exec(f: &Func, args: &[i32; 11], m: &mut Mem) -> R<i32> {
    let mut v = [0u32; NV];
    for &(i, k) in &f.init { v[i as usize & (NV - 1)] = args.get(k as usize).copied().unwrap_or(0) as u32; }
    let md = &f.md[..];
    macro_rules! g { ($i:expr) => { v[$i as usize & (NV - 1)] } }
    macro_rules! ad { ($d:expr) => {{ let d = $d; d.disp.wrapping_add(d.k1.wrapping_mul(g!(d.r1))).wrapping_add(d.k2.wrapping_mul(g!(d.r2))) }} }
    macro_rules! ld { ($mi:expr) => {{ match md.get($mi as usize) { Some(d) => { let a = ad!(d); m.load(a, d.size, d.signed, d.site) } None => return Err("memory operand".into()) } }} }
    macro_rules! lds { ($mi:expr, $n:literal, $sg:literal) => {{ match md.get($mi as usize) { Some(d) => { let a = ad!(d); m.load(a, $n, $sg, d.site) } None => return Err("memory operand".into()) } }} }
    macro_rules! st { ($mi:expr, $x:expr) => {{ let x = $x; match md.get($mi as usize) { Some(d) => { let a = ad!(d); m.store(a, d.size, x, d.site) } None => return Err("memory operand".into()) } }} }
    macro_rules! rd { ($o:expr) => { match $o { Src::L(i) => g!(i), Src::I(x) => x, Src::LM(i, k) => g!(i) & k, Src::LSx(i, b) => sx(g!(i), b), Src::M(mi) => ld!(mi), Src::Bad => return Err("read of no operand".into()) } } }
    macro_rules! wr { ($o:expr, $x:expr) => {{ let x = $x; match $o { Dst::L(i) => g!(i) = x, Dst::M(mi) => st!(mi, x), Dst::Bad => return Err("write to a non-writable operand".into()) } }} }
    macro_rules! chk { () => { if let Some(e) = m.err.take() { return Err(e); } } }
    let (mut fa, mut fb) = (0i32, 0i32);
    let ops = &f.ops[..];
    let mut pc = 0usize;
    loop {
        let Some(&op) = ops.get(pc) else { return Err(format!("kernel {:x}: jump out of range", f.va)) };
        pc += 1;
        match op {
            F::MovLL(d, a) => g!(d) = g!(a),
            F::MovLI(d, x) => g!(d) = x,
            F::LdL(d, mi) => g!(d) = ld!(mi),
            F::Ld4(d, mi) => g!(d) = lds!(mi, 4, false),
            F::Ld2s(d, mi) => g!(d) = lds!(mi, 2, true),
            F::Ld2u(d, mi) => g!(d) = lds!(mi, 2, false),
            F::Ld1s(d, mi) => g!(d) = lds!(mi, 1, true),
            F::Ld1u(d, mi) => g!(d) = lds!(mi, 1, false),
            F::StL(mi, a) => st!(mi, g!(a)),
            F::StI(mi, x) => st!(mi, x),
            F::MovLM(d, a, k) => g!(d) = g!(a) & k,
            F::MovLSx(d, a, b) => g!(d) = sx(g!(a), b),
            F::StLM(mi, a, k) => st!(mi, g!(a) & k),
            F::AluLLL(k, d, a, b) => { let (x, y) = (g!(a), g!(b)); g!(d) = match k { 0 => x.wrapping_add(y), 1 => x.wrapping_sub(y), 2 => x ^ y, 3 => x & y, _ => x | y } }
            F::MulLLL(d, a, b) => g!(d) = g!(a).wrapping_mul(g!(b)),
            F::SarLLM(d, a, c, k) => g!(d) = ((g!(a) as i32) >> (g!(c) & k & 31)) as u32,
            F::AddLLI(d, a, x) => g!(d) = g!(a).wrapping_add(x),
            F::AddLLL(d, a, b) => g!(d) = g!(a).wrapping_add(g!(b)),
            F::SubLLL(d, a, b) => g!(d) = g!(a).wrapping_sub(g!(b)),
            F::LeaL(d, mi) => g!(d) = match md.get(mi as usize) { Some(x) => ad!(x), None => return Err("memory operand".into()) },
            F::CmpLL(a, b) => { fa = g!(a) as i32; fb = g!(b) as i32; }
            F::CmpLI(a, x) => { fa = g!(a) as i32; fb = x as i32; }
            F::TestLL(a, b) => { fa = (g!(a) & g!(b)) as i32; fb = 0; }
            F::CjLL(c, a, b, t) => { fa = g!(a) as i32; fb = g!(b) as i32; if cond(c, fa, fb) { pc = t as usize; chk!(); } else { pc += 1; } }
            F::CjLI(c, a, x, t) => { fa = g!(a) as i32; fb = x as i32; if cond(c, fa, fb) { pc = t as usize; chk!(); } else { pc += 1; } }
            F::TjLL(c, a, b, t) => { fa = (g!(a) & g!(b)) as i32; fb = 0; if cond(c, fa, fb) { pc = t as usize; chk!(); } else { pc += 1; } }
            F::J(t) => { pc = t as usize; chk!(); }
            F::Jcc(c, t) => {
                if cond(c, fa, fb) { pc = t as usize; chk!(); }
            }
            F::Ret => { chk!(); return Ok(v[0] as i32); }
            F::Mov(d, a) => { let x = rd!(a); wr!(d, x) }
            F::Lea(d, mi) => { let x = match md.get(mi as usize) { Some(x) => ad!(x), None => return Err("memory operand".into()) }; wr!(d, x) }
            F::Alu(k, d, a, b) => { let (x, y) = (rd!(a), rd!(b)); wr!(d, match k { 0 => x.wrapping_add(y), 1 => x.wrapping_sub(y), 2 => x ^ y, 3 => x & y, _ => x | y }) }
            F::Neg(d, a) => { let x = rd!(a); wr!(d, 0u32.wrapping_sub(x)) }
            F::Sar(d, a, b) => { let (x, c) = (rd!(a), rd!(b)); wr!(d, ((x as i32) >> (c & 31)) as u32) }
            F::Mul(d, a, b) => { let (x, y) = (rd!(a), rd!(b)); wr!(d, x.wrapping_mul(y)) }
            F::Cmp(a, b) => { fa = rd!(a) as i32; fb = rd!(b) as i32; }
            F::Test(a, b) => { fa = (rd!(a) & rd!(b)) as i32; fb = 0; }
            F::Nop => {}
            F::Fail(i) => { chk!(); return Err(f.errs.get(i as usize).cloned().unwrap_or_default()); }
            F::End => { chk!(); return Err(format!("kernel {:x} runs past its end", f.va)); }
        }
    }
}

/// One kernel call over the given regions (the table image is appended as the last region, at 0x10000000, read-only):
/// cascade_c.run(kernel_va, args, regions). Returns eax and the regions (with the writable ones changed).
pub fn run<'a>(p: &Program, image: &'a [u8], va: u32, args: &[i32; 11], mut regs: Vec<Region<'a>>) -> R<(i32, Vec<Region<'a>>)> {
    let fi = *p.kernels.get(&va).ok_or_else(|| format!("no kernel {va:x}"))?;
    regs.push(Region { base: 0x1000_0000, buf: Buf::B(image), w: false });
    let r = exec(&p.funcs[fi], args, &mut Mem::new(&mut regs, p.nsites))?;
    regs.pop();
    Ok((r, regs))
}

/// cascade.selector(sel_va, b0, b1): the kernel address the selector stores, None for a null pointer
pub fn selector(p: &Program, image: &[u8], sel_va: u32, b0: i32, b1: i32) -> R<Option<u32>> {
    let fi = *p.selectors.get(&sel_va).ok_or_else(|| format!("no selector {sel_va:x}"))?;
    let mut regs = vec![Region { base: 0x3000_0000, buf: Buf::V(vec![0; 4]), w: true }, Region { base: 0x1000_0000, buf: Buf::B(image), w: false }];
    let mut a = [0i32; 11];
    a[0] = b0; a[1] = b1; a[2] = 0x3000_0000;
    exec(&p.funcs[fi], &a, &mut Mem::new(&mut regs, p.nsites))?;
    let b = regs[0].bytes();
    let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    Ok(if v == 0 { None } else { Some(v) })
}

const WRAP: [(&str, u32); 8] = [("a098", 0x100714ec), ("a198", 0x100788f0), ("a298", 0x100762ac), ("a398", 0x10073aec), ("a498", 0x100727e4), ("a598", 0x10074ed8), ("a698", 0x100775c4), ("a798", 0x10079b54)];

fn wrap_sel(key: &str) -> u32 { WRAP.iter().find(|w| w.0 == key).map(|w| w.1).unwrap_or(0) }

/// (stage, thr, wtab) table addresses, stage counts (kind 0, 1) and wrappers per variant, for pose 0 / +30 / -30 (cascade.py)
type PoseTables = ((u32, u32, u32), [usize; 2], [&'static str; 4]);
fn pose_tables(pose: i32) -> R<PoseTables> {
    match pose {
        0 => Ok(((0x101c2aa0, 0x101c0340, 0x101a7a40), [200, 1006], ["a098", "a398", "a298", "a198"])),
        30 => Ok(((0x101dd820, 0x101db2a0, 0x101c3ba0), [200, 960], ["a498", "a598", "a698", "a798"])),
        -30 => Ok(((0x101dd820, 0x101db2a0, 0x101c3ba0), [200, 960], ["a098", "a398", "a298", "a198"])),
        _ => Err(format!("pose {pose}")),
    }
}

fn table(image: &[u8], va: u32, n: usize) -> R<&[u8]> {
    let o = (va - 0x1000_0000) as usize;
    image.get(o..o + n).ok_or_else(|| format!("table {va:x} outside the image"))
}

/// A pyramid level as the cascade sees it: rows x stride u8.
#[derive(Clone, Copy)]
pub struct Level<'a> { pub p: &'a [u8], pub rows: usize, pub stride: usize }

/// cascade.dispatch(Levels(levels, first), n, lst, variant, pose, kind) (cascade_c.dispatch): the compacted list [a0, a1, a2].
pub fn dispatch(p: &Program, image: &[u8], levels: &[Level], first: usize, n: usize, lst: [&[i16]; 3], variant: usize, pose: i32, kind: usize) -> R<[Vec<i16>; 3]> {
    let ((stage, thr, wt), counts, wraps) = pose_tables(pose)?;
    if kind > 1 || variant > 3 { return Err(format!("kind {kind} variant {variant}")); }
    let ns = counts[kind];
    let sel = wrap_sel(wraps[variant]);
    let st = table(image, stage, 4 * ns)?;
    let th = table(image, thr, 10 * ns)?;
    let wb = table(image, wt, 100 * ns)?;
    let cnt0 = lst[0].len();
    if lst[1].len() != cnt0 || lst[2].len() != cnt0 { return Err("list arrays of different lengths".into()); }
    // Levels: desc (base, rows, stride); absent levels (0, 0, 0); each image + 16 zero bytes at page-aligned bases from 0x40000000
    let mut regs: Vec<Region> = Vec::new();
    let mut desc = vec![(0u32, 0i32, 0i32); first];
    let mut base: u64 = 0x4000_0000;
    for l in levels {
        if l.p.len() != l.rows * l.stride { return Err("level size".into()); }
        let mut b = Vec::with_capacity(l.p.len() + 16);
        b.extend_from_slice(l.p); b.extend_from_slice(&[0; 16]);
        if base + b.len() as u64 > 0x5f00_0000 { return Err("levels too large for the address map".into()); }
        desc.push((base as u32, l.rows as i32, l.stride as i32));
        let len = b.len() as u64;
        regs.push(Region { base: base as u32, buf: Buf::V(b), w: false });
        base += (len + 0xfff) & !0xfff;
    }
    let mut cols = [0i32; 9];
    for r in 0..3 {
        let d = desc.get(n + r).copied().unwrap_or((0, 0, 0));
        cols[r] = d.0 as i32; cols[3 + r] = d.1; cols[6 + r] = d.2;
    }
    let lb: u32 = 0x2000_0000;
    let cap = cnt0.max(1) * 2 + 16;
    let mut ls = Vec::with_capacity(16);
    for k in 0..3u32 { ls.extend_from_slice(&(lb + 0x10_0000 * (k + 1)).to_le_bytes()); }
    ls.extend_from_slice(&(cnt0 as u32).to_le_bytes());
    let nl = regs.len();
    regs.push(Region { base: 0x5f00_0000, buf: Buf::B(th), w: false });
    regs.push(Region { base: 0x5f80_0000, buf: Buf::B(wb), w: false });
    regs.push(Region { base: lb, buf: Buf::V(ls), w: true });
    regs.push(Region { base: lb + 0x10000, buf: Buf::V(cols.iter().flat_map(|c| c.to_le_bytes()).collect()), w: false });
    for (k, src) in lst.iter().enumerate() {
        let mut a = vec![0u8; cap];
        for (j, v) in src.iter().enumerate() { a[2 * j..2 * j + 2].copy_from_slice(&v.to_le_bytes()); }
        regs.push(Region { base: lb + 0x10_0000 * (k as u32 + 1), buf: Buf::V(a), w: true });
    }
    regs.push(Region { base: 0x1000_0000, buf: Buf::B(image), w: false });
    // kernel of every stage first (cascade_c.wrapper: a null or unknown kernel anywhere raises)
    let mut cache: HashMap<(u8, u8), usize> = HashMap::new();
    let mut kidx = Vec::with_capacity(ns);
    for i in 0..ns {
        let (b0, b1) = (st[4 * i], st[4 * i + 1]);
        let fi = match cache.get(&(b0, b1)) {
            Some(&f) => f,
            None => {
                let kv = selector(p, image, sel, b0 as i32, b1 as i32)?.ok_or_else(|| format!("selector {sel:x} ({b0}, {b1}) is null"))?;
                let f = *p.kernels.get(&kv).ok_or_else(|| format!("no kernel {kv:x}"))?;
                cache.insert((b0, b1), f);
                f
            }
        };
        kidx.push(fi);
    }
    let cb = lb + 0x10000;
    let mut cnt = cnt0 as i32;
    let ls_i = nl + 2;
    {
        let mut m = Mem::new(&mut regs, p.nsites);
        for i in 0..ns {
            if let Some((_, RB::W(b))) = m.regs.get_mut(ls_i) { b[12..16].copy_from_slice(&(cnt as u32).to_le_bytes()); }
            let a = [st[4 * i] as i32, i as i32, st[4 * i + 3] as i32, st[4 * i + 2] as i32, cb as i32, (cb + 24) as i32, (cb + 12) as i32, lb as i32, 1, 0x5f00_0000, 0x5f80_0000];
            cnt = exec(&p.funcs[kidx[i]], &a, &mut m)?;
            if cnt == 0 { break; }
        }
    }
    if cnt < 0 || 2 * cnt as usize > cap { return Err(format!("cascade count {cnt}")); }
    let c = cnt as usize;
    let out = |k: usize| -> Vec<i16> { let b = regs[nl + 4 + k].bytes(); (0..c).map(|j| i16::from_le_bytes([b[2 * j], b[2 * j + 1]])).collect() };
    Ok([out(0), out(1), out(2)])
}
