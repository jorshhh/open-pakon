//! Kodak's "pcode" (`oem/ansel/sba/Pcode/`): the scene balance's trained density model. The file holds the
//! balance's parameters and a small program of functions over the picture's features, in postfix
//! instructions for a stack of integers (`SbaDecodePcode`, `FUN_102884b0`; the interpreter is
//! `FUN_102aadf0`).

/// A decoded pcode file.
pub struct Pcode {
    params: [Option<i16>; 0x3C],
    /// Which statistics to take where, by zone (word 0..=6), over textured samples (7) and so on: the
    /// file's tables for pictures of unknown format and for those of a known one without flash information.
    pub stats: [[u16; 22]; 2],
    functions: Vec<Vec<i16>>,
    /// The functions `density` runs, in order.
    needed: Vec<usize>,
    density: usize,
}

/// The output that is the picture's density (outputs count functions flagged as such).
const DENSITY_OUTPUT: usize = 22;

// Instructions.
const PUSH: i16 = 1;
const POP_FUNCTION: i16 = 2;
const IF: i16 = 0x37;
const MARK: i16 = 0xFE;
const MARK_BODY: i16 = 0x23E7;
const END: i16 = 0xFF;
// What PUSH pushes.
const FUNCTION: i16 = 3;
const CONSTANT: i16 = 4;
const FEATURE: i16 = 6;

fn length(code: &[i16]) -> Result<usize, String> {
    match code {
        [PUSH, FUNCTION | FEATURE, _, ..] => Ok(3),
        [PUSH, CONSTANT, _, _, ..] => Ok(4),
        [POP_FUNCTION, _, ..] => Ok(2),
        [MARK, MARK_BODY, MARK, ..] => Ok(3),
        [END | IF | 3..=6 | 0x10 | 0x1B..=0x21 | 0x24 | 0x38 | 0x40, ..] => Ok(1),
        _ => Err(format!("pcode: unknown instruction {:?}", &code[..code.len().min(4)])),
    }
}

impl Pcode {
    /// Decode a file. `has` tells which features the caller can supply; a program that needs others is
    /// refused.
    pub fn decode(file: &[u8], has: impl Fn(usize) -> bool) -> Result<Pcode, String> {
        let be = file.starts_with(&[0x00, 0xFB]);
        let words: Vec<i16> = file.chunks_exact(2).map(|b| if be { i16::from_be_bytes([b[0], b[1]]) } else { i16::from_le_bytes([b[0], b[1]]) }).collect();
        if words.first() != Some(&0xFB) {
            return Err("pcode: not a pcode file".into());
        }
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[i16], String> {
            let s = words.get(at..at + n).ok_or("pcode: cut short")?;
            at += n;
            Ok(s)
        };

        // Records of (tag, length, values) up to tag 0xFA.
        let mut params = [None; 0x3C];
        let mut stats = [None; 2];
        loop {
            let (tag, len) = (take(1)?[0], take(1)?[0]);
            match tag {
                0xFA => break,
                0x0B | 0x0C => {
                    let v = take(22)?;
                    stats[tag as usize - 0x0B] = Some(std::array::from_fn::<u16, 22, _>(|i| v[i] as u16));
                }
                0x0D..=0x0F => {
                    take(22)?;
                }
                0x10..=0x3B if tag != 0x2D => params[tag as usize] = Some(take(1)?[0]),
                _ => {
                    take(usize::try_from(len).map_err(|_| "pcode: bad record")?)?;
                }
            }
        }
        let [Some(unknown), Some(known)] = stats else { return Err("pcode: no statistics table".into()) };

        // The program: a version, the sample grid, then its functions.
        let mut functions: Vec<Vec<i16>> = Vec::new();
        let mut outputs = Vec::new();
        loop {
            match take(1)?[0] {
                0xFF => break,
                0xFD => {
                    if take(1)?[0] != 9 {
                        return Err("pcode: unknown version".into());
                    }
                }
                0 => {
                    if take(4)?[..2] != [24, 36] {
                        return Err("pcode: not for a 24 x 36 grid".into());
                    }
                }
                7 => {
                    let n = take(1)?[0].max(0) as usize;
                    functions = vec![Vec::new(); n];
                    let mut is_output = vec![false; n];
                    for _ in 0..n {
                        let head = take(3)?;
                        let (id, output, len) = (head[0] as usize, head[1] == 1, head[2].max(0) as usize);
                        let code = take(len)?.to_vec();
                        *functions.get_mut(id).ok_or("pcode: function out of range")? = code;
                        is_output[id] = output;
                    }
                    outputs = (0..n).filter(|&i| is_output[i]).collect();
                }
                t => return Err(format!("pcode: unknown section {t}")),
            }
        }
        let density = *outputs.get(DENSITY_OUTPUT).ok_or("pcode: no density output")?;

        // What the density depends on, checked so that `density` cannot run off the end.
        let mut needed = vec![false; functions.len()];
        let mut todo = vec![density];
        while let Some(f) = todo.pop() {
            if std::mem::replace(needed.get_mut(f).ok_or("pcode: function out of range")?, true) {
                continue;
            }
            let code = &functions[f];
            if code.last() != Some(&END) {
                return Err(format!("pcode: function {f} has no end"));
            }
            let mut i = 0;
            while i < code.len() {
                match code[i..] {
                    [PUSH, FUNCTION, g, ..] if (0..f as i16).contains(&g) => todo.push(g as usize),
                    [PUSH, FUNCTION, g, ..] => return Err(format!("pcode: function {f} uses {g} before it has run")),
                    [PUSH, FEATURE, x, ..] if x < 0 || !has(x as usize) => return Err(format!("pcode: feature {x} is not supported")),
                    [POP_FUNCTION, g, ..] if g as usize != f => return Err(format!("pcode: function {f} sets {g}")),
                    _ => {}
                }
                i += length(&code[i..])?;
            }
        }
        let needed = (0..functions.len()).filter(|&i| needed[i]).collect();
        Ok(Pcode { params, stats: [unknown, known], functions, needed, density })
    }

    /// A parameter by its tag in the file.
    pub fn param(&self, tag: usize) -> Result<i32, String> {
        self.params.get(tag).copied().flatten().map(i32::from).ok_or_else(|| format!("pcode: no parameter {tag:#x}"))
    }

    /// The picture's density from its features, on the neutral axis relative to the film's aim.
    pub fn density(&self, features: &[i32]) -> Result<i32, String> {
        let mut values = vec![0i32; self.functions.len()];
        for &f in &self.needed {
            values[f] = run(&self.functions[f], features, &values).map_err(|e| format!("pcode function {f}: {e}"))?;
        }
        Ok(values[self.density])
    }
}

fn run(code: &[i16], features: &[i32], values: &[i32]) -> Result<i32, String> {
    struct Stack(Vec<i32>);
    impl Stack {
        fn pop(&mut self) -> Result<i32, String> {
            self.0.pop().ok_or_else(|| "stack underflow".into())
        }
        /// The count on top, then that many values.
        fn list(&mut self) -> Result<Vec<i32>, String> {
            let n = self.pop()?;
            if n < 1 || n as usize > self.0.len() {
                return Err(format!("a list of {n}"));
            }
            Ok(self.0.split_off(self.0.len() - n as usize))
        }
    }
    let mut st = Stack(Vec::new());
    let mut result = None;
    let mut i = 0;
    loop {
        let rest = &code[i..];
        i += length(rest)?;
        let v = match rest[0] {
            END => return result.ok_or_else(|| "no result".into()),
            MARK => continue,
            POP_FUNCTION => {
                result = Some(st.pop()?);
                continue;
            }
            IF => {
                // True: on to the first mark. False: to the second, past the first branch's END.
                let mut skip = if st.pop()? == 0 { 2 } else { 1 };
                while skip > 0 {
                    let n = code[i..].windows(3).position(|w| w == [MARK, MARK_BODY, MARK]).ok_or("a branch without its mark")?;
                    i += n + 3;
                    skip -= 1;
                }
                continue;
            }
            PUSH => match rest[1] {
                FUNCTION => values[rest[2] as usize],
                FEATURE => features[rest[2] as usize],
                _ => (rest[2] as i32) << 16 | rest[3] as u16 as i32,
            },
            0x10 => tanh(st.pop()?),
            0x1B => st.list()?.iter().fold(0i32, |a, &b| a.wrapping_add(b)),
            0x1C => {
                let l = st.list()?;
                l.iter().fold(0i32, |a, &b| a.wrapping_add(b)) / l.len() as i32
            }
            0x1D => st.list()?.into_iter().max().unwrap_or(0),
            0x1E => st.list()?.into_iter().min().unwrap_or(0),
            0x1F | 0x20 | 0x21 | 0x24 => {
                let (no, yes, b, a) = (st.pop()?, st.pop()?, st.pop()?, st.pop()?);
                let test = match rest[0] {
                    0x1F => a > b,
                    0x20 => a < b,
                    0x21 => a == b,
                    _ => a != b,
                };
                if test { yes } else { no }
            }
            0x40 => (st.pop()? == 0) as i32,
            op => {
                let (b, a) = (st.pop()?, st.pop()?);
                match op {
                    3 => a.wrapping_add(b),
                    4 => a.wrapping_sub(b),
                    5 => a.wrapping_mul(b),
                    6 if b == 0 => return Err("division by zero".into()),
                    6 => a.wrapping_div(b),
                    _ => (a > b) as i32,
                }
            }
        };
        st.0.push(v);
    }
}

/// tanh in thousandths.
fn tanh(x: i32) -> i32 {
    super::ftol((x as f64 * 0.001f32 as f64).tanh() * 1000.0)
}
