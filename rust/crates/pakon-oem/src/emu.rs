//! What the DLL hosts share: mapping the image, binding the imports to
//! stubs, reading arguments and calling a function until it returns; the
//! x87 helpers; and the machine both `PakonIMAu.dll` hosts run in (the
//! Ansel scene balance, `sba.rs`, and PSI 2.4's KCDFS, `kcdfs.rs`): its
//! memory layout, bump heap and C runtime stubs.

use std::path::Path;
use std::sync::Arc;

use unicorn_engine::{Arch, Mode, Prot, RegisterX86, Unicorn};

use crate::pe::{align, Pe};

/// Static 64 KB zero block for chunked Unicorn zero-fills (avoids multi-MB host `vec![0u8; n]` allocs).
static ZEROS: [u8; 65536] = [0u8; 65536];

/// Cap each Unicorn emulator's TCG translation cache at 32 MiB (instead of Unicorn's 1 GiB 64-bit
/// default, which blows Windows commit limits when multiple workers run concurrently).
pub(crate) const TCG_BUFFER_SIZE: u32 = 32 * 1024 * 1024;

const UC_CTL_TCG_BUFFER_SIZE: u32 = 13;
const UC_CTL_WRITE_1: u32 = (1 << 26) | (1 << 30);
#[cfg(test)]
const UC_CTL_READ_1: u32 = (1 << 26) | (2 << 30);

extern "C" {
    fn uc_ctl(engine: *mut std::ffi::c_void, control: u32, ...) -> unicorn_engine::unicorn_const::uc_error;
}

/// Set Unicorn's TCG code-cache buffer size (must be called before the first `mem_map` / `emu_start`).
pub(crate) fn set_tcg_buffer_size<D>(uc: &mut Unicorn<D>, bytes: u32) -> Result<(), String> {
    let err = unsafe { uc_ctl(uc.get_handle().cast(), UC_CTL_TCG_BUFFER_SIZE | UC_CTL_WRITE_1, bytes) };
    if err == unicorn_engine::unicorn_const::uc_error::OK {
        Ok(())
    } else {
        Err(uc_err(err))
    }
}

#[cfg(test)]
pub(crate) fn get_tcg_buffer_size<D>(uc: &Unicorn<D>) -> Result<u32, String> {
    let mut size: u32 = 0;
    let err = unsafe { uc_ctl(uc.get_handle().cast(), UC_CTL_TCG_BUFFER_SIZE | UC_CTL_READ_1, &mut size as *mut u32) };
    if err == unicorn_engine::unicorn_const::uc_error::OK {
        Ok(size)
    } else {
        Err(uc_err(err))
    }
}

pub(crate) fn write_zeros<D>(uc: &mut Unicorn<D>, mut addr: u32, mut n: usize) -> Result<(), String> {
    while n > 0 {
        let chunk = n.min(ZEROS.len());
        uc.mem_write(addr as u64, &ZEROS[..chunk]).map_err(uc_err)?;
        addr += chunk as u32;
        n -= chunk;
    }
    Ok(())
}

/// Zero-allocation shared import name returned from direct-indexed stub lookup.
#[derive(Clone)]
pub(crate) struct StubName(Arc<str>);

impl StubName {
    pub(crate) fn from_str(s: &str) -> Self {
        StubName(Arc::from(s))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for StubName {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<&str> for StubName {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl std::fmt::Display for StubName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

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
const STUB_SPAN: u32 = 0x0001_0000; // 64 KiB: up to 3,584 import stubs + SCRATCH + RET_MAGIC
const STACK_TOP: u32 = 0x7E00_0000;
const STACK_SIZE: u32 = 0x0020_0000; // 2 MiB (2x Windows' default 1 MiB thread stack)
const HEAP_BASE: u32 = 0x6000_0000;
const HEAP_SIZE: u32 = 0x1000_0000; // 256 MiB ceiling, mapped on demand in HEAP_CHUNK increments
const HEAP_CHUNK: u32 = 0x0040_0000; // 4 MiB on-demand commit granularity
const RET_MAGIC: u32 = STUB_BASE + 0xFFF0;
/// The f64 a floor/ceil/atof stub loads.
pub(crate) const SCRATCH: u32 = STUB_BASE + 0xE000;

/// What every `PakonIMAu.dll` host keeps: the import stubs, the bump heap's
/// top and a fault to report.
#[derive(Default)]
pub(crate) struct AnselState {
    stubs_vec: Vec<StubName>,
    heap: u32,
    /// End of currently mapped guest heap (`HEAP_BASE..heap_mapped_end`); grows in `HEAP_CHUNK`
    /// increments so Windows only commits what the DLL actually allocates.
    heap_mapped_end: u32,
    /// Reusable scratch buffer for `memset`/`memcpy`.
    scratch: Vec<u8>,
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
        self.stubs_vec.iter().enumerate().map(|(i, n)| (STUB_BASE + 0x10 * i as u32, n.as_str().to_string())).collect()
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

/// The import a stub address stands for (`O(1)` direct-indexed, zero heap allocation).
#[inline]
pub(crate) fn stub_name<D: AnselHost>(uc: &Unicorn<D>, addr: u32) -> Option<StubName> {
    let off = addr.checked_sub(STUB_BASE)?;
    if (off & 0xF) != 0 {
        return None;
    }
    uc.get_data().ansel().stubs_vec.get((off >> 4) as usize).cloned()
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

/// `n` bytes (at least 1) from the bump heap, holding `data` and zeros after it.
/// Nothing is freed: one machine per roll. The zeros are always written, so a block never depends on what
/// was in that memory before.
pub(crate) fn bump<D: AnselHost>(uc: &mut Unicorn<D>, n: u32, data: Option<&[u8]>) -> Result<u32, String> {
    let st = uc.get_data_mut().ansel_mut();
    let p = (st.heap + 15) & !15;
    let sz = n.max(1);
    let end = p.checked_add(sz).ok_or_else(|| "emulated heap exhausted".to_string())?;
    if end > HEAP_BASE + HEAP_SIZE - 0x40000 {
        return Err("emulated heap exhausted".into());
    }
    let old_mapped = st.heap_mapped_end;
    if end > old_mapped {
        let new_mapped = align(end as u64, HEAP_CHUNK as u64).min((HEAP_BASE + HEAP_SIZE) as u64) as u32;
        uc.mem_map(old_mapped as u64, (new_mapped - old_mapped) as u64, Prot::ALL).map_err(uc_err)?;
        uc.get_data_mut().ansel_mut().heap_mapped_end = new_mapped;
    }
    uc.get_data_mut().ansel_mut().heap = end;
    let d = data.unwrap_or_default();
    if !d.is_empty() {
        uc.mem_write(p as u64, d).map_err(uc_err)?;
    }
    if d.len() < sz as usize {
        write_zeros(uc, p + d.len() as u32, sz as usize - d.len())?;
    }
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
            let (d, c, n) = (arg(uc, 0), arg(uc, 1) as u8, arg(uc, 2) as usize);
            if c == 0 {
                let _ = write_zeros(uc, d, n);
            } else {
                let mut buf = std::mem::take(&mut uc.get_data_mut().ansel_mut().scratch);
                buf.resize(n, c);
                buf[..n].fill(c);
                let _ = uc.mem_write(d as u64, &buf[..n]);
                uc.get_data_mut().ansel_mut().scratch = buf;
            }
            d
        }
        "memcpy" | "memmove" => {
            let (d, s, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2) as usize);
            let mut buf = std::mem::take(&mut uc.get_data_mut().ansel_mut().scratch);
            buf.resize(n, 0);
            if uc.mem_read(s as u64, &mut buf[..n]).is_err() {
                buf[..n].fill(0);
            }
            let _ = uc.mem_write(d as u64, &buf[..n]);
            uc.get_data_mut().ansel_mut().scratch = buf;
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
        let pe = Pe::read_cached(dll)?;
        if pe.imports.len() * 0x10 > (SCRATCH - STUB_BASE) as usize {
            return Err(format!("too many imports ({}) for stub table", pe.imports.len()));
        }
        let mut uc = Unicorn::new_with_data(Arch::X86, Mode::MODE_32, data).map_err(uc_err)?;
        set_tcg_buffer_size(&mut uc, TCG_BUFFER_SIZE)?;
        map_image(&mut uc, &pe)?;
        uc.mem_map((STACK_TOP - STACK_SIZE) as u64, STACK_SIZE as u64, Prot::ALL).map_err(uc_err)?;
        uc.mem_map(STUB_BASE as u64, STUB_SPAN as u64, Prot::ALL).map_err(uc_err)?;
        let mut stubs_vec = Vec::with_capacity(pe.imports.len());
        for (n, (name, iat)) in pe.imports.iter().enumerate() {
            let addr = STUB_BASE + 0x10 * n as u32;
            uc.mem_write(*iat as u64, &addr.to_le_bytes()).map_err(uc_err)?;
            uc.mem_write(addr as u64, &stub_code(name)).map_err(uc_err)?;
            stubs_vec.push(StubName(Arc::from(name.as_str())));
        }
        let hook_end = STUB_BASE + 0x10 * pe.imports.len().max(1) as u32 - 1;
        let st = uc.get_data_mut().ansel_mut();
        st.stubs_vec = stubs_vec;
        st.heap = HEAP_BASE;
        st.heap_mapped_end = HEAP_BASE;
        uc.mem_write(RET_MAGIC as u64, &[0xF4]).map_err(uc_err)?; // hlt
        uc.add_code_hook(STUB_BASE as u64, hook_end as u64, move |uc, addr, _| stub(uc, addr as u32))
            .map_err(uc_err)?;
        Ok(Machine { uc })
    }

    pub(crate) fn write_i16s(&mut self, addr: u32, vals: &[i16]) -> Result<(), String> {
        #[cfg(target_endian = "little")]
        {
            // SAFETY: `&[i16]` is valid to view as `&[u8]` on little-endian hosts.
            let bytes = unsafe { std::slice::from_raw_parts(vals.as_ptr().cast::<u8>(), std::mem::size_of_val(vals)) };
            self.write(addr, bytes)
        }
        #[cfg(not(target_endian = "little"))]
        {
            self.write(addr, &le_i16s(vals))
        }
    }

    /// Run the x87 at 53-bit precision, as Windows starts a process (the bare CPU, and so the emulator,
    /// starts at 64 bits). For the tests that compare the Rust ports with the DLL.
    pub(crate) fn fpu53(&mut self) -> Result<(), String> {
        self.uc.reg_write(RegisterX86::FPCW, 0x27F).map_err(uc_err)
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

    /// Run the instructions of `code`, part of a function, with these registers (EBX 0 and a stack of its
    /// own unless they say otherwise).
    pub(crate) fn run(&mut self, code: std::ops::Range<u32>, regs: &[(RegisterX86, u32)]) -> Result<(), String> {
        for &(r, v) in [(RegisterX86::ESP, STACK_TOP - 0x1000), (RegisterX86::EBX, 0)].iter().chain(regs) {
            self.uc.reg_write(r, v as u64).map_err(uc_err)?;
        }
        let r = self.uc.emu_start(code.start as u64, code.end as u64, 0, 0);
        if let Some(e) = self.uc.get_data_mut().fault().take() {
            return Err(e);
        }
        let eip = self.uc.reg_read(RegisterX86::EIP).unwrap_or(0);
        match r {
            Ok(()) if eip == code.end as u64 => Ok(()),
            _ => Err(format!("emulation of {code:#x?} ended at {eip:#x}: {r:?}")),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcg_buffer_size_is_capped() {
        let mut uc = Unicorn::new(Arch::X86, Mode::MODE_32).unwrap();
        set_tcg_buffer_size(&mut uc, TCG_BUFFER_SIZE).unwrap();
        let got = get_tcg_buffer_size(&uc).unwrap();
        assert!(got > 0 && got <= TCG_BUFFER_SIZE, "expected TCG buffer <= {TCG_BUFFER_SIZE}, got {got}");
    }
}
