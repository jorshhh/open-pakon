//! What the DLL hosts share: mapping the image, binding the imports to
//! stubs, reading arguments and calling a function until it returns; the
//! x87 helpers; and the machine both `PakonIMAu.dll` hosts run in (the
//! Ansel scene balance, `sba.rs`, and PSI 2.4's KCDFS, `kcdfs.rs`): its
//! memory layout, bump heap and C runtime stubs.

use std::collections::HashMap;
use std::path::Path;

use unicorn_engine::{Arch, Mode, Prot, RegisterX86, Unicorn};

use crate::pe::{align, Pe};

/// Host state that can carry a fault out of a hook (hooks cannot return
/// errors: they record one and stop the emulation).
pub(crate) trait Host {
    fn fault(&mut self) -> &mut Option<String>;
}

pub(crate) fn uc_err(e: unicorn_engine::uc_error) -> String {
    format!("unicorn: {e:?}")
}

/// Map the image at its preferred base: headers, then each section.
pub(crate) fn map_image<D>(uc: &mut Unicorn<D>, pe: &Pe) -> Result<(), String> {
    let base = pe.image_base as u64;
    uc.mem_map(base, align(pe.size_of_image as u64, 0x1000), Prot::ALL).map_err(uc_err)?;
    uc.mem_write(base, &pe.headers).map_err(uc_err)?;
    for (va, data) in &pe.sections {
        uc.mem_write(base + *va as u64, data).map_err(uc_err)?;
    }
    Ok(())
}

/// Point every import at a 16-byte stub at `stub_base + 0x10 n` holding
/// `code(name)`. Returns stub address -> import name.
pub(crate) fn bind_imports<D>(
    uc: &mut Unicorn<D>,
    pe: &Pe,
    stub_base: u32,
    code: impl Fn(&str) -> Vec<u8>,
) -> Result<HashMap<u32, String>, String> {
    let mut stubs = HashMap::new();
    for (n, (name, iat)) in pe.imports.iter().enumerate() {
        let addr = stub_base + 0x10 * n as u32;
        uc.mem_write(*iat as u64, &addr.to_le_bytes()).map_err(uc_err)?;
        uc.mem_write(addr as u64, &code(name)).map_err(uc_err)?;
        stubs.insert(addr, name.clone());
    }
    Ok(stubs)
}

pub(crate) fn read<D>(uc: &Unicorn<D>, addr: u32, n: usize) -> Vec<u8> {
    uc.mem_read_as_vec(addr as u64, n).unwrap_or_else(|_| vec![0; n])
}

pub(crate) fn u32_at<D>(uc: &Unicorn<D>, addr: u32) -> u32 {
    let mut b = [0u8; 4];
    let _ = uc.mem_read(addr as u64, &mut b);
    u32::from_le_bytes(b)
}

pub(crate) fn esp<D>(uc: &Unicorn<D>) -> u32 {
    uc.reg_read(RegisterX86::ESP).unwrap_or(0) as u32
}

/// Argument `i` of the function whose return address is at [ESP].
pub(crate) fn arg<D>(uc: &Unicorn<D>, i: u32) -> u32 {
    u32_at(uc, esp(uc) + 4 + 4 * i)
}

/// Call `func(args...)` with a return address of `ret_magic` (a `hlt`) on a
/// fresh frame just under `stack_top`; returns EAX.
pub(crate) fn call<D: Host>(uc: &mut Unicorn<D>, func: u32, args: &[u32], stack_top: u32, ret_magic: u32) -> Result<u32, String> {
    let mut frame = ret_magic.to_le_bytes().to_vec();
    for a in args {
        frame.extend_from_slice(&a.to_le_bytes());
    }
    let esp = stack_top - 0x1000 - frame.len() as u32;
    uc.mem_write(esp as u64, &frame).map_err(uc_err)?;
    uc.reg_write(RegisterX86::ESP, esp as u64).map_err(uc_err)?;
    let r = uc.emu_start(func as u64, ret_magic as u64, 0, 0);
    if let Some(e) = uc.get_data_mut().fault().take() {
        return Err(e);
    }
    if let Err(e) = r {
        return Err(format!("emulation fault at {:#x}: {e:?}", uc.reg_read(RegisterX86::EIP).unwrap_or(0)));
    }
    Ok(uc.reg_read(RegisterX86::EAX).map_err(uc_err)? as u32)
}

pub(crate) fn set_eax<D>(uc: &mut Unicorn<D>, v: u32) {
    let _ = uc.reg_write(RegisterX86::EAX, v as u64);
}

/// Stop the emulation with an error (hooks cannot return one).
pub(crate) fn fail<D: Host>(uc: &mut Unicorn<D>, msg: String) {
    *uc.get_data_mut().fault() = Some(msg);
    let _ = uc.emu_stop();
}

// -- x87 80-bit values -----------------------------------------------------------

/// An x87 register (10 bytes, mantissa then sign/exponent) as the nearest
/// f64 (`_f80_to_float`).
pub(crate) fn f80_to_f64(b: &[u8]) -> f64 {
    let mant = u64::from_le_bytes(b[..8].try_into().unwrap());
    let se = u16::from_le_bytes([b[8], b[9]]);
    let (neg, exp) = (se >> 15 != 0, (se & 0x7FFF) as i32);
    if exp == 0 && mant == 0 {
        return if neg { -0.0 } else { 0.0 };
    }
    if exp == 0x7FFF {
        return if mant << 1 != 0 {
            f64::NAN
        } else if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let x = ldexp(mant as f64, exp - 16383 - 63);
    if neg {
        -x
    } else {
        x
    }
}

fn ldexp(mut x: f64, mut e: i32) -> f64 {
    while e > 1000 {
        x *= 2f64.powi(1000);
        e -= 1000;
    }
    while e < -1000 {
        x *= 2f64.powi(-1000);
        e += 1000;
    }
    x * 2f64.powi(e)
}

pub(crate) fn f64_to_f80(x: f64) -> [u8; 10] {
    let (mant, se): (u64, u16) = if x == 0.0 {
        (0, if x.is_sign_negative() { 0x8000 } else { 0 })
    } else if x.is_nan() {
        (3 << 62, 0x7FFF)
    } else if x.is_infinite() {
        (1 << 63, if x < 0.0 { 0xFFFF } else { 0x7FFF })
    } else {
        // |x| = m 2^e with 0.5 <= m < 1 (frexp)
        let bits = x.abs().to_bits();
        let (mut e, mut frac) = (((bits >> 52) & 0x7FF) as i32, bits & ((1 << 52) - 1));
        if e == 0 {
            // subnormal: normalise
            let shift = frac.leading_zeros() as i32 - 11;
            frac <<= shift;
            e = 1 - shift;
            frac &= (1 << 52) - 1;
        }
        let m = (1u64 << 63) | (frac << 11);
        let exp = (e - 1023 + 16383) as u16;
        (m, exp | if x < 0.0 { 0x8000 } else { 0 })
    };
    let mut b = [0u8; 10];
    b[..8].copy_from_slice(&mant.to_le_bytes());
    b[8..].copy_from_slice(&se.to_le_bytes());
    b
}

/// x87 register ST(i) as an f64.
pub(crate) fn st<D>(uc: &Unicorn<D>, i: i32) -> f64 {
    let r = RegisterX86::ST0 as i32 + i;
    uc.reg_read_long(r).map(|b| f80_to_f64(&b)).unwrap_or(f64::NAN)
}

pub(crate) fn set_st<D>(uc: &Unicorn<D>, i: i32, x: f64) {
    let _ = uc.reg_write_long(RegisterX86::ST0 as i32 + i, &f64_to_f80(x));
}

// -- the PakonIMAu.dll machine (sba.rs, kcdfs.rs) ---------------------------------

const STUB_BASE: u32 = 0x7F00_0000;
const STUB_SPAN: u32 = 0x0100_0000;
const STACK_TOP: u32 = 0x7E00_0000;
const STACK_SIZE: u32 = 0x0080_0000;
const HEAP_BASE: u32 = 0x6000_0000;
const HEAP_SIZE: u32 = 0x1000_0000;
const RET_MAGIC: u32 = 0x7F7F_FFF0;
/// The f64 a floor/ceil/atof stub loads.
pub(crate) const SCRATCH: u32 = STUB_BASE + 0x00F0_1000;

/// What every `PakonIMAu.dll` host keeps: the import stubs, the bump heap's
/// top and a fault to report.
#[derive(Default)]
pub(crate) struct AnselState {
    stubs: HashMap<u32, String>,
    heap: u32,
    fault: Option<String>,
}

pub(crate) trait AnselHost: Host {
    fn ansel(&self) -> &AnselState;
    fn ansel_mut(&mut self) -> &mut AnselState;
}

impl Host for AnselState {
    fn fault(&mut self) -> &mut Option<String> {
        &mut self.fault
    }
}

impl AnselState {
    /// The bump heap's top, to return to with `set_heap` (one picture's scratch).
    pub(crate) fn heap(&self) -> u32 {
        self.heap
    }

    pub(crate) fn set_heap(&mut self, top: u32) {
        self.heap = top;
    }

    /// Every stub address with its import name.
    pub(crate) fn stub_names(&self) -> Vec<(u32, String)> {
        self.stubs.iter().map(|(a, n)| (*a, n.clone())).collect()
    }
}

impl AnselHost for AnselState {
    fn ansel(&self) -> &AnselState {
        self
    }
    fn ansel_mut(&mut self) -> &mut AnselState {
        self
    }
}

/// The import a stub address stands for.
pub(crate) fn stub_name<D: AnselHost>(uc: &Unicorn<D>, addr: u32) -> Option<String> {
    uc.get_data().ansel().stubs.get(&addr).cloned()
}

/// The code at each import's stub. The hook runs before it and leaves the
/// x87 stack as the instructions expect: `_CIpow` and `_ftol` pop one
/// value, floor/ceil/atof push the result the hook put at SCRATCH.
fn stub_code(name: &str) -> Vec<u8> {
    match name {
        "_CIpow" | "_ftol" => vec![0xDD, 0xD8, 0xC3], // fstp st(0); ret
        "floor" | "ceil" | "atof" => {
            let mut v = vec![0xDD, 0x05]; // fld qword [SCRATCH]; ret
            v.extend_from_slice(&SCRATCH.to_le_bytes());
            v.push(0xC3);
            v
        }
        _ => vec![0xC3], // ret (cdecl: the caller cleans)
    }
}

/// `n` bytes (at least 1) from the bump heap, zeroed or holding `data`.
/// Nothing is freed: one machine per roll.
pub(crate) fn bump<D: AnselHost>(uc: &mut Unicorn<D>, n: u32, data: Option<&[u8]>) -> Result<u32, String> {
    let st = uc.get_data_mut().ansel_mut();
    let p = (st.heap + 15) & !15;
    st.heap = p + n.max(1);
    if st.heap > HEAP_BASE + HEAP_SIZE - 0x40000 {
        return Err("emulated heap exhausted".into());
    }
    match data {
        Some(d) => uc.mem_write(p as u64, d),
        None => uc.mem_write(p as u64, &vec![0u8; n.max(1) as usize]),
    }
    .map_err(uc_err)?;
    Ok(p)
}

/// What a C runtime stub did.
pub(crate) enum Crt {
    /// Returned this in EAX.
    Eax(u32),
    /// Left its result on the x87 stack or at SCRATCH.
    Done,
    /// Not a C runtime import this module knows.
    Unknown,
}

/// The C runtime imports both hosts need: memory, setjmp/longjmp and the
/// x87 maths helpers. `who` names the code in a longjmp error.
pub(crate) fn crt_stub<D: AnselHost>(uc: &mut Unicorn<D>, name: &str, who: &str) -> Crt {
    let r = match name {
        "calloc" => match bump(uc, arg(uc, 0).wrapping_mul(arg(uc, 1)), None) {
            Ok(p) => p,
            Err(e) => {
                fail(uc, e);
                return Crt::Done;
            }
        },
        "malloc" | "??2@YAPAXI@Z" => match bump(uc, arg(uc, 0), None) {
            Ok(p) => p,
            Err(e) => {
                fail(uc, e);
                return Crt::Done;
            }
        },
        "free" | "??3@YAXPAX@Z" => 0,
        "memset" => {
            let (d, c, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2));
            let _ = uc.mem_write(d as u64, &vec![c as u8; n as usize]);
            d
        }
        "memcpy" | "memmove" => {
            let (d, s, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2));
            let b = read(uc, s, n as usize);
            let _ = uc.mem_write(d as u64, &b);
            d
        }
        "_setjmp3" => 0, // the normal path
        "longjmp" => {
            fail(uc, format!("{who} took its longjmp error path"));
            return Crt::Done;
        }
        "_CIacos" | "_CIasin" | "_CItanh" => {
            // argument and result in ST0
            let x = st(uc, 0);
            let y = match name {
                "_CIacos" => x.acos(),
                "_CIasin" => x.asin(),
                _ => x.tanh(),
            };
            set_st(uc, 0, y);
            return Crt::Done;
        }
        "_CIpow" => {
            // ST1 ** ST0; the stub pops ST0, leaving the result
            let (y, x) = (st(uc, 0), st(uc, 1));
            set_st(uc, 1, x.powf(y));
            return Crt::Done;
        }
        "floor" | "ceil" => {
            // double on the stack -> ST0 (pushed by the stub)
            let b = read(uc, esp(uc) + 4, 8);
            let x = f64::from_le_bytes(b.try_into().unwrap());
            let y = if name == "floor" { x.floor() } else { x.ceil() };
            let _ = uc.mem_write(SCRATCH as u64, &y.to_le_bytes());
            return Crt::Done;
        }
        "_ftol" => {
            // ST0 -> EDX:EAX, truncated; the stub pops
            let v = st(uc, 0) as i64;
            let _ = uc.reg_write(RegisterX86::EDX, ((v >> 32) as u32) as u64);
            v as u32
        }
        _ => return Crt::Unknown,
    };
    Crt::Eax(r)
}

/// `PakonIMAu.dll` mapped into a 32-bit Unicorn machine at its preferred
/// base, every import bound to `stub`. Functions are called cdecl.
pub(crate) struct Machine<D: 'static> {
    pub(crate) uc: Unicorn<'static, D>,
}

impl<D: AnselHost> Machine<D> {
    pub(crate) fn new(dll: &Path, data: D, stub: fn(&mut Unicorn<D>, u32)) -> Result<Machine<D>, String> {
        let pe = Pe::read(dll)?;
        let mut uc = Unicorn::new_with_data(Arch::X86, Mode::MODE_32, data).map_err(uc_err)?;
        map_image(&mut uc, &pe)?;
        uc.mem_map((STACK_TOP - STACK_SIZE) as u64, STACK_SIZE as u64, Prot::ALL).map_err(uc_err)?;
        uc.mem_map(HEAP_BASE as u64, HEAP_SIZE as u64, Prot::ALL).map_err(uc_err)?;
        uc.mem_map(STUB_BASE as u64, STUB_SPAN as u64, Prot::ALL).map_err(uc_err)?;
        let stubs = bind_imports(&mut uc, &pe, STUB_BASE, stub_code)?;
        let st = uc.get_data_mut().ansel_mut();
        st.stubs = stubs;
        st.heap = HEAP_BASE;
        uc.mem_write(RET_MAGIC as u64, &[0xF4]).map_err(uc_err)?; // hlt
        uc.add_code_hook(STUB_BASE as u64, (STUB_BASE + STUB_SPAN - 1) as u64, move |uc, addr, _| stub(uc, addr as u32))
            .map_err(uc_err)?;
        Ok(Machine { uc })
    }

    pub(crate) fn alloc(&mut self, n: u32, data: Option<&[u8]>) -> Result<u32, String> {
        bump(&mut self.uc, n, data)
    }

    pub(crate) fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        self.uc.mem_write(addr as u64, data).map_err(uc_err)
    }

    pub(crate) fn u32(&self, addr: u32) -> u32 {
        u32_at(&self.uc, addr)
    }

    pub(crate) fn u16s(&self, addr: u32, n: usize) -> Vec<u16> {
        read(&self.uc, addr, 2 * n).chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    }

    pub(crate) fn s16(&self, addr: u32, n: usize) -> Vec<i16> {
        read(&self.uc, addr, 2 * n).chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
    }

    pub(crate) fn call(&mut self, func: u32, args: &[u32]) -> Result<u32, String> {
        call(&mut self.uc, func, args, STACK_TOP, RET_MAGIC)
    }

    /// A thread block for C++ code's SEH frames (FS:[0], the exception list: -1 = end); its address.
    pub(crate) fn thread_block(&mut self) -> Result<u32, String> {
        let tib = self.alloc(0x1000, None)?;
        self.write(tib, &u32::MAX.to_le_bytes())?;
        self.write(tib + 0x18, &tib.to_le_bytes())?; // the TIB's own address
        set_fs(self, tib)?;
        Ok(tib)
    }
}

/// A segment descriptor: 4 KiB granularity, 32-bit, `access` = present | DPL | type.
fn descriptor(base: u32, pages: u32, access: u8) -> u64 {
    let mut d = (pages & 0xFFFF) as u64;
    d |= ((base & 0xFF_FFFF) as u64) << 16;
    d |= (access as u64) << 40;
    d |= (((pages >> 16) & 0xF) as u64) << 48;
    d |= 0xCu64 << 52;
    d |= ((base >> 24) as u64) << 56;
    d
}

/// Point FS at `base` (Unicorn ignores FS_BASE in 32-bit mode): a GDT with flat code and
/// data segments, a ring-0 stack segment, and FS at `base`; the layout of Unicorn's own
/// 32-bit GDT sample.
fn set_fs<D: AnselHost>(e: &mut Machine<D>, base: u32) -> Result<(), String> {
    let gdt = e.alloc(0x100, None)?;
    let flat = 0xFFFFF;
    let entries: [(u32, u64); 5] = [
        (1, descriptor(0, flat, 0xFB)),    // CS: code, readable, conforming, DPL 3
        (2, descriptor(0, flat, 0xF3)),    // DS/ES: data, writable, DPL 3
        (3, descriptor(0, flat, 0x93)),    // SS: data, writable, DPL 0
        (4, descriptor(base, flat, 0xF3)), // FS
        (0, 0),
    ];
    for (i, d) in entries {
        e.write(gdt + 8 * i, &d.to_le_bytes())?;
    }
    // uc_x86_mmr: u16 selector, (pad), u64 base, u32 limit, u32 flags
    let mut mmr = [0u8; 24];
    mmr[8..16].copy_from_slice(&(gdt as u64).to_le_bytes());
    mmr[16..20].copy_from_slice(&0xFFu32.to_le_bytes());
    let w = |e: &mut Machine<D>, r: RegisterX86, v: u64| e.uc.reg_write(r, v).map_err(uc_err);
    e.uc.reg_write_long(RegisterX86::GDTR, &mmr).map_err(uc_err)?;
    w(e, RegisterX86::CS, 1 << 3 | 3)?;
    w(e, RegisterX86::DS, 2 << 3 | 3)?;
    w(e, RegisterX86::ES, 2 << 3 | 3)?;
    w(e, RegisterX86::SS, 3 << 3)?;
    w(e, RegisterX86::FS, 4 << 3 | 3)
}

/// An OEM return code: 0 is success.
pub(crate) fn check(rc: u32, what: &str) -> Result<(), String> {
    if rc != 0 {
        return Err(format!("{what} failed, return code {rc:#x}"));
    }
    Ok(())
}

pub(crate) fn le_i16s(v: &[i16]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub(crate) fn le_u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
