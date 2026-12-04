//! Kodak Ansel flesh (skin-based exposure correction) from `oem/PakonIMAu.dll` under Unicorn.
//!
//! Default PSI 3 runs flesh right after the scene balance (`analyzePostBalance`): it finds
//! skin in the balanced analysis image (V1 detection: three 1D conditional-probability
//! tables over an L, S, T colour space, then region growing), takes the weighted mean of
//! R + G + B over the skin, and returns ONE shift for R, G and B alike:
//! `-(mean - fleshNeutralAim) * beta`, zero when too little skin is found.
//!
//! Unlike the SBA and CNA cores, flesh is written on Kodak's IEM image classes, whose type
//! descriptors and error objects are globals set by the DLL's C++ static initializers. So this
//! host first runs those initializers (with a small `std::string` from MSVCP71), then calls
//! the capability's own analyze.

use std::collections::HashMap;
use std::path::Path;

use unicorn_engine::{RegisterX86, Unicorn};

use crate::emu::{self, arg, esp, fail, read, set_eax, u32_at, AnselHost, AnselState, Crt, Host};

/// The C++ static-initializer table (`__xi`/`__xc`) in .data: null or code pointers.
const INIT_TABLE: (u32, u32) = (0x1069_0000, 0x1069_0660);
/// `AnsError`'s full-message getter (time stamp and text through an ostringstream).
const F_ERROR_TEXT: u32 = 0x102B_BD80;

#[derive(Default)]
pub(crate) struct FleshState {
    ansel: AnselState,
    /// Imports seen, with how often (for the log of a failed run).
    pub(crate) seen: HashMap<String, u32>,
    /// Static initializers that failed and were skipped, with why.
    pub(crate) skipped: Vec<(u32, String)>,
}

impl Host for FleshState {
    fn fault(&mut self) -> &mut Option<String> {
        self.ansel.fault()
    }
}

impl AnselHost for FleshState {
    fn ansel(&self) -> &AnselState {
        &self.ansel
    }
    fn ansel_mut(&mut self) -> &mut AnselState {
        &mut self.ansel
    }
}

type Emulator = emu::Machine<FleshState>;
type Uc<'a> = Unicorn<'a, FleshState>;

// -- returning from a stub ----------------------------------------------------------

/// Return from the import whose return address is at [ESP], popping `pop` bytes of
/// arguments (thiscall and stdcall callees clean up; cdecl pops 0), with EAX = `eax`.
fn ret(uc: &mut Uc, eax: u32, pop: u32) {
    let sp = esp(uc);
    let to = u32_at(uc, sp);
    set_eax(uc, eax);
    let _ = uc.reg_write(RegisterX86::ESP, (sp + 4 + pop) as u64);
    let _ = uc.reg_write(RegisterX86::EIP, to as u64);
}

fn ecx(uc: &Uc) -> u32 {
    uc.reg_read(RegisterX86::ECX).unwrap_or(0) as u32
}

// -- std::string (MSVCP71) --------------------------------------------------------------
//
// 28 bytes: +0 allocator, +4 a 16-byte buffer or a pointer, +0x14 size, +0x18 capacity.
// The DLL inlines `capacity < 16 ? inline : pointer`; every string made here is given a
// heap buffer and a capacity of at least 16, which is always valid.

const S_BUF: u32 = 4;
const S_SIZE: u32 = 0x14;
const S_RES: u32 = 0x18;

fn cstr(uc: &Uc, p: u32) -> Vec<u8> {
    let mut v = Vec::new();
    let mut a = p;
    loop {
        let b = read(uc, a, 64);
        if let Some(i) = b.iter().position(|&c| c == 0) {
            v.extend_from_slice(&b[..i]);
            return v;
        }
        v.extend_from_slice(&b);
        a += 64;
        if v.len() > 1 << 20 {
            return v;
        }
    }
}

fn s_data(uc: &Uc, s: u32) -> u32 {
    if u32_at(uc, s + S_RES) < 16 {
        s + S_BUF
    } else {
        u32_at(uc, s + S_BUF)
    }
}

fn s_get(uc: &Uc, s: u32) -> Vec<u8> {
    let n = u32_at(uc, s + S_SIZE) as usize;
    read(uc, s_data(uc, s), n.min(1 << 20))
}

fn s_set(uc: &mut Uc, s: u32, v: &[u8]) -> Result<(), String> {
    let cap = (v.len() as u32).max(16);
    let mut b = v.to_vec();
    b.push(0);
    let p = emu::bump(uc, cap + 1, Some(&b))?;
    uc.mem_write((s + S_BUF) as u64, &p.to_le_bytes()).map_err(emu::uc_err)?;
    uc.mem_write((s + S_SIZE) as u64, &(v.len() as u32).to_le_bytes()).map_err(emu::uc_err)?;
    uc.mem_write((s + S_RES) as u64, &cap.to_le_bytes()).map_err(emu::uc_err)?;
    Ok(())
}

/// The MSVCP71 `std::string` members the flesh code and the initializers use. Returns
/// false for any other import.
fn string_stub(uc: &mut Uc, name: &str) -> Result<bool, String> {
    if !name.contains("basic_string@DU?$char_traits@D@std@@") || name.contains("stringstream") {
        return Ok(false);
    }
    let this = ecx(uc);
    let a0 = arg(uc, 0);
    let a1 = arg(uc, 1);
    // Member suffixes after the class name.
    let m = name.split("@std@@").last().unwrap_or("");
    let is = |pfx: &str| name.starts_with(pfx);
    match () {
        // constructors
        _ if is("??0") && m == "QAE@XZ" => {
            s_set(uc, this, b"")?;
            ret(uc, this, 0);
        }
        _ if is("??0") && m == "QAE@PBD@Z" => {
            let v = cstr(uc, a0);
            s_set(uc, this, &v)?;
            ret(uc, this, 4);
        }
        _ if is("??0") && m == "QAE@PBDI@Z" => {
            let v = read(uc, a0, a1 as usize);
            s_set(uc, this, &v)?;
            ret(uc, this, 8);
        }
        _ if is("??0") && m == "QAE@ID@Z" => {
            let v = vec![a1 as u8; a0 as usize];
            s_set(uc, this, &v)?;
            ret(uc, this, 8);
        }
        _ if is("??0") && m == "QAE@ABV01@@Z" => {
            let v = s_get(uc, a0);
            s_set(uc, this, &v)?;
            ret(uc, this, 4);
        }
        // destructor
        _ if is("??1") => ret(uc, 0, 0),
        // operator= and assign
        _ if (is("??4") || is("?assign@")) && (m.ends_with("@PBD@Z")) => {
            let v = cstr(uc, a0);
            s_set(uc, this, &v)?;
            ret(uc, this, 4);
        }
        _ if is("??4") && m.ends_with("@ABV01@@Z") => {
            let v = s_get(uc, a0);
            s_set(uc, this, &v)?;
            ret(uc, this, 4);
        }
        _ if is("?assign@") && m.ends_with("@ABV12@II@Z") => {
            let v = s_get(uc, a0);
            let (pos, n) = (a1 as usize, arg(uc, 2) as usize);
            let pos = pos.min(v.len());
            let end = pos.saturating_add(n).min(v.len());
            s_set(uc, this, &v[pos..end])?;
            ret(uc, this, 12);
        }
        // operator+= and append
        _ if is("??Y") => {
            let mut v = s_get(uc, this);
            if m.ends_with("@PBD@Z") {
                v.extend(cstr(uc, a0));
            } else if m.ends_with("@ABV01@@Z") {
                v.extend(s_get(uc, a0));
            } else {
                v.push(a0 as u8);
            }
            s_set(uc, this, &v)?;
            ret(uc, this, 4);
        }
        _ if is("?append@") && m.ends_with("@ID@Z") => {
            let mut v = s_get(uc, this);
            v.extend(std::iter::repeat_n(a1 as u8, a0 as usize));
            s_set(uc, this, &v)?;
            ret(uc, this, 8);
        }
        // substr(pos, n): returned by value through a hidden first argument
        _ if is("?substr@") => {
            let (out, pos, n) = (a0, a1 as usize, arg(uc, 2) as usize);
            let v = s_get(uc, this);
            let pos = pos.min(v.len());
            let end = pos.saturating_add(n).min(v.len());
            s_set(uc, out, &v[pos..end])?;
            ret(uc, out, 12);
        }
        _ if is("?erase@") => {
            let mut v = s_get(uc, this);
            let pos = (a0 as usize).min(v.len());
            let end = pos.saturating_add(a1 as usize).min(v.len());
            v.drain(pos..end);
            s_set(uc, this, &v)?;
            ret(uc, this, 8);
        }
        _ if is("?resize@") => {
            let mut v = s_get(uc, this);
            v.resize(a0 as usize, 0);
            s_set(uc, this, &v)?;
            ret(uc, 0, 4);
        }
        _ if is("??A") => {
            let p = s_data(uc, this) + a0;
            ret(uc, p, 4);
        }
        // find family: (const char* s, pos[, n]) or (char c, pos)
        _ if is("?find") || is("?rfind") => {
            let hay = s_get(uc, this);
            let (needle, pos, pop): (Vec<u8>, usize, u32) = if m.ends_with("@PBDII@Z") {
                (read(uc, a0, arg(uc, 2) as usize), a1 as usize, 12)
            } else if m.ends_with("@PBDI@Z") {
                (cstr(uc, a0), a1 as usize, 8)
            } else {
                (vec![a0 as u8], a1 as usize, 8)
            };
            let npos = u32::MAX as usize;
            let set = |c: &u8| needle.contains(c);
            let r = if is("?find_first_of@") {
                hay.iter().enumerate().skip(pos).find(|(_, c)| set(c)).map(|(i, _)| i)
            } else if is("?find_first_not_of@") {
                hay.iter().enumerate().skip(pos).find(|(_, c)| !set(c)).map(|(i, _)| i)
            } else if is("?find_last_of@") {
                let top = if pos == npos || pos >= hay.len() { hay.len() } else { pos + 1 };
                (0..top).rev().find(|&i| set(&hay[i]))
            } else if is("?rfind@") {
                let top = hay.len().saturating_sub(needle.len()).min(pos);
                (0..=top).rev().find(|&i| hay[i..].starts_with(&needle))
            } else {
                (pos..=hay.len().saturating_sub(needle.len())).find(|&i| hay[i..].starts_with(&needle))
            };
            ret(uc, r.map_or(u32::MAX, |i| i as u32), pop);
        }
        _ if is("?max_size@") => ret(uc, 0x7FFF_FFFE, 0),
        _ if is("?c_str@") => {
            let p = s_data(uc, this);
            ret(uc, p, 0);
        }
        _ if is("?size@") => {
            let n = u32_at(uc, this + S_SIZE);
            ret(uc, n, 0);
        }
        // comparisons (free functions, cdecl)
        _ if is("??$?8") || is("??$?9") || is("??$?M") => {
            let side = |uc: &Uc, which: &str, p: u32| if which == "PBD" { cstr(uc, p) } else { s_get(uc, p) };
            // ...YA_N<lhs><rhs>@Z: the lhs is a string (ABV...) unless it starts PBD.
            let (l, r) = if name.contains("YA_NPBD") {
                (cstr(uc, a0), s_get(uc, a1))
            } else if name.ends_with("@0@PBD@Z") {
                (s_get(uc, a0), side(uc, "PBD", a1))
            } else {
                (s_get(uc, a0), s_get(uc, a1))
            };
            let r = if is("??$?8") {
                l == r
            } else if is("??$?9") {
                l != r
            } else {
                l < r
            };
            ret(uc, r as u32, 0);
        }
        _ if is("?compare@") && m == "QBEHABV12@@Z" => {
            let (l, r) = (s_get(uc, this), s_get(uc, a0));
            ret(uc, l.cmp(&r) as i32 as u32, 4);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

// -- a small printf -------------------------------------------------------------------------

/// Format `fmt` with arguments read by `next(is_f64)`: %d %i %u %x %X %c %s %f %g %e %%,
/// with flags `-0`, a width and a precision. Enough for the DLL's messages and file names.
fn format(uc: &Uc, fmt: &[u8], mut next: impl FnMut(&Uc, bool) -> u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        let (mut left, mut zero) = (false, false);
        while i < fmt.len() && (fmt[i] == b'-' || fmt[i] == b'0' || fmt[i] == b'+' || fmt[i] == b' ') {
            left |= fmt[i] == b'-';
            zero |= fmt[i] == b'0';
            i += 1;
        }
        let num = |i: &mut usize| {
            let s = *i;
            while *i < fmt.len() && fmt[*i].is_ascii_digit() {
                *i += 1;
            }
            std::str::from_utf8(&fmt[s..*i]).ok().and_then(|t| t.parse::<usize>().ok())
        };
        let width = num(&mut i).unwrap_or(0);
        let prec = if i < fmt.len() && fmt[i] == b'.' {
            i += 1;
            Some(num(&mut i).unwrap_or(0))
        } else {
            None
        };
        while i < fmt.len() && b"hlLI".contains(&fmt[i]) {
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        let body: Vec<u8> = match conv {
            b'%' => b"%".to_vec(),
            b'd' | b'i' => (next(uc, false) as u32 as i32).to_string().into_bytes(),
            b'u' => (next(uc, false) as u32).to_string().into_bytes(),
            b'x' => format!("{:x}", next(uc, false) as u32).into_bytes(),
            b'X' => format!("{:X}", next(uc, false) as u32).into_bytes(),
            b'c' => vec![next(uc, false) as u8],
            b's' => {
                let mut s = cstr(uc, next(uc, false) as u32);
                if let Some(p) = prec {
                    s.truncate(p);
                }
                s
            }
            b'f' | b'g' | b'e' => {
                let x = f64::from_bits(next(uc, true));
                match conv {
                    b'f' => format!("{:.*}", prec.unwrap_or(6), x),
                    b'e' => format!("{:.*e}", prec.unwrap_or(6), x),
                    _ => format!("{x}"),
                }
                .into_bytes()
            }
            _ => vec![b'?'],
        };
        let pad = width.saturating_sub(body.len());
        if left {
            out.extend(&body);
            out.extend(std::iter::repeat_n(b' ', pad));
        } else if zero && conv != b's' {
            let (sign, digits) = if body.first() == Some(&b'-') { (&body[..1], &body[1..]) } else { (&body[..0], &body[..]) };
            out.extend(sign);
            out.extend(std::iter::repeat_n(b'0', pad));
            out.extend(digits);
        } else {
            out.extend(std::iter::repeat_n(b' ', pad));
            out.extend(&body);
        }
    }
    out
}

/// `sprintf(buf, fmt, ...)` when `va` is None, `vsprintf(buf, fmt, va)` otherwise.
fn sprintf(uc: &mut Uc, va: Option<u32>) -> u32 {
    let (buf, fmt) = (arg(uc, 0), cstr(uc, arg(uc, 1)));
    let mut p = va.unwrap_or(esp(uc) + 12);
    let out = format(uc, &fmt, |uc, wide| {
        if wide {
            let b = read(uc, p, 8);
            p += 8;
            u64::from_le_bytes(b.try_into().unwrap())
        } else {
            let v = u32_at(uc, p) as u64;
            p += 4;
            v
        }
    });
    let mut z = out.clone();
    z.push(0);
    let _ = uc.mem_write(buf as u64, &z);
    out.len() as u32
}

/// The readable form `type_info::name` gives for a decorated name (`.?AVFoo@@` is
/// `class Foo`, `.F` is `short`); templates and namespaces are left in their decorated
/// spelling, which keeps every name distinct.
fn undecorate(d: &[u8]) -> Vec<u8> {
    let s = String::from_utf8_lossy(d);
    let r = if let Some(rest) = s.strip_prefix(".?AV") {
        format!("class {}", rest.trim_end_matches("@@"))
    } else if let Some(rest) = s.strip_prefix(".?AU") {
        format!("struct {}", rest.trim_end_matches("@@"))
    } else {
        let prim = match s.as_ref() {
            ".C" => "signed char",
            ".D" => "char",
            ".E" => "unsigned char",
            ".F" => "short",
            ".G" => "unsigned short",
            ".H" => "int",
            ".I" => "unsigned int",
            ".J" => "long",
            ".K" => "unsigned long",
            ".M" => "float",
            ".N" => "double",
            "._N" => "bool",
            "._J" => "__int64",
            "._K" => "unsigned __int64",
            other => other,
        };
        prim.to_string()
    };
    r.into_bytes()
}

/// `time()` and `ctime()` give a fixed moment, so runs repeat exactly.
const FIXED_TIME: u32 = 1_100_000_000;

// -- the stub dispatcher ----------------------------------------------------------------

fn stub(uc: &mut Uc, addr: u32) {
    let Some(name) = emu::stub_name(uc, addr) else { return };
    *uc.get_data_mut().seen.entry(name.clone()).or_default() += 1;
    match emu::crt_stub(uc, &name, "OEM flesh") {
        Crt::Eax(r) => return set_eax(uc, r),
        Crt::Done => return,
        Crt::Unknown => {}
    }
    match string_stub(uc, &name) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => return fail(uc, e),
    }
    match name.as_str() {
        // stdcall, one argument
        "InitializeCriticalSection" | "EnterCriticalSection" | "LeaveCriticalSection" | "DeleteCriticalSection" => ret(uc, 0, 4),
        // cdecl: register an exit function; nothing ever exits
        "__dllonexit" | "_onexit" => {
            let f = arg(uc, 0);
            ret(uc, f, 0)
        }
        // MSVCR71 `exception`: +0 vtable (the derived class sets its own), +4 what, +8 doFree
        "??0exception@@QAE@XZ" => {
            let t = ecx(uc);
            let _ = uc.mem_write((t + 4) as u64, &[0u8; 8]);
            ret(uc, t, 0)
        }
        "??0exception@@QAE@ABQBD@Z" => {
            let t = ecx(uc);
            let w = u32_at(uc, arg(uc, 0));
            let _ = uc.mem_write((t + 4) as u64, &w.to_le_bytes());
            let _ = uc.mem_write((t + 8) as u64, &[0u8; 4]);
            ret(uc, t, 4)
        }
        "??0exception@@QAE@ABV0@@Z" => {
            let t = ecx(uc);
            let w = u32_at(uc, arg(uc, 0) + 4);
            let _ = uc.mem_write((t + 4) as u64, &w.to_le_bytes());
            let _ = uc.mem_write((t + 8) as u64, &[0u8; 4]);
            ret(uc, t, 4)
        }
        "??1exception@@UAE@XZ" => ret(uc, 0, 0),
        "?what@exception@@UBEPBDXZ" => {
            let w = u32_at(uc, ecx(uc) + 4);
            ret(uc, w, 0)
        }
        "??_V@YAXPAX@Z" => ret(uc, 0, 0), // operator delete[]: the bump heap never frees
        "??_U@YAPAXI@Z" => match emu::bump(uc, arg(uc, 0), None) {
            Ok(p) => ret(uc, p, 0),
            Err(e) => fail(uc, e),
        },
        "time" => {
            let p = arg(uc, 0);
            if p != 0 {
                let _ = uc.mem_write(p as u64, &FIXED_TIME.to_le_bytes());
            }
            ret(uc, FIXED_TIME, 0)
        }
        "ctime" => match emu::bump(uc, 32, Some(b"Thu Nov 09 11:06:40 2004\n\0")) {
            Ok(p) => ret(uc, p, 0),
            Err(e) => fail(uc, e),
        },
        "sprintf" => {
            let n = sprintf(uc, None);
            ret(uc, n, 0)
        }
        "vsprintf" => {
            let va = arg(uc, 2);
            let n = sprintf(uc, Some(va));
            ret(uc, n, 0)
        }
        "strlen" => {
            let n = cstr(uc, arg(uc, 0)).len() as u32;
            ret(uc, n, 0)
        }
        "strcpy" | "strcat" => {
            let (d, s) = (arg(uc, 0), cstr(uc, arg(uc, 1)));
            let at = if name == "strcat" { d + cstr(uc, d).len() as u32 } else { d };
            let mut z = s;
            z.push(0);
            let _ = uc.mem_write(at as u64, &z);
            ret(uc, d, 0)
        }
        "strncpy" => {
            let (d, s, n) = (arg(uc, 0), cstr(uc, arg(uc, 1)), arg(uc, 2) as usize);
            let mut z = s;
            z.resize(n.max(z.len()), 0);
            z.truncate(n);
            let _ = uc.mem_write(d as u64, &z);
            ret(uc, d, 0)
        }
        "strcmp" | "_stricmp" => {
            let (mut a, mut b) = (cstr(uc, arg(uc, 0)), cstr(uc, arg(uc, 1)));
            if name == "_stricmp" {
                a.make_ascii_lowercase();
                b.make_ascii_lowercase();
            }
            ret(uc, a.cmp(&b) as i32 as u32, 0)
        }
        "_itoa" => {
            let (v, d, radix) = (arg(uc, 0) as i32, arg(uc, 1), arg(uc, 2));
            let s = if radix == 16 { format!("{:x}", v) } else { v.to_string() };
            let mut z = s.into_bytes();
            z.push(0);
            let _ = uc.mem_write(d as u64, &z);
            ret(uc, d, 0)
        }
        // type_info: +0 vtable, +4 the readable name once made, +8 the decorated name.
        // The IEM image types are keyed by typeid(T).name().
        "?name@type_info@@QBEPBDXZ" => {
            let t = ecx(uc);
            let cached = u32_at(uc, t + 4);
            if cached != 0 {
                return ret(uc, cached, 0);
            }
            let mut v = undecorate(&cstr(uc, t + 8));
            v.push(0);
            match emu::bump(uc, v.len() as u32, Some(&v)) {
                Ok(p) => {
                    let _ = uc.mem_write((t + 4) as u64, &p.to_le_bytes());
                    ret(uc, p, 0)
                }
                Err(e) => fail(uc, e),
            }
        }
        "strncmp" => {
            let n = arg(uc, 2) as usize;
            let (mut a, mut b) = (cstr(uc, arg(uc, 0)), cstr(uc, arg(uc, 1)));
            a.truncate(n);
            b.truncate(n);
            ret(uc, a.cmp(&b) as i32 as u32, 0)
        }
        "_getpid" => ret(uc, 4242, 0),
        "atexit" | "_lock" | "_unlock" | "?_Lock@_Mutex@std@@QAEXXZ" | "?_Unlock@_Mutex@std@@QAEXXZ" => ret(uc, 0, 0),
        "??0_Mutex@std@@QAE@XZ" | "??1_Mutex@std@@QAE@XZ" => {
            let t = ecx(uc);
            ret(uc, t, 0)
        }
        _ => fail(uc, format!("OEM flesh called an unhandled import: {name}")),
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
fn set_fs(e: &mut Emulator, base: u32) -> Result<(), String> {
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
    let w = |e: &mut Emulator, r: RegisterX86, v: u64| e.uc.reg_write(r, v).map_err(emu::uc_err);
    e.uc.reg_write_long(RegisterX86::GDTR, &mmr).map_err(emu::uc_err)?;
    w(e, RegisterX86::CS, 1 << 3 | 3)?;
    w(e, RegisterX86::DS, 2 << 3 | 3)?;
    w(e, RegisterX86::ES, 2 << 3 | 3)?;
    w(e, RegisterX86::SS, 3 << 3)?;
    w(e, RegisterX86::FS, 4 << 3 | 3)
}

/// A machine with the DLL's static initializers run.
fn machine(dll: &Path) -> Result<Emulator, String> {
    let mut e = Emulator::new(dll, FleshState::default(), stub)?;
    // A thread block for the C++ code's SEH frames (FS:[0], the exception list: -1 = end).
    let tib = e.alloc(0x1000, None)?;
    e.write(tib, &u32::MAX.to_le_bytes())?;
    e.write(tib + 0x18, &tib.to_le_bytes())?; // the TIB's own address
    set_fs(&mut e, tib)?;
    // DLL functions replaced: AnsError's full-message getter formats with ostringstream
    // (thiscall, no arguments); the message is only for logs, so it is empty here.
    let empty = e.alloc(4, None)?;
    e.uc.add_code_hook(F_ERROR_TEXT as u64, F_ERROR_TEXT as u64, move |uc, _, _| ret(uc, empty, 0)).map_err(emu::uc_err)?;
    // Data imports: the IAT slot points at the stub, which must hold the value.
    let stubs: Vec<(u32, String)> = e.uc.get_data().ansel().stub_names();
    for (addr, name) in stubs {
        if name.starts_with("?npos@") {
            e.write(addr, &u32::MAX.to_le_bytes())?;
        }
    }
    // Run each initializer; one that needs what is not stubbed here (mostly iostream
    // globals for debug logs) is skipped, with the SEH list reset after it.
    let n = (INIT_TABLE.1 - INIT_TABLE.0) / 4;
    for i in 0..n {
        let f = e.u32(INIT_TABLE.0 + 4 * i);
        if f == 0 {
            continue;
        }
        if let Err(err) = e.call(f, &[]) {
            e.uc.get_data_mut().skipped.push((f, err));
            e.write(tib, &u32::MAX.to_le_bytes())?;
        }
    }
    Ok(e)
}

// -- the flesh analysis ---------------------------------------------------------------------

/// `AnsFleshCapabilityImpl::analyze` (thiscall, 8 arguments).
const F_ANALYZE: u32 = 0x101C_92C0;
/// The impl: FleshParams at +0x18, the results (`FleshResults`) at +0x60C8.
const IMPL_SIZE: u32 = 0x6200;
const PARAMS: u32 = 0x18;
const RESULTS: u32 = 0x60C8;

/// `oem/ansel/flesh` under the repo.
pub fn flesh_dir(repo: &Path) -> std::path::PathBuf {
    repo.join("oem/ansel/flesh")
}

/// A conditional-probability table (`size = 32`, then `vals =` and the values).
fn read_table(path: &Path) -> Result<Vec<f64>, String> {
    let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut size = None;
    let mut vals = Vec::new();
    let mut on = false;
    for line in t.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            match k.trim().to_ascii_lowercase().as_str() {
                "size" => size = v.trim().parse::<usize>().ok(),
                "vals" => {
                    on = true;
                    vals.extend(v.split_whitespace().filter_map(|x| x.parse::<f64>().ok()));
                }
                _ => {}
            }
        } else if on {
            vals.extend(line.split_whitespace().filter_map(|x| x.parse::<f64>().ok()));
        }
    }
    match size {
        Some(n) if n == vals.len() => Ok(vals),
        _ => Err(format!("{}: size {size:?} but {} values", path.display(), vals.len())),
    }
}

/// FleshParams as `fleshParameterReader` fills it (offsets from its reader and printer).
/// The table pointers are filled in later; the 3D LUT key, the Bayes net and the debug
/// image directory are left empty (only the advanced path and debug output use them).
fn params_bytes(dpi: &HashMap<String, Vec<String>>) -> Result<Vec<u8>, String> {
    let get = |k: &str| -> Result<f64, String> {
        let v = dpi.get(&k.to_ascii_lowercase()).and_then(|v| v.first()).ok_or(format!("{k} missing from the flesh .dpi"))?;
        v.trim_end_matches('.').parse::<f64>().map_err(|e| format!("{k} = {v}: {e}"))
    };
    let mut b = vec![0u8; 0x60B0];
    let f64_at = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
    let i16_at = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 2].copy_from_slice(&(v as i16).to_le_bytes());
    let i32_at = |b: &mut Vec<u8>, o: usize, v: f64| b[o..o + 4].copy_from_slice(&(v as i32).to_le_bytes());
    f64_at(&mut b, 0x08, get("axialProb")?);
    f64_at(&mut b, 0x10, get("clipAmount")?);
    i16_at(&mut b, 0x18, get("loff")?);
    i16_at(&mut b, 0x1A, get("soff")?);
    i16_at(&mut b, 0x1C, get("toff")?);
    f64_at(&mut b, 0x20, get("lscale")?);
    f64_at(&mut b, 0x28, get("sscale")?);
    f64_at(&mut b, 0x30, get("tscale")?);
    i32_at(&mut b, 0x44, get("useAdvanced")?);
    f64_at(&mut b, 0x48, get("growThreshold")?);
    f64_at(&mut b, 0x50, get("regionThreshold")?);
    i32_at(&mut b, 0x58, get("stOnly")?);
    b[0x5C] = (get("tSpace")? != 0.0) as u8;
    i32_at(&mut b, 0x60, get("oneDTable")?);
    for (o, k) in [
        (0x5068, "beta"),
        (0x5070, "frontLitBeta"),
        (0x5078, "backLitBeta"),
        (0x5080, "fleshPrefAdj"),
        (0x5088, "fleshNeutralAim"),
        (0x5090, "fleshCountThresh"),
        (0x5098, "percentFleshAdj"),
        (0x50A0, "exposureLimit"),
    ] {
        f64_at(&mut b, o, get(k)?);
    }
    b[0x60A8] = 0; // writeIntermediateImages: never (it writes files)
    b[0x60A9] = (get("useSmallAnalysisImage")? != 0.0) as u8;
    b[0x60AA] = (get("darkenOnly")? != 0.0) as u8;
    if get("useAdvanced")? != 0.0 || get("oneDTable")? == 0.0 {
        return Err("only V1 flesh detection (oneDTable = 1, useAdvanced = 0) is supported".into());
    }
    Ok(b)
}

/// What one flesh analysis found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FleshResult {
    /// The shift to add to the scene balance's R, G, B shifts (equal on all three, or zero).
    pub shift: [i16; 3],
    /// The weighted mean neutral of the skin (fleshNeutralAim when none was found).
    pub mean: f64,
    /// The sum of the skin weights.
    pub weight: f64,
    /// The skin's share of the picture (compared with fleshCountThresh).
    pub fraction: f64,
}

/// One emulator for a roll's pictures, its buffers sized for `max_px` pixels.
pub struct Flesh {
    e: Emulator,
    imp: u32,
    image: u32,
    data: u32,
    shifts: u32,
    scene: u32,
    max_px: usize,
    heap_mark: u32,
}

impl Flesh {
    /// `dir` is `oem/ansel/flesh`.
    pub fn new(dll: &Path, dir: &Path, max_px: usize) -> Result<Flesh, String> {
        let dpi = crate::sba::read_dpi(&dir.join("FleshDPI/flesh-srcType-metric-default-default.dpi"))?;
        let p = params_bytes(&dpi)?;
        let key = |k: &str| dpi.get(k).and_then(|v| v.first()).cloned().ok_or(format!("{k} missing from the flesh .dpi"));
        let mut e = machine(dll)?;
        let imp = e.alloc(IMPL_SIZE, None)?;
        e.write(imp + PARAMS, &p)?;
        for (o, k) in [(0x38u32, "lcondprobkey"), (0x3C, "scondprobkey"), (0x40, "tcondprobkey")] {
            let t = read_table(&dir.join("CondProbTables").join(key(k)?))?;
            let bytes: Vec<u8> = t.iter().flat_map(|v| v.to_le_bytes()).collect();
            let a = e.alloc(bytes.len() as u32, Some(&bytes))?;
            e.write(imp + PARAMS + o, &a.to_le_bytes())?;
        }
        let data = e.alloc(6 * max_px as u32, None)?;
        let image = e.alloc(0x40, None)?;
        let shifts = e.alloc(8, None)?;
        // The scene object analyze names its debug output from: +4 a reference count (kept
        // high, so it is never freed), +0xC a block with the scene and order numbers and two
        // empty std::strings (+0x58, +0x605C; zero bytes are a valid empty string).
        let inner = e.alloc(0x6100, None)?;
        let scene = e.alloc(0x10, None)?;
        e.write(scene + 4, &1_000_000u32.to_le_bytes())?;
        e.write(scene + 0xC, &inner.to_le_bytes())?;
        let heap_mark = e.uc.get_data().ansel().heap();
        Ok(Flesh { e, imp, image, data, shifts, scene, max_px, heap_mark })
    }

    /// Flesh for one picture: `img` (rows, cols, 3) the analysis image the scene balance saw
    /// (12-bit RPD), `sba` the scene balance's (R, G, B) shifts for it.
    pub fn analyze(&mut self, img: ndarray::ArrayView3<i16>, sba: [i16; 3]) -> Result<FleshResult, String> {
        let (h, w, c) = img.dim();
        if c != 3 || h * w > self.max_px || h < 8 || w < 8 {
            return Err(format!("flesh picture {w}x{h}x{c} out of range"));
        }
        // Each picture starts from the same heap (the analysis allocates and never frees here).
        self.e.uc.get_data_mut().ansel_mut().set_heap(self.heap_mark);
        let e = &mut self.e;
        let px: Vec<i16> = img.iter().copied().collect();
        e.write(self.data, &emu::le_i16s(&px))?;
        // AnsImageData: +4 interleaved (0), +0xC width, +0x10 height, +0x14 bands, +0x1C row
        // padding, +0x20 the pixels.
        let mut d = vec![0u32; 16];
        d[1] = 0;
        d[3] = w as u32;
        d[4] = h as u32;
        d[5] = 3;
        d[8] = self.data;
        e.write(self.image, &emu::le_u32s(&d))?;
        e.write(self.shifts, &emu::le_i16s(&sba))?;
        e.write(self.imp + RESULTS, &[0u8; 0x38])?;
        let out = e.alloc(4, None)?;
        e.uc.reg_write(RegisterX86::ECX, self.imp as u64).map_err(emu::uc_err)?;
        // (out, scene, image, image, SBA shifts, exposure level 0.0, 1, opts byte 1)
        e.call(F_ANALYZE, &[out, self.scene, self.image, self.image, self.shifts, 0, 1, 0])?;
        let err = e.u32(out);
        if err != 0 {
            return Err(format!("flesh analysis returned error object {err:#x}"));
        }
        let r = read(&e.uc, self.imp + RESULTS, 0x36);
        let f = |i: usize| f64::from_le_bytes(r[8 * i..8 * i + 8].try_into().unwrap());
        let s = |o: usize| i16::from_le_bytes([r[o], r[o + 1]]);
        Ok(FleshResult { shift: [s(0x30), s(0x32), s(0x34)], mean: f(0), weight: f(1), fraction: f(2) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dll() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../oem/PakonIMAu.dll")
    }

    #[test]
    fn static_initializers_run() {
        let e = machine(&dll()).unwrap();
        // The int16 IEM image type descriptor.
        assert_eq!(e.u32(0x106c_8250), 0x106c_82dc);
        for (f, why) in &e.uc.get_data().skipped {
            eprintln!("skipped {f:#x}: {why}");
        }
    }
}
