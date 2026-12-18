//! Clean-room translation of FDIA's `subject` module (root `FUN_1003bea0` @ RVA `0x3bea0`).
//!
//! All 42 functions are translated leaves-first from Ghidra decompiled C (and x86 ASM for the
//! two float-flagged functions `0x3698c` and `0x3df5c`).

/// Output subject bounding box written by `FUN_1003ceb8` (12 bytes / 6 `i16`s per entry).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubjectBox {
    pub x0: i16,
    pub y0: i16,
    pub x1: i16,
    pub y1: i16,
    pub class_id: i16,
    pub label: i16,
}

// Globals from `globals.json`:
// - DAT_10127d60, DAT_10137840, DAT_10138280: all-zero 640-i32 stack initializer buffers.
// - _DAT_10128760: f64 = 2.0
// - _DAT_10138260: f64 = 1000.0
// - _DAT_10138268: f64 = 1.0
// - _DAT_10138270: f64 = 0.0
const F64_10128760: f64 = 2.0;
const F64_10138260: f64 = 1000.0;
const F64_10138268: f64 = 1.0;
const F64_10138270: f64 = 0.0;

/// RVA `0x35548`: `FUN_10035548`
fn fun_10035548(param_1: &mut [i32], param_2: i32, param_3: i32) -> i32 {
    let mut local_a10 = [0i32; 640];
    let mut i_var7 = param_1[1];
    let mut i_var13 = param_1[0];
    let copy_len = (param_2 * param_3) as usize;

    loop {
        local_a10[..copy_len].copy_from_slice(&param_1[..copy_len]);
        let mut local_a38 = i_var7;
        if i_var7 <= i_var13 {
            let mut i_var9 = i_var7;
            loop {
                let idx9 = (i_var9 * 5) as usize;
                let i_var1 = local_a10[idx9 + 4];
                if i_var1 != 0 {
                    let mut local_a30 = local_a10[idx9];
                    let mut local_a2c = local_a10[idx9 + 1];
                    let mut local_a24 = local_a10[idx9 + 2];
                    let mut local_a34 = local_a10[idx9 + 3];
                    let mut i_var8 = i_var9 + 1;
                    let mut local_a44 = (local_a30 + local_a2c) / 2;
                    let mut local_a40 = (local_a24 + local_a34) / 2;
                    if i_var8 <= i_var13 {
                        let mut i_var6 = (i_var8 * 5) as usize;
                        loop {
                            if i_var1 == local_a10[i_var6 + 4] {
                                let i_var2 = local_a10[i_var6];
                                let i_var3 = local_a10[i_var6 + 1];
                                let i_var4 = local_a10[i_var6 + 2];
                                let i_var5 = local_a10[i_var6 + 3];
                                let i_var10 = (i_var2 + i_var3) / 2;
                                let i_var14 = (i_var4 + i_var5) / 2;
                                if ((local_a30 <= i_var10 && i_var10 <= local_a2c)
                                    && (local_a24 <= i_var14 && i_var14 <= local_a34))
                                    || ((i_var2 <= local_a44 && local_a44 <= i_var3)
                                        && (i_var4 <= local_a40 && local_a40 <= i_var5))
                                {
                                    if i_var2 <= local_a30 {
                                        local_a30 = i_var2;
                                    }
                                    local_a10[i_var6 + 4] = 0;
                                    if local_a2c <= i_var3 {
                                        local_a2c = i_var3;
                                    }
                                    if i_var4 <= local_a24 {
                                        local_a24 = i_var4;
                                    }
                                    if local_a34 <= i_var5 {
                                        local_a34 = i_var5;
                                    }
                                    local_a44 = (local_a30 + local_a2c) / 2;
                                    local_a40 = (local_a24 + local_a34) / 2;
                                }
                            }
                            i_var6 += 5;
                            i_var8 += 1;
                            if i_var8 > i_var13 {
                                break;
                            }
                        }
                    }
                    let dst = (local_a38 * param_2) as usize;
                    local_a38 += 1;
                    param_1[dst] = local_a30;
                    param_1[dst + 1] = local_a2c;
                    param_1[dst + 2] = local_a24;
                    param_1[dst + 3] = local_a34;
                    param_1[dst + 4] = i_var1;
                }
                i_var9 += 1;
                if i_var9 > i_var13 {
                    break;
                }
            }
        }
        if i_var13 == local_a38 - 1 {
            break;
        }
        i_var13 = local_a38 - 1;
    }
    param_1[0] = i_var13;
    let _ = &mut i_var7;
    0
}

/// RVA `0x40834`: `FUN_10040834`
fn fun_10040834(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i16],
    param_7: &mut i32,
) {
    let mut i_var1 = *param_7;
    let mut i_var2 = 1;
    if 0 < i_var1 {
        loop {
            let i_var4 = param_4[i_var2 as usize] as i32;
            if i_var2 != i_var4 {
                param_4[i_var2 as usize] = param_4[i_var4 as usize];
                i_var1 = *param_7;
            }
            i_var2 += 1;
            if i_var2 > i_var1 {
                break;
            }
        }
    }
    let mut i_var4 = 0;
    let mut i_var2 = 0;
    let mut i_var3 = 1;
    if 0 < i_var1 {
        loop {
            let cur = param_4[i_var3 as usize] as i32;
            if i_var2 < cur {
                i_var4 += 1;
                param_4[i_var3 as usize] = i_var4 as i16;
                i_var2 = cur;
            } else {
                param_4[i_var3 as usize] = param_4[cur as usize];
            }
            i_var3 += 1;
            if i_var3 > *param_7 {
                break;
            }
        }
    }
    *param_7 = i_var4;
    let total = param_3 * param_2;
    let mut idx = 0usize;
    if 0 < total {
        let total_u = total as usize;
        loop {
            let v = param_1[idx] as i32;
            idx += 1;
            if v != 0 {
                param_1[idx - 1] = param_4[v as usize];
            }
            if idx >= total_u {
                break;
            }
        }
    }
}

/// RVA `0x3f6ec`: `FUN_1003f6ec`
fn fun_1003f6ec(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: i32,
    param_5: &mut i32,
) -> i32 {
    let local_38 = (param_3 * param_2) / 2;
    let total = (param_2 * param_3) as usize;
    let mut local_90 = vec![0i16; total];
    let mut local_44 = vec![0i16; local_38 as usize];

    local_90[..total].copy_from_slice(&param_1[..total]);
    let border_val: i16 = if param_4 != 0 { 1 } else { 0 };
    let mut local_28: i32 = if param_4 != 0 { 1 } else { 0 };

    if 0 < param_2 {
        for x in 0..param_2 {
            param_1[x as usize] = border_val;
        }
    }
    if 0 < param_3 {
        for y in 0..param_3 {
            param_1[(y * param_2) as usize] = border_val;
        }
    }
    local_44[0] = 0;
    local_44[1] = 1;

    if 0 < param_2 {
        let last_row = (param_3 - 1) * param_2;
        for x in 0..param_2 {
            local_90[(last_row + x) as usize] = 0xff;
            local_90[x as usize] = 0xff;
        }
    }
    if 0 < param_3 {
        for y in 0..param_3 {
            let row = y * param_2;
            local_90[(row + param_2 - 1) as usize] = 0xff;
            local_90[row as usize] = 0xff;
        }
    }

    local_28 += 1;
    let mut local_24 = 1;
    if 1 < param_3 {
        let w = param_2 as usize;
        loop {
            if 1 < param_2 {
                let mut x = 1;
                let row = (local_24 as usize) * w;
                let prev_row = row - w;
                loop {
                    let cur_x = x as usize;
                    x += 1;
                    if local_90[row + cur_x] == 0 {
                        param_1[row + cur_x] = 0;
                    } else {
                        let s_var2 = local_90[prev_row + cur_x];
                        let s_var3 = local_44[param_1[row + cur_x - 1] as usize];
                        let i_var10 = s_var3 as i32;
                        let s_var4 = local_44[param_1[prev_row + cur_x] as usize];
                        let i_var7 = s_var4 as i32;
                        if local_90[row + cur_x - 1] == 0 {
                            if s_var2 == 0 {
                                local_44[local_28 as usize] = local_28 as i16;
                                let next_label = local_28 + 1;
                                param_1[row + cur_x] = local_28 as i16;
                                local_28 = next_label;
                                if next_label == local_38 {
                                    return 0x100;
                                }
                            } else {
                                param_1[row + cur_x] = s_var4;
                            }
                        } else {
                            param_1[row + cur_x] = s_var3;
                            if s_var2 != 0 {
                                if i_var7 < i_var10 {
                                    local_44[i_var10 as usize] = s_var4;
                                } else if i_var10 < i_var7 {
                                    local_44[i_var7 as usize] = s_var3;
                                }
                            }
                        }
                    }
                    if x >= param_2 {
                        break;
                    }
                }
            }
            local_24 += 1;
            if local_24 >= param_3 {
                break;
            }
        }
    }
    *param_5 = local_28 - 1;
    fun_10040834(param_1, param_2, param_3, &mut local_44, param_5);
    0
}

/// RVA `0x40c00`: `FUN_10040c00`
fn fun_10040c00(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut [i16]) {
    let total = (param_2 * param_3) as usize;
    param_4[..total].copy_from_slice(&param_1[..total]);
    if 0 < param_2 {
        let last_row = (param_3 - 1) * param_2;
        for x in 0..param_2 {
            param_4[(last_row + x) as usize] = 0xff;
            param_4[x as usize] = 0xff;
        }
    }
    if 0 < param_3 {
        for y in 0..param_3 {
            let row = y * param_2;
            param_4[(row + param_2 - 1) as usize] = 0xff;
            param_4[row as usize] = 0xff;
        }
    }
    let w = param_2 as usize;
    let mut y = 1;
    if 1 < param_3 - 1 {
        loop {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let mut x = 1;
                loop {
                    let cx = x as usize;
                    x += 1;
                    if param_4[row + cx] != 0 {
                        let v = (param_4[row + cx + 1] as u16)
                            & (param_4[row + cx - 1] as u16)
                            & (param_4[row + w + cx] as u16)
                            & (param_4[row - w + cx] as u16);
                        param_1[row + cx] = v as i16;
                    }
                    if x >= param_2 - 1 {
                        break;
                    }
                }
            }
            y += 1;
            if y >= param_3 - 1 {
                break;
            }
        }
    }
}

/// RVA `0x40f38`: `FUN_10040f38`
fn fun_10040f38(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut [i16]) {
    let total = (param_2 * param_3) as usize;
    param_4[..total].copy_from_slice(&param_1[..total]);
    let w = param_2 as usize;
    let mut y = 1;
    if 1 < param_3 - 1 {
        loop {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let mut x = 1;
                loop {
                    let cx = x as usize;
                    x += 1;
                    if param_4[row + cx] == 0 {
                        let v = (param_4[row + cx + 1] as u16)
                            | (param_4[row + cx - 1] as u16)
                            | (param_4[row + w + cx] as u16)
                            | (param_4[row - w + cx] as u16);
                        param_1[row + cx] = v as i16;
                    }
                    if x >= param_2 - 1 {
                        break;
                    }
                }
            }
            y += 1;
            if y >= param_3 - 1 {
                break;
            }
        }
    }
}

/// RVA `0x357c8`: `FUN_100357c8`
fn fun_100357c8(
    param_1: &[i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_5: i32,
) -> i32 {
    let i_var14 = (param_2 * param_3) as usize;
    let mut local_84 = vec![0i16; i_var14];
    let mut local_38 = vec![0i16; i_var14];

    let mut local_e0 = param_4[1];
    let i_var3 = param_4[0];
    let mut local_d4 = local_e0;
    let mut local_14 = 0;

    if local_e0 <= i_var3 {
        loop {
            for v in &mut local_84[..i_var14] {
                *v = 0xff;
            }
            let idx = (local_e0 * param_5) as usize;
            let i_var7 = param_4[idx];
            let i_var4 = param_4[idx + 1];
            let i_var5 = param_4[idx + 2];
            let i_var6 = param_4[idx + 3];
            let i_var16 = param_4[idx + 4];

            let i_var10 = if 2 < i_var7 { i_var7 } else { 2 };
            let mut i_var8 = if i_var4 <= param_2 - 3 {
                i_var4
            } else {
                param_2 - 3
            };
            let mut i_var17 = if 2 < i_var5 { i_var5 } else { 2 };
            let i_var11_max = if i_var6 <= param_3 - 3 {
                i_var6
            } else {
                param_3 - 3
            };

            let i_var1 = (i_var11_max - i_var17) + 1;
            i_var8 -= i_var10;
            let local_24 = (i_var11_max - i_var17) + 5;
            let local_28 = i_var8 + 5;
            let i_var13 = local_24 * local_28;

            let mut i_var11 = 2;
            if 1 < i_var1 {
                let mut i_var15 = local_28 * 2;
                loop {
                    let mut i_var12 = 2;
                    if 1 < i_var8 + 1 {
                        let mut src_idx = (param_2 * i_var17 + i_var10) as usize;
                        loop {
                            if (i_var16 as i16) == param_1[src_idx] {
                                local_84[(i_var15 + i_var12) as usize] = 0;
                            } else {
                                local_84[(i_var15 + i_var12) as usize] = 0xff;
                            }
                            src_idx += 1;
                            i_var12 += 1;
                            if i_var12 > i_var8 + 1 {
                                break;
                            }
                        }
                    }
                    i_var15 += local_28;
                    i_var17 += 1;
                    i_var11 += 1;
                    if i_var11 > i_var1 {
                        break;
                    }
                }
            }

            fun_10040c00(&mut local_84, local_28, local_24, &mut local_38);
            let err = fun_1003f6ec(&mut local_84, local_28, local_24, 0xff, &mut local_14);
            if err != 0 {
                return err;
            }

            let mut count_one = 0;
            for i in 0..(i_var13 as usize) {
                if local_84[i] == 1 {
                    local_84[i] = 0xff;
                    count_one += 1;
                } else {
                    local_84[i] = 0;
                }
            }

            fun_10040f38(&mut local_84, local_28, local_24, &mut local_38);
            let mut count_nz = 0;
            for i in 0..(i_var13 as usize) {
                if local_84[i] != 0 {
                    count_nz += 1;
                }
            }

            let diff = count_nz - count_one;
            if (diff * diff) / (i_var13 - count_nz) < 0x12 {
                let dst = (param_5 * local_d4) as usize;
                local_d4 += 1;
                param_4[dst] = i_var7;
                param_4[dst + 1] = i_var4;
                param_4[dst + 2] = i_var5;
                param_4[dst + 3] = i_var6;
                param_4[dst + 4] = (i_var16 as i16) as i32;
            }

            local_e0 += 1;
            if local_e0 > i_var3 {
                break;
            }
        }
    }
    param_4[0] = local_d4 - 1;
    0
}

/// RVA `0x35c34`: `FUN_10035c34`
fn fun_10035c34(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_5: i32,
) -> i32 {
    let total = (param_2 * param_3) as usize;
    let mut local_88 = vec![0i16; total];
    let i_var2 = param_4[0];
    let mut i_var7 = 1;
    if 0 < i_var2 {
        loop {
            let base = (i_var7 * param_5) as usize;
            let i_var3 = param_4[base];
            let local_14 = param_4[base + 1];
            let mut i_var6 = param_4[base + 2];
            let i_var4 = param_4[base + 3];
            let i_var5 = param_4[base + 4];
            if i_var6 <= i_var4 {
                let mut row = i_var6 * param_2;
                loop {
                    if i_var3 <= local_14 {
                        let mut x = i_var3;
                        loop {
                            if param_1[(row + x) as usize] == (i_var5 as i16) {
                                local_88[(row + x) as usize] = i_var7 as i16;
                            }
                            x += 1;
                            if x > local_14 {
                                break;
                            }
                        }
                    }
                    row += param_2;
                    i_var6 += 1;
                    if i_var6 > i_var4 {
                        break;
                    }
                }
            }
            param_4[base + 4] = i_var7;
            i_var7 += 1;
            if i_var7 > i_var2 {
                break;
            }
        }
    }
    param_1[..total].copy_from_slice(&local_88);
    0
}

/// RVA `0x35dc8`: `FUN_10035dc8`
fn fun_10035dc8(param_1: &[i16], param_2: i32, param_4: &mut [i32], param_5: i32) {
    let i_var2 = param_4[0];
    let mut local_40 = param_4[1];
    if local_40 <= i_var2 {
        let mut src_idx = (local_40 * param_5) as usize;
        let mut local_3c = local_40;
        loop {
            let i_var3 = param_4[src_idx];
            let i_var4 = param_4[src_idx + 1];
            let i_var5 = param_4[src_idx + 2];
            let i_var6 = param_4[src_idx + 3];
            let i_var7 = param_4[src_idx + 4];
            let mut local_18 = 0;
            if i_var5 <= i_var6 {
                let mut row = i_var5 * param_2;
                let mut y = i_var5;
                loop {
                    if i_var3 <= i_var4 {
                        let mut x = i_var3;
                        loop {
                            if param_1[(row + x) as usize] == (i_var7 as i16) {
                                local_18 += 1;
                            }
                            x += 1;
                            if x > i_var4 {
                                break;
                            }
                        }
                    }
                    row += param_2;
                    y += 1;
                    if y > i_var6 {
                        break;
                    }
                }
            }
            if (0x14 < local_18)
                && (0x2c < ((local_18 * 100) / ((i_var4 - i_var3) + 1)) / ((i_var6 - i_var5) + 1))
            {
                let dst = (local_40 * param_5) as usize;
                local_40 += 1;
                param_4[dst] = i_var3;
                param_4[dst + 1] = i_var4;
                param_4[dst + 2] = i_var5;
                param_4[dst + 3] = i_var6;
                param_4[dst + 4] = (i_var7 as i16) as i32;
            }
            src_idx += param_5 as usize;
            local_3c += 1;
            if local_3c > i_var2 {
                break;
            }
        }
    }
    param_4[0] = local_40 - 1;
}

/// RVA `0x35f2c`: `FUN_10035f2c`
fn fun_10035f2c(
    param_1: &mut [u8],
    param_2: i32,
    param_4: &[i16],
    param_5: i32,
    param_6: i32,
    param_7: i32,
) {
    if 0 < param_6 {
        let mut i_var2 = 0usize;
        for i_var4 in 0..param_6 {
            let mut dst = i_var2;
            if 0 < param_5 {
                let src_row = (param_5 * i_var4) as usize;
                for i_var7 in 0..param_5 {
                    let u_var1 = param_4[src_row + i_var7 as usize] as u8;
                    if 0 < param_7 {
                        for _ in 0..param_7 {
                            param_1[dst] = u_var1;
                            dst += 1;
                        }
                    }
                }
            }
            let row_bytes = (param_7 * param_5) as usize;
            let mut pu_var6 = i_var2;
            if 1 < param_7 {
                for _ in 1..param_7 {
                    let next_row = pu_var6 + param_2 as usize;
                    param_1.copy_within(i_var2..i_var2 + row_bytes, next_row);
                    pu_var6 = next_row;
                }
            }
            i_var2 += (param_7 * param_2) as usize;
        }
    }
}

/// RVA `0x35414`: `FUN_10035414`
fn fun_10035414(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_5: i32,
    param_6: i32,
    param_7: &mut [u8],
    param_8: i32,
    param_10: i32,
) -> i32 {
    fun_10035dc8(param_1, param_2, param_4, param_5);
    let i_var1 = fun_10035548(param_4, param_5, param_6);
    if i_var1 != 0 {
        return i_var1;
    }
    let i_var1 = fun_100357c8(param_1, param_2, param_3, param_4, param_5);
    if i_var1 != 0 {
        return i_var1;
    }
    let i_var1 = fun_10035c34(param_1, param_2, param_3, param_4, param_5);
    if i_var1 != 0 {
        return i_var1;
    }
    let i_var1 = param_4[0];
    if (param_10 != 1) && (0 < i_var1) {
        let mut idx = 0usize;
        for _ in 1..=i_var1 {
            idx += param_5 as usize;
            param_4[idx] *= param_10;
            param_4[idx + 1] = param_10 - 1 + param_4[idx + 1] * param_10;
            param_4[idx + 2] *= param_10;
            param_4[idx + 3] = param_10 - 1 + param_4[idx + 3] * param_10;
        }
    }
    fun_10035f2c(param_7, param_8, param_1, param_2, param_3, param_10);
    0
}

/// RVA `0x368d0`: `FUN_100368d0`
fn fun_100368d0(
    param_1: &[i32],
    param_4: &[i32],
    param_7: &mut [u8],
    param_8: i32,
    param_9: i32,
    param_10: &[i16],
) -> i32 {
    let n = param_8 * param_9;
    for b in &mut param_7[..n as usize] {
        *b = 0;
    }
    let mut local_8 = 0;
    if 0 < n {
        for i in 0..(n as usize) {
            let i_var1 = param_1[i];
            let i_var2 = param_4[i];
            let i_var6 = i_var1 / 4;
            let idx_x = i_var6 + 0x19;
            let i_var3 = i_var2 / 4;
            let idx_y = i_var3 + 0x1f;
            if (0..0x40).contains(&idx_x)
                && (0..0x40).contains(&idx_y)
                && (1 < param_10[(idx_y * 0x40 + idx_x) as usize])
            {
                param_7[i] = 0xff;
                local_8 += 1;
            }
        }
    }
    local_8
}

/// RVA `0x40260`: `FUN_10040260`
fn fun_10040260(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut i32) -> i32 {
    let i_var11 = (param_3 * param_2) / 2;
    let total = (param_2 * param_3) as usize;
    let mut local_68 = vec![0i16; total];
    let mut local_1c = vec![0i16; i_var11 as usize];

    if 0 < param_2 {
        let last_row = (param_3 - 1) * param_2;
        for x in 0..param_2 {
            param_1[(last_row + x) as usize] = 0;
            param_1[x as usize] = 0;
        }
    }
    if 0 < param_3 {
        for y in 0..param_3 {
            let row = y * param_2;
            param_1[(row + param_2 - 1) as usize] = 0;
            param_1[row as usize] = 0;
        }
    }

    local_68[..total].copy_from_slice(&param_1[..total]);
    let mut local_74 = 1;
    let w = param_2 as usize;

    if 1 < param_3 - 1 {
        let mut y = 1;
        loop {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let prev_row = row - w;
                let mut x = 1;
                loop {
                    let cx = x as usize;
                    x += 1;
                    if local_68[row + cx] == 0 {
                        param_1[row + cx] = 0;
                    } else {
                        let s_var1 = local_68[prev_row + cx + 1];
                        let s_var2 = local_68[prev_row + cx];
                        let s_var3 = local_68[prev_row + cx - 1];
                        let s_var4 = local_1c[param_1[row + cx - 1] as usize];
                        let i_var10 = s_var4 as i32;
                        let s_var5 = local_1c[param_1[prev_row + cx + 1] as usize];
                        let i_var14 = s_var5 as i32;
                        let s_var6 = local_1c[param_1[prev_row + cx] as usize];
                        let s_var7 = local_1c[param_1[prev_row + cx - 1] as usize];

                        if local_68[row + cx - 1] == 0 {
                            if s_var1 == 0 {
                                if s_var2 == 0 {
                                    if s_var3 == 0 {
                                        local_1c[local_74 as usize] = local_74 as i16;
                                        param_1[row + cx] = local_74 as i16;
                                        local_74 += 1;
                                        if local_74 == i_var11 {
                                            return 0x100;
                                        }
                                    } else {
                                        param_1[row + cx] = s_var7;
                                    }
                                } else {
                                    param_1[row + cx] = s_var6;
                                }
                            } else {
                                param_1[row + cx] = s_var5;
                                if s_var3 != 0 {
                                    if (s_var7 as i32) < i_var14 {
                                        local_1c[i_var14 as usize] = s_var7;
                                    } else {
                                        local_1c[s_var7 as usize] = s_var5;
                                    }
                                }
                            }
                        } else {
                            param_1[row + cx] = s_var4;
                            if s_var1 == 0 {
                                if s_var2 != 0 {
                                    if (s_var6 as i32) < i_var10 {
                                        local_1c[i_var10 as usize] = s_var6;
                                    } else {
                                        local_1c[s_var6 as usize] = s_var4;
                                    }
                                }
                            } else if i_var14 < i_var10 {
                                local_1c[i_var10 as usize] = s_var5;
                            } else {
                                local_1c[i_var14 as usize] = s_var4;
                            }
                        }
                    }
                    if x >= param_2 - 1 {
                        break;
                    }
                }
            }
            y += 1;
            if y >= param_3 - 1 {
                break;
            }
        }
    }

    *param_4 = local_74 - 1;
    fun_10040834(param_1, param_2, param_3, &mut local_1c, param_4);
    0
}

/// RVA `0x3698c`: `FUN_1003698c` (float-flagged: ASM verified `FLDCW 0xc00; FISTP` truncation toward zero).
fn fun_1003698c(
    param_1: &[i32],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i16],
    param_5: i32,
    param_6: i32,
    param_7: &mut i32,
    param_8: &mut i32,
) -> i32 {
    let mut local_6c: i32 = 0;
    let mut local_84: i32 = 0;
    let mut local_70: i32 = 0;
    let limit_y = param_3 - 1;

    if 1 < limit_y {
        for y in 1..limit_y {
            if 1 < param_2 - 1 {
                let row = (y * param_2) as usize;
                for x in 1..(param_2 - 1) {
                    let i_var5 = param_1[row + x as usize];
                    if i_var5 != 0 {
                        local_6c = local_6c.wrapping_add(i_var5);
                        local_70 += 1;
                        local_84 = local_84.wrapping_add(i_var5.wrapping_mul(i_var5));
                    }
                }
            }
        }
    }
    if local_70 == 0 {
        local_70 = 1;
    }

    let mean = local_6c / local_70;
    let sq_mean = local_6c.wrapping_mul(local_6c) / local_70;
    let var = local_84.wrapping_sub(sq_mean) / local_70;
    let d_var6 = (var as f64).sqrt();
    // ASM (`36add: OR EAX, 0xc00; FISTP`) sets truncate-toward-zero rounding mode.
    *param_8 = ((d_var6 * F64_10128760) as i32).wrapping_add(mean);

    for v in &mut param_4[..(param_5 * param_6) as usize] {
        *v = 0;
    }

    if 1 < limit_y {
        for y in 1..limit_y {
            if 1 < param_2 - 1 {
                let src_row = (y * param_2) as usize;
                let dst_row = (y * param_5) as usize;
                for x in 1..(param_2 - 1) {
                    let ux = x as usize;
                    if mean < param_1[src_row + ux] {
                        param_4[dst_row + ux] = 0xff;
                    }
                }
            }
        }
    }

    fun_10040260(param_4, param_5, param_6, param_7)
}

/// RVA `0x36c24`: `FUN_10036c24`
fn fun_10036c24(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_5: i32,
    param_7: i32,
    param_8: i32,
) -> i32 {
    let total = (param_2 * param_3) as usize;
    let mut local_5c = vec![0i16; total];

    let i_var5 = (param_8 + 0x28) / 2 + 1;
    let i_var8 = (param_8 + 0x5c) / 2 + 1;
    let i_var1 = (param_3 * 3 - 6) / 4 + 1;
    let i_var2 = (param_3 - 2) / 2 + 1;
    let min_x_high = (param_8 + 0x10) / 2 + 1;
    let min_y_low = (param_3 - 2) / 4 + 1;
    let mut local_70 = 0;

    if 0 < param_7 {
        for i_var9 in 1..=param_7 {
            let base = (i_var9 * param_5) as usize;
            param_4[base + 4] = 0;
            if (param_4[base + 3] != 0) && (i_var1 <= param_4[base + 1]) {
                let mut local_68 = 0;
                if 0 < param_3 {
                    for y in 0..param_3 {
                        let row = (y * param_2) as usize;
                        for x in 0..param_2 {
                            if (param_1[row + x as usize] as i32 == i_var9) && (local_68 < x) {
                                local_68 = x;
                            }
                        }
                    }
                }
                if (param_4[base] < min_x_high) || (i_var8 < param_4[base]) || (local_68 < i_var5) {
                    param_4[base + 4] = 0xff;
                } else {
                    local_70 = 0xff;
                }
            }
        }
    }

    if 0 < param_7 {
        for i_var9 in 1..=param_7 {
            let base = (i_var9 * param_5) as usize;
            if (param_4[base + 3] != 0) && (param_4[base + 1] < i_var1)
                && (local_70 == 0xff
                    || (i_var8 < param_4[base])
                    || (param_4[base] < i_var5)
                    || (param_4[base + 1] < i_var2))
                {
                    param_4[base + 4] = 0xff;
                }
        }
    }

    if 0 < param_7 {
        for i_var1_idx in 1..=param_7 {
            let base = (i_var1_idx * param_5) as usize;
            if (param_4[base + 3] == 0)
                && (param_4[base + 1] < i_var2)
                && ((param_4[base + 1] < min_y_low) || (param_4[base] < i_var5))
            {
                param_4[base + 4] = 0xff;
            }
        }
    }

    if 0 < param_3 {
        for y in 0..param_3 {
            let row = (y * param_2) as usize;
            for x in 0..param_2 {
                let lbl = param_1[row + x as usize] as i32;
                if lbl != 0 {
                    local_5c[row + x as usize] = param_4[(lbl * param_5 + 4) as usize] as i16;
                }
            }
        }
    }

    param_1[..total].copy_from_slice(&local_5c);
    0
}

/// RVA `0x3705c`: `FUN_1003705c`
fn fun_1003705c(
    param_1: &[i32],
    param_4: &[i32],
    param_7: &mut [u8],
    param_8: i32,
    param_9: i32,
    param_10: &[i16],
    param_11: i32,
) -> i32 {
    let total = (param_8 * param_9) as usize;
    let mut i_var3 = 0;
    let mut i_var4 = 0;
    if 0 < param_8 * param_9 {
        for i in 0..total {
            i_var4 = i_var3;
            if param_7[i] != 0 {
                i_var4 = i_var3 + 1;
                let idx = (param_4[i] * param_11 + param_1[i]) as usize;
                if param_10[idx] != 0 {
                    param_7[i] = 0;
                    i_var4 = i_var3;
                }
            }
            i_var3 = i_var4;
        }
    }
    i_var4
}

/// RVA `0x370d0`: `FUN_100370d0`
fn fun_100370d0(
    param_1: &mut [i32],
    param_4: &mut [i32],
    param_7: &mut [i32],
    param_8: i32,
    param_9: i32,
    param_10: &[u8],
    param_11: i32,
    param_12: i32,
    param_13: i32,
    param_14: i32,
) {
    for v in &mut param_7[..(param_8 * param_9) as usize] {
        *v = 0;
    }
    let total = param_11 * param_12;
    if 0 < total {
        for i in 0..(total as usize) {
            if param_10[i] != 0 {
                let i_var5 = (param_1[i] + param_14) / 2;
                let i_var4 = (param_4[i] + param_13) / 2 + 1;
                let hist_idx = (param_8 * i_var4 + i_var5 + 1) as usize;
                param_7[hist_idx] += 1;
                param_1[i] = i_var5 + 1;
                param_4[i] = i_var4;
            }
        }
    }
}

/// RVA `0x3718c`: `FUN_1003718c`
fn fun_1003718c(
    param_1: &[i32],
    param_2: i32,
    param_3: i32,
    param_4: &[i16],
    param_5: i32,
    param_7: &mut [i32],
    param_8: i32,
    param_9: i32,
    param_10: i32,
    param_11: i32,
) {
    for v in &mut param_7[..(param_8 * param_9) as usize] {
        *v = 0;
    }
    let mut local_14 = 0;
    if 0 < param_3 {
        for y in 0..param_3 {
            let row1 = (y * param_2) as usize;
            let row4 = (y * param_5) as usize;
            if 0 < param_2 {
                for x in 0..param_2 {
                    let lbl = param_4[row4 + x as usize] as i32;
                    if lbl != 0 {
                        let base = (lbl * param_8) as usize;
                        let val = param_1[row1 + x as usize];
                        local_14 += val;
                        param_7[base + 4] += val;
                        if param_7[base + 2] < val {
                            param_7[base] = x;
                            param_7[base + 1] = y;
                            param_7[base + 2] = val;
                        }
                    }
                }
            }
        }
    }
    if 0 < param_10 {
        for k in 1..=param_10 {
            let base = (k * param_8) as usize;
            if (param_11 <= param_7[base + 2]) && (6 < (param_7[base + 4] * 100) / local_14) {
                param_7[base + 3] = 0xff;
            }
        }
    }
}

/// RVA `0x36054`: `FUN_10036054`
fn fun_10036054(
    param_1: &[i16],
    param_4: &[i16],
    param_7: &[i16],
    param_10: &[i16],
    param_13: &mut [i16],
    param_14: i32,
    param_15: i32,
) -> i32 {
    let i_var5 = (param_14 * param_15) as usize;
    let mut local_a0 = vec![0i32; i_var5];
    let mut local_54 = vec![0i32; i_var5];
    let mut local_48 = vec![0u8; i_var5];

    for i in 0..i_var5 {
        let g = param_7[i] as i32;
        let b = param_10[i] as i32;
        let r = param_4[i] as i32;
        local_a0[i] = r - g;
        local_54[i] = b - g;
    }

    let i_var7 = fun_100368d0(&local_a0, &local_54, &mut local_48, param_14, param_15, param_1);
    if i_var7 == 0 {
        return 0x100;
    }
    if (i_var7 * 100) / (param_14 * param_15) < 6 {
        for i in 0..i_var5 {
            param_13[i] = local_48[i] as i16;
        }
        return 0;
    }

    let mut i_var8 = 0x400;
    let mut i_var7 = -0x400;
    let mut local_b0 = 0x400;
    let mut local_b4 = -0x400;

    for i in 0..i_var5 {
        let r = param_4[i] as i32;
        let g = param_7[i] as i32;
        let b = param_10[i] as i32;
        local_54[i] = (r + g + b) / 3;
        let v = local_54[i];
        if v < i_var8 {
            i_var8 = v;
        }
        if i_var7 < v {
            i_var7 = v;
        }
        if local_48[i] != 0 {
            local_a0[i] = (r * 0x3c + g * -0x1c + b * -0x20) / 0x3c;
            let c = local_a0[i];
            if local_b4 < c {
                local_b4 = c;
            }
            if c < local_b0 {
                local_b0 = c;
            }
        }
    }

    let local_38 = ((local_b4 - local_b0) + 1) / 2 + 3;
    let local_34 = ((i_var7 - i_var8) + 1) / 2 + 3;
    let mut local_3c = vec![0i32; (local_38 * local_34) as usize];
    let mut local_30 = vec![0i16; (local_38 * local_34) as usize];

    fun_100370d0(
        &mut local_a0,
        &mut local_54,
        &mut local_3c,
        local_38,
        local_34,
        &local_48,
        param_14,
        param_15,
        -i_var8,
        -local_b0,
    );

    let mut local_24 = 0;
    let mut local_20 = 0;
    let err = fun_1003698c(
        &local_3c,
        local_38,
        local_34,
        &mut local_30,
        local_38,
        local_34,
        &mut local_24,
        &mut local_20,
    );
    if err != 0 {
        return err;
    }

    let local_18 = 5;
    let local_14 = local_24 + 1;
    let mut local_1c = vec![0i32; (local_14 * local_18) as usize];

    fun_1003718c(
        &local_3c,
        local_38,
        local_34,
        &local_30,
        local_38,
        &mut local_1c,
        local_18,
        local_14,
        local_24,
        local_20,
    );

    let err = fun_10036c24(
        &mut local_30,
        local_38,
        local_34,
        &mut local_1c,
        local_18,
        local_24,
        -local_b0,
    );
    if err != 0 {
        return err;
    }

    let kept = fun_1003705c(
        &local_a0,
        &local_54,
        &mut local_48,
        param_14,
        param_15,
        &local_30,
        local_38,
    );
    if kept == 0 {
        return 0x100;
    }

    for i in 0..i_var5 {
        param_13[i] = local_48[i] as i16;
    }
    0
}

/// RVA `0x3c980`: `FUN_1003c980`
fn fun_1003c980(param_1: &mut [i16], param_2: i32, param_3: i32) -> i32 {
    let total = (param_2 * param_3) as usize;
    let mut local_78 = vec![0i16; total];
    local_78.copy_from_slice(&param_1[..total]);

    let w = param_2 as usize;
    let mut ai_stack = [0i32; 9];

    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                for x in 1..(param_2 - 1) {
                    let ux = x as usize;
                    for dy in 0..3isize {
                        let r = ((y as isize - 1 + dy) as usize) * w;
                        let base = (dy as usize) * 3;
                        ai_stack[base] = local_78[r + ux - 1] as i32;
                        ai_stack[base + 1] = local_78[r + ux] as i32;
                        ai_stack[base + 2] = local_78[r + ux + 1] as i32;
                    }
                    let mut i_var5 = 4isize;
                    while 0 < i_var5 {
                        let mut i_var4 = i_var5;
                        while i_var4 < 9 {
                            let mut i_var6 = i_var4 - i_var5;
                            while -1 < i_var6 {
                                let i_var1 = ai_stack[i_var6 as usize];
                                if i_var1 <= ai_stack[(i_var5 + i_var6) as usize] {
                                    break;
                                }
                                ai_stack[i_var6 as usize] = ai_stack[(i_var5 + i_var6) as usize];
                                ai_stack[(i_var5 + i_var6) as usize] = i_var1;
                                i_var6 -= i_var5;
                            }
                            i_var4 += 1;
                        }
                        i_var5 /= 2;
                    }
                    param_1[(y as usize) * w + ux] = ai_stack[4] as i16;
                }
            }
        }
    }
    0
}

/// RVA `0x3cb60`: `FUN_1003cb60`
fn fun_1003cb60(
    param_1: &[i16],
    param_2: i32,
    param_4: &mut [i16],
    param_7: &mut [i16],
    param_8: i32,
    param_9: i32,
    param_10: &mut [i16],
) {
    let mut dst_idx = 0usize;
    if 0 < param_9 {
        let mut row_off = 0usize;
        for _ in 0..param_9 {
            let mut src_idx = row_off;
            if 0 < param_8 {
                for _ in 0..param_8 {
                    param_4[dst_idx] = param_1[src_idx];
                    param_7[dst_idx] = param_1[src_idx + 1];
                    param_10[dst_idx] = param_1[src_idx + 2];
                    src_idx += 3;
                    dst_idx += 1;
                }
            }
            row_off += param_2 as usize;
        }
    }
}

/// RVA `0x3cd34`: `FUN_1003cd34`
fn fun_1003cd34(param_1: &mut [i16], param_2: i32, param_3: i32) {
    let total = param_2 * param_3;
    if 0 < total {
        for v in &mut param_1[..total as usize] {
            let mut i_var2 = ((*v as i32 * 800) >> 10) - 0x67;
            if 0x3ff < i_var2 {
                i_var2 = 0x3ff;
            }
            if i_var2 < 1 {
                i_var2 = 0;
            }
            *v = i_var2 as i16;
        }
    }
}

/// RVA `0x3c47c`: `FUN_1003c47c`
fn fun_1003c47c(
    param_1: &[i16],
    param_2: i32,
    param_4: &mut [i16],
    param_5: i32,
    param_6: i32,
    param_7: &mut [i16],
    param_8: i32,
    param_9: i32,
    param_10: &mut [i16],
    param_11: i32,
    param_12: i32,
    param_13: i32,
) -> i32 {
    let i_var12 = param_13 * param_9;
    let i_var9 = param_13 * param_8;
    let buf_len = (i_var9 * i_var12) as usize;
    let mut local_74 = vec![0i16; buf_len];
    let mut local_28 = vec![0i16; buf_len];
    let mut local_1c = vec![0i16; buf_len];

    fun_1003cb60(
        param_1,
        param_2,
        &mut local_74,
        &mut local_28,
        i_var9,
        i_var12,
        &mut local_1c,
    );
    fun_1003cd34(&mut local_74, i_var9, i_var12);
    fun_1003cd34(&mut local_28, i_var9, i_var12);
    fun_1003cd34(&mut local_1c, i_var9, i_var12);

    let area = param_13 * param_13;
    if 0 < param_9 {
        let mut y_base = 0;
        for y in 0..param_9 {
            if 0 < param_8 {
                let mut x_base = 0;
                for x in 0..param_8 {
                    let mut sum0 = 0i32;
                    let mut sum1 = 0i32;
                    let mut sum2 = 0i32;
                    if 0 < param_13 {
                        for dy in 0..param_13 {
                            let row = ((y_base + dy) * i_var9) as usize;
                            for dx in 0..param_13 {
                                let idx = row + (x_base + dx) as usize;
                                sum0 += local_74[idx] as i32;
                                sum1 += local_28[idx] as i32;
                                sum2 += local_1c[idx] as i32;
                            }
                        }
                    }
                    x_base += param_13;
                    param_4[(y * param_5 + x) as usize] = (sum0 / area) as i16;
                    param_7[(y * param_8 + x) as usize] = (sum1 / area) as i16;
                    param_10[(y * param_11 + x) as usize] = (sum2 / area) as i16;
                }
            }
            y_base += param_13;
        }
    }

    let err = fun_1003c980(param_4, param_5, param_6);
    if err != 0 {
        return err;
    }
    let err = fun_1003c980(param_7, param_8, param_9);
    if err != 0 {
        return err;
    }
    fun_1003c980(param_10, param_11, param_12)
}

/// RVA `0x3ccc8`: `FUN_1003ccc8`
fn fun_1003ccc8(
    param_1: i32,
    param_2: i32,
    param_3: &mut i32,
    param_4: &mut i32,
    param_5: &mut i32,
) {
    let mut i_var3 = 1;
    let i_var2 = if param_1 <= param_2 { param_1 } else { param_2 };
    let mut i_var1 = i_var2;
    while 0x37 < i_var1 {
        i_var3 += 1;
        i_var1 = i_var2 / i_var3;
    }
    *param_3 = param_1 / i_var3;
    *param_4 = param_2 / i_var3;
    *param_5 = i_var3;
}

/// RVA `0x3ceb8`: `FUN_1003ceb8`
fn fun_1003ceb8(
    param_1: &[i32],
    param_2: i32,
    param_4: &mut [SubjectBox],
    param_5: &mut u8,
) {
    let mut i_var4 = param_1[0];
    if 99 < i_var4 {
        i_var4 = 100;
    }
    *param_5 = i_var4 as u8;
    if 0 < i_var4 {
        for i in 0..i_var4 {
            let src = ((i + 1) * param_2) as usize;
            param_4[i as usize] = SubjectBox {
                x0: param_1[src] as i16,
                y0: param_1[src + 2] as i16,
                x1: param_1[src + 1] as i16,
                y1: param_1[src + 3] as i16,
                class_id: 10,
                label: param_1[src + 4] as i16,
            };
        }
    }
}

/// RVA `0x3d470`: `FUN_1003d470`
fn fun_1003d470(
    param_1: &[i16],
    param_2: i32,
    param_4: &mut [i16],
    param_5: i32,
    param_6: i32,
    param_7: i32,
    param_8: &mut i32,
) -> i32 {
    let i_var8 = (param_6 * param_5) / 2;
    let total = (param_5 * param_6) as usize;
    let mut local_68 = vec![0i16; total];
    let mut local_1c = vec![0i16; i_var8 as usize];

    if 0 < param_5 {
        let r_bot1 = ((param_6 - 1) * param_5) as usize;
        let r_bot2 = ((param_6 - 2) * param_5) as usize;
        let r_top2 = param_5 as usize;
        for x in 0..(param_5 as usize) {
            param_4[r_bot1 + x] = 0;
            param_4[x] = 0;
            param_4[r_bot2 + x] = 0;
            param_4[r_top2 + x] = 0;
        }
    }
    if 0 < param_6 {
        let w = param_5 as usize;
        for y in 0..(param_6 as usize) {
            let row = y * w;
            param_4[row + w - 1] = 0;
            param_4[row] = 0;
            param_4[row + w - 2] = 0;
            param_4[row + 1] = 0;
        }
    }

    local_68[..total].copy_from_slice(&param_4[..total]);
    let mut local_b4 = 1;

    if 2 < param_6 - 2 {
        let w5 = param_5 as usize;
        let w2 = param_2 as usize;
        for local_b8 in 2..(param_6 - 2) {
            if 2 < param_5 - 2 {
                let row5 = (local_b8 as usize) * w5;
                let prev_row5 = row5 - w5;
                let row2 = (local_b8 as usize) * w2;
                let prev_row2 = row2 - w2;
                for i_var6 in 2..(param_5 - 2) {
                    let cx = i_var6 as usize;
                    if local_68[row5 + cx] == 0 {
                        param_4[row5 + cx] = 0;
                    } else {
                        let s_var1 = local_68[prev_row5 + cx];
                        let s_var2 = local_1c[param_4[row5 + cx - 1] as usize];
                        let s_var3 = local_1c[param_4[prev_row5 + cx] as usize];
                        let i_var7 = param_1[row2 + cx - 1] as i32;
                        let i_var5 = param_1[row2 + cx] as i32;
                        let i_var9 = param_1[prev_row2 + cx] as i32;
                        if (local_68[row5 + cx - 1] == 0)
                            || (i_var7 < i_var5 - param_7)
                            || (param_7 + i_var5 < i_var7)
                        {
                            if (s_var1 == 0)
                                || (i_var9 < i_var5 - param_7)
                                || (i_var5 + param_7 < i_var9)
                            {
                                local_1c[local_b4 as usize] = local_b4 as i16;
                                param_4[row5 + cx] = local_b4 as i16;
                                local_b4 += 1;
                                if local_b4 == i_var8 {
                                    return 0x100;
                                }
                            } else {
                                param_4[row5 + cx] = s_var3;
                            }
                        } else {
                            param_4[row5 + cx] = s_var2;
                            if (s_var1 != 0)
                                && (i_var5 - param_7 <= i_var9)
                                && (i_var9 <= param_7 + i_var5)
                            {
                                if (s_var3 as i32) < (s_var2 as i32) {
                                    local_1c[s_var2 as usize] = s_var3;
                                } else {
                                    local_1c[s_var3 as usize] = s_var2;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    *param_8 = local_b4 - 1;
    fun_10040834(param_4, param_5, param_6, &mut local_1c, param_8);
    0
}

/// RVA `0x3dacc`: `FUN_1003dacc`
fn fun_1003dacc(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut i32,
    param_5: i32,
) -> i32 {
    let i_var6 = (param_2 * param_3) as usize;
    let local_58 = (param_2 * param_3) / 2;
    let mut local_5c = vec![0i32; local_58 as usize];

    if 0 < param_2 {
        let last_row = ((param_3 - 1) * param_2) as usize;
        for x in 0..(param_2 as usize) {
            param_1[last_row + x] = 0;
            param_1[x] = 0;
        }
    }
    if 0 < param_3 {
        let w = param_2 as usize;
        for y in 0..(param_3 as usize) {
            let row = y * w;
            param_1[row + w - 1] = 0;
            param_1[row] = 0;
        }
    }

    let w = param_2 as usize;
    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    let i_var5 = param_1[row + cx] as i32;
                    if i_var5 != 0 {
                        let mask = (param_1[row + cx + 1] as u16)
                            & (param_1[row + cx - 1] as u16)
                            & (param_1[row + w + cx] as u16)
                            & (param_1[row - w + cx] as u16);
                        if i_var5 == (mask as i16) as i32 {
                            local_5c[i_var5 as usize] += 1;
                        }
                    }
                }
            }
        }
    }

    local_5c[0] = 0;
    let mut i_var4 = 1;
    if 0 < *param_4 {
        for i in 1..=(*param_4 as usize) {
            if param_5 < local_5c[i] {
                local_5c[i] = i_var4;
                i_var4 += 1;
            } else {
                local_5c[i] = 0;
            }
        }
    }
    *param_4 = i_var4 - 1;
    for v in &mut param_1[..i_var6] {
        *v = local_5c[*v as usize] as i16;
    }
    0
}

/// RVA `0x3df5c`: `FUN_1003df5c` (float-flagged: ASM verified `FLDCW 0xc00; FISTP` truncation toward zero).
fn fun_1003df5c(
    param_1: &[i16],
    param_2: i32,
    param_4: &[i16],
    param_5: i32,
    param_6: i32,
    param_7: &mut i32,
) {
    let d_var4 = F64_10138260;
    let mut d_var17 = F64_10138270;
    let mut d_var1 = F64_10138270;
    let mut d_var2 = F64_10138270;

    if 1 < param_6 - 1 {
        let w1 = param_2 as usize;
        let w4 = param_5 as usize;
        for y in 1..(param_6 - 1) {
            if 1 < param_5 - 1 {
                let row4 = (y as usize) * w4;
                let row1 = (y as usize) * w1;
                for x in 1..(param_5 - 1) {
                    let ux = x as usize;
                    if param_4[row4 + ux] != 0 {
                        let i_var14 = param_1[row1 + ux] as i32;
                        let mut i_var11 = 0;
                        let mut i_var6 = y - 1;
                        while i_var6 <= y + 1 {
                            let r = (i_var6 as usize) * w1;
                            let diff_l = (i_var14 - param_1[r + ux - 1] as i32).abs();
                            let i_var16 = if diff_l <= i_var11 { i_var11 } else { diff_l };
                            let diff_r = (i_var14 - param_1[r + ux + 1] as i32).abs();
                            i_var11 = if diff_r <= i_var16 { i_var16 } else { diff_r };
                            i_var6 += 2;
                        }
                        if i_var11 != 0 {
                            d_var2 += F64_10138268;
                            let d_var3 = (i_var11 as f64) / F64_10138260;
                            d_var17 += d_var3;
                            d_var1 += d_var3 * d_var3;
                        }
                    }
                }
            }
        }
    }

    if d_var2 < F64_10138268 {
        d_var2 = F64_10138268;
    }
    let d_var17 = ((d_var1 - (d_var17 * d_var17) / d_var2) / d_var2).sqrt();
    // ASM (`3e189: OR EAX, 0xc00; FISTP`) sets truncate-toward-zero rounding mode.
    let mut i_var10 = (d_var17 * d_var4 * F64_10138268) as i32;
    if i_var10 < 2 {
        i_var10 = 1;
    }
    *param_7 = i_var10;
}

/// RVA `0x3d3d8`: `FUN_1003d3d8`
fn fun_1003d3d8(
    param_1: &[i16],
    param_2: i32,
    param_4: &mut [i16],
    param_5: i32,
    param_6: i32,
    param_7: &mut i32,
) -> i32 {
    let mut thresh = 0;
    fun_1003df5c(param_1, param_2, param_4, param_5, param_6, &mut thresh);
    let err = fun_1003d470(param_1, param_2, param_4, param_5, param_6, thresh, param_7);
    if err != 0 {
        return err;
    }
    if *param_7 == 0 {
        return 0x100;
    }
    let err = fun_1003dacc(param_4, param_5, param_6, param_7, 3);
    if err != 0 {
        return err;
    }
    if *param_7 < 0x81 {
        0
    } else {
        0x100
    }
}

/// RVA `0x3f0c4`: `FUN_1003f0c4`
fn fun_1003f0c4(
    param_1: &mut [i16],
    param_4: &mut [i16],
    param_5: i32,
    param_6: i32,
    param_7: i32,
) -> i32 {
    let mut i_var3 = 0;
    let total = (param_5 * param_6) as usize;
    for i in 0..total {
        if param_4[i] == param_7 as i16 {
            param_4[i] = 0;
            i_var3 += 1;
            param_1[i] = 0xff;
        } else {
            param_1[i] = 0;
        }
    }
    i_var3
}

/// RVA `0x3f1ac`: `FUN_1003f1ac`
fn fun_1003f1ac(
    param_1: &[i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_7: &mut [i32],
    param_10: i32,
) {
    if -1 < param_10 {
        for i in 0..=(param_10 as usize) {
            param_4[i] = 0;
            param_7[i] = 0;
        }
    }
    let w = param_2 as usize;
    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    let s_var3 = param_1[row + cx];
                    let lbl = s_var3 as i32;
                    if lbl != 0 {
                        param_4[lbl as usize] += 1;
                        let mut u_var6: i32 = i32::from(s_var3 != param_1[row + cx + 1]);
                        if s_var3 != param_1[row + cx - 1] {
                            u_var6 += 1;
                        }
                        if s_var3 != param_1[row + w + cx] {
                            u_var6 += 1;
                        }
                        if s_var3 != param_1[row - w + cx] {
                            u_var6 += 1;
                        }
                        param_7[lbl as usize] += u_var6;
                    }
                }
            }
        }
    }
}

/// RVA `0x3fd54`: `FUN_1003fd54`
fn fun_1003fd54(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut i32) -> i32 {
    let i_var6 = (param_3 * param_2) / 2;
    let total = (param_2 * param_3) as usize;
    let mut local_68 = vec![0i16; total];
    let mut local_1c = vec![0i16; i_var6 as usize];

    if 0 < param_2 {
        let last_row = ((param_3 - 1) * param_2) as usize;
        for x in 0..(param_2 as usize) {
            param_1[last_row + x] = 0;
            param_1[x] = 0;
        }
    }
    if 0 < param_3 {
        let w = param_2 as usize;
        for y in 0..(param_3 as usize) {
            let row = y * w;
            param_1[row + w - 1] = 0;
            param_1[row] = 0;
        }
    }

    local_68[..total].copy_from_slice(&param_1[..total]);
    let mut local_a4 = 1;
    let w = param_2 as usize;

    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let prev_row = row - w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    if local_68[row + cx] == 0 {
                        param_1[row + cx] = 0;
                    } else {
                        let s_var1 = local_68[prev_row + cx];
                        let s_var2 = local_1c[param_1[row + cx - 1] as usize];
                        let s_var3 = local_1c[param_1[prev_row + cx] as usize];
                        if local_68[row + cx - 1] == 0 {
                            if s_var1 == 0 {
                                let lbl = local_a4 as i16;
                                local_1c[local_a4 as usize] = lbl;
                                local_a4 += 1;
                                param_1[row + cx] = lbl;
                                if local_a4 == i_var6 {
                                    return 0x100;
                                }
                            } else {
                                param_1[row + cx] = s_var3;
                            }
                        } else {
                            param_1[row + cx] = s_var2;
                            if s_var1 != 0 {
                                if (s_var3 as i32) < (s_var2 as i32) {
                                    local_1c[s_var2 as usize] = s_var3;
                                } else {
                                    local_1c[s_var3 as usize] = s_var2;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    *param_4 = local_a4 - 1;
    fun_10040834(param_1, param_2, param_3, &mut local_1c, param_4);
    0
}

/// RVA `0x413b8`: `FUN_100413b8`
fn fun_100413b8(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut [i16]) {
    let total = (param_2 * param_3) as usize;
    param_4[..total].copy_from_slice(&param_1[..total]);
    let w = param_2 as usize;
    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let next_row = row + w;
                let prev_row = row - w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    if param_4[row + cx] == 0 {
                        let v = (param_4[row + cx + 1] as u16)
                            | (param_4[row + cx - 1] as u16)
                            | (param_4[next_row + cx] as u16)
                            | (param_4[prev_row + cx] as u16)
                            | (param_4[next_row + cx + 1] as u16)
                            | (param_4[next_row + cx - 1] as u16)
                            | (param_4[prev_row + cx + 1] as u16)
                            | (param_4[prev_row + cx - 1] as u16);
                        param_1[row + cx] = v as i16;
                    }
                }
            }
        }
    }
}

/// RVA `0x3e4fc`: `FUN_1003e4fc`
fn fun_1003e4fc(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut i32) -> i32 {
    let i_var3 = param_2 * param_3;
    let i_var4_cap = i_var3 / 2;
    let total = i_var3 as usize;
    let mut local_94 = vec![0i16; total];
    let mut local_48 = vec![0i16; total];
    let mut local_3c = vec![0i16; total];
    let mut local_30 = vec![0i32; i_var4_cap as usize];
    let mut local_24 = vec![0i32; i_var4_cap as usize];

    for i in 0..total {
        local_94[i] = if param_1[i] == 0 { 0xff } else { 0 };
    }
    local_48.copy_from_slice(&local_94);

    fun_10040c00(&mut local_94, param_2, param_3, &mut local_3c);
    let mut local_18 = 0;
    let err = fun_1003f6ec(&mut local_94, param_2, param_3, 0xff, &mut local_18);
    if err != 0 {
        return err;
    }

    let i_var4 = fun_1003f0c4(param_1, &mut local_94, param_2, param_3, 1);
    fun_10040f38(param_1, param_2, param_3, &mut local_3c);

    let mut i_var2 = 0;
    for i in 0..total {
        if param_1[i] == 0 {
            param_1[i] = 0xff;
        } else {
            param_1[i] = 0;
            i_var2 += 1;
        }
    }

    let diff = (i_var3 - i_var4) - (i_var3 - i_var2);
    if (diff * diff) / (i_var3 - i_var2) < 0x11 {
        *param_4 = 0;
        return 0;
    }

    *param_4 = 0xff;
    if local_18 == 1 {
        return 0;
    }

    fun_1003f1ac(
        &local_94,
        param_2,
        param_3,
        &mut local_30,
        &mut local_24,
        local_18,
    );
    if 0 < local_18 {
        for idx in 1..=(local_18 as usize) {
            let area = local_30[idx];
            let perim = local_24[idx];
            local_30[idx] = if area == 0 {
                0x13
            } else {
                (perim * perim) / area
            };
        }
    }

    for v in &mut local_94[..total] {
        let lbl = *v as i32;
        if lbl != 0 {
            *v = if local_30[lbl as usize] < 0x13 {
                0
            } else {
                0xff
            };
        }
    }

    fun_100413b8(&mut local_94, param_2, param_3, &mut local_3c);
    let err = fun_1003fd54(&mut local_94, param_2, param_3, &mut local_18);
    if err != 0 {
        return err;
    }

    fun_1003f1ac(
        &local_94,
        param_2,
        param_3,
        &mut local_30,
        &mut local_24,
        local_18,
    );
    if 0 < local_18 {
        for idx in 1..=(local_18 as usize) {
            let area = local_30[idx];
            let perim = local_24[idx];
            local_30[idx] = if area == 0 { 0 } else { (perim * perim) / area };
        }
    }

    for v in &mut local_94[..total] {
        let lbl = *v as i32;
        if (lbl != 0) && (local_30[lbl as usize] < 0x13) {
            *v = 0;
        }
    }

    for i in 0..total {
        if (local_94[i] != 0) && (local_48[i] != 0) {
            param_1[i] = 0;
        }
    }
    0
}

/// RVA `0x3f12c`: `FUN_1003f12c`
fn fun_1003f12c(param_1: &[i16], param_2: i32, param_3: i32, param_4: &mut [i32], param_7: i32) {
    if -1 < param_7 {
        for v in &mut param_4[..=(param_7 as usize)] {
            *v = 0;
        }
    }
    for &s in &param_1[..(param_2 * param_3) as usize] {
        let v = s as i32;
        if v != 0 {
            param_4[v as usize] += 1;
        }
    }
}

/// RVA `0x3f304`: `FUN_1003f304`
fn fun_1003f304(
    param_1: &[i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut [i32],
    param_5: i32,
    param_7: i32,
) {
    let s1 = param_5 as usize;
    let s2 = (param_5 * 2) as usize;
    let s3 = (param_5 * 3) as usize;
    if 0 < param_7 {
        for k in 1..=(param_7 as usize) {
            param_4[k] = param_2;
            param_4[s1 + k] = 0;
            param_4[s2 + k] = param_3;
            param_4[s3 + k] = 0;
        }
    }
    let w = param_2 as usize;
    if 0 < param_3 {
        for y in 0..param_3 {
            let row = (y as usize) * w;
            if 0 < param_2 {
                for x in 0..param_2 {
                    let lbl = param_1[row + x as usize] as usize;
                    if lbl != 0 {
                        if x <= param_4[lbl] {
                            param_4[lbl] = x;
                        }
                        if param_4[s1 + lbl] <= x {
                            param_4[s1 + lbl] = x;
                        }
                        if y <= param_4[s2 + lbl] {
                            param_4[s2 + lbl] = y;
                        }
                        if param_4[s3 + lbl] <= y {
                            param_4[s3 + lbl] = y;
                        }
                    }
                }
            }
        }
    }
}

/// RVA `0x408d4`: `FUN_100408d4`
fn fun_100408d4(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut [i16]) {
    let total = (param_2 * param_3) as usize;
    param_4[..total].copy_from_slice(&param_1[..total]);
    if 0 < param_2 {
        let last_row = ((param_3 - 1) * param_2) as usize;
        for x in 0..(param_2 as usize) {
            param_4[last_row + x] = 0;
            param_4[x] = 0;
        }
    }
    if 0 < param_3 {
        let w = param_2 as usize;
        for y in 0..(param_3 as usize) {
            let row = y * w;
            param_4[row + w - 1] = 0;
            param_4[row] = 0;
        }
    }
    let w = param_2 as usize;
    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    if param_4[row + cx] != 0 {
                        let v = (param_4[row + cx + 1] as u16)
                            & (param_4[row + cx - 1] as u16)
                            & (param_4[row + w + cx] as u16)
                            & (param_4[row - w + cx] as u16);
                        param_1[row + cx] = v as i16;
                    }
                }
            }
        }
    }
}

/// RVA `0x41064`: `FUN_10041064`
fn fun_10041064(param_1: &mut [i16], param_2: i32, param_3: i32, param_4: &mut [i16]) {
    let total = (param_2 * param_3) as usize;
    param_4[..total].copy_from_slice(&param_1[..total]);
    if 0 < param_2 {
        let last_row = ((param_3 - 1) * param_2) as usize;
        for x in 0..(param_2 as usize) {
            param_4[last_row + x] = 0;
            param_4[x] = 0;
        }
    }
    if 0 < param_3 {
        let w = param_2 as usize;
        for y in 0..(param_3 as usize) {
            let row = y * w;
            param_4[row + w - 1] = 0;
            param_4[row] = 0;
        }
    }
    let w = param_2 as usize;
    if 1 < param_3 - 1 {
        for y in 1..(param_3 - 1) {
            if 1 < param_2 - 1 {
                let row = (y as usize) * w;
                let next_row = row + w;
                let prev_row = row - w;
                for x in 1..(param_2 - 1) {
                    let cx = x as usize;
                    if param_4[row + cx] != 0 {
                        let v = (param_4[row + cx + 1] as u16)
                            & (param_4[row + cx - 1] as u16)
                            & (param_4[next_row + cx] as u16)
                            & (param_4[prev_row + cx] as u16)
                            & (param_4[next_row + cx + 1] as u16)
                            & (param_4[next_row + cx - 1] as u16)
                            & (param_4[prev_row + cx + 1] as u16)
                            & (param_4[prev_row + cx - 1] as u16);
                        param_1[row + cx] = v as i16;
                    }
                }
            }
        }
    }
}

/// RVA `0x3ea50`: `FUN_1003ea50`
fn fun_1003ea50(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &mut i32,
    param_5: i32,
    param_6: &mut [i32],
    param_7: i32,
) -> i32 {
    let i_var4_cap = (param_2 * param_3) / 2;
    let total = (param_2 * param_3) as usize;
    let mut local_b8 = vec![0i16; total];
    let mut local_6c = vec![0i16; total];
    let mut local_60 = vec![0i32; i_var4_cap as usize];
    let mut local_54 = vec![0i32; (i_var4_cap * 4) as usize];

    if param_5 == 0 {
        let base = (*param_4 * param_7) as usize;
        param_6[base] = 2;
        param_6[base + 1] = param_2 - 3;
        param_6[base + 2] = 2;
        param_6[base + 3] = param_3 - 3;
        *param_4 += 1;
        return 0;
    }

    let local_50 = i_var4_cap as usize;
    let mut local_48 = 0;
    let mut local_40 = 1;
    loop {
        local_b8.copy_from_slice(&param_1[..total]);
        let mut i_var8 = 0;
        loop {
            let err = fun_10040260(&mut local_b8, param_2, param_3, &mut local_48);
            if err != 0 {
                return err;
            }
            if local_48 == 0 {
                break;
            }
            fun_1003f304(
                &local_b8,
                param_2,
                param_3,
                &mut local_54,
                i_var4_cap,
                local_48,
            );
            fun_10041064(&mut local_b8, param_2, param_3, &mut local_6c);
            fun_100408d4(&mut local_b8, param_2, param_3, &mut local_6c);
            fun_1003f12c(&local_b8, param_2, param_3, &mut local_60, local_48);

            if 0 < local_48 {
                for i_var4 in 1..=(local_48 as usize) {
                    if local_60[i_var4] < 4 {
                        let i_var6 = local_54[i_var4] - i_var8;
                        let i_var5 = local_54[i_var4 + local_50] + i_var8;
                        let local_14 = local_54[i_var4 + local_50 * 2] - i_var8;
                        let local_18 = local_54[i_var4 + local_50 * 3] + i_var8;
                        let i_var2 = ((i_var5 - i_var6) + (local_18 - local_14)) * 2 + 4;
                        if (i_var2 * i_var2) / (((i_var5 - i_var6) + 1) * ((local_18 - local_14) + 1))
                            < 0x13
                        {
                            let dst = (*param_4 * param_7) as usize;
                            param_6[dst] = i_var6;
                            param_6[dst + 1] = i_var5;
                            param_6[dst + 2] = local_14;
                            param_6[dst + 3] = local_18;
                            *param_4 += 1;
                        }
                        if local_14 <= local_18 {
                            for y in local_14..=local_18 {
                                if i_var6 <= i_var5 {
                                    let row = (y * param_2) as usize;
                                    for x in i_var6..=i_var5 {
                                        param_1[row + x as usize] = 0;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            i_var8 += 2;
        }
        if local_40 == 2 {
            break;
        }
        local_40 += 1;
    }
    0
}

/// RVA `0x3efa4`: `FUN_1003efa4`
fn fun_1003efa4(param_1: &mut [i32], param_2: i32, param_3: i32, param_4: &[i32]) -> i32 {
    let mut local_a0c = [0i32; 640];
    let i_var2 = param_1[0];
    let copy_len = (param_2 * param_3) as usize;
    local_a0c[..copy_len].copy_from_slice(&param_1[..copy_len]);
    let mut i_var3 = param_1[1];
    let mut i_var7 = 1;
    if 0 < i_var2 {
        let mut src = 5usize;
        for i_var4 in 1..=(i_var2 as usize) {
            let dst = if param_4[i_var4] == 0 {
                let d = (i_var3 * param_2) as usize;
                i_var3 += 1;
                d
            } else {
                let d = (i_var7 * param_2) as usize;
                i_var7 += 1;
                d
            };
            param_1[dst..dst + 5].copy_from_slice(&local_a0c[src..src + 5]);
            src += 5;
        }
    }
    0
}

/// RVA `0x3f4fc`: `FUN_1003f4fc`
fn fun_1003f4fc(
    param_1: &mut [i16],
    param_2: i32,
    param_3: i32,
    param_4: &[i16],
    param_5: i32,
    param_6: i32,
    param_7: i32,
    param_8: &mut i32,
    param_9: &mut i32,
    param_10: &mut i32,
    param_11: &mut i32,
) {
    for v in &mut param_1[..(param_2 * param_3) as usize] {
        *v = 0;
    }

    let mut local_20 = param_6;
    let mut local_24 = param_5;
    let mut local_1c = 0;
    let mut local_18 = 0;

    if 0 < param_6 {
        let mut idx = 0usize;
        for y in 0..param_6 {
            if 0 < param_5 {
                for x in 0..param_5 {
                    if param_4[idx] == param_7 as i16 {
                        param_1[idx] = 0xff;
                        if y < local_20 {
                            local_20 = y;
                        }
                        if local_1c < y {
                            local_1c = y;
                        }
                        if x < local_24 {
                            local_24 = x;
                        }
                        if local_18 < x {
                            local_18 = x;
                        }
                    }
                    idx += 1;
                }
            }
        }
    }

    local_24 -= 2;
    if local_24 < 1 {
        local_24 = 0;
    }
    local_20 -= 2;
    if local_20 < 1 {
        local_20 = 0;
    }

    let i_var2 = if local_18 + 2 < param_5 {
        local_18 + 2
    } else {
        param_5 - 1
    };
    let i_var4 = if local_1c + 2 < param_6 {
        local_1c + 2
    } else {
        param_6 - 1
    };

    *param_8 = local_24;
    *param_9 = local_20;
    let out_w = (i_var2 - local_24) + 1;
    let out_h = (i_var4 - local_20) + 1;
    *param_10 = out_w;
    *param_11 = out_h;

    if 0 < out_h {
        let mut src_row = (local_20 * param_2 + local_24) as usize;
        let mut dst_row = 0usize;
        for _ in 0..out_h {
            if 0 < out_w {
                for x in 0..(out_w as usize) {
                    param_1[dst_row + x] = if param_1[src_row + x] == 0 { 0 } else { 0xff };
                }
            }
            src_row += param_2 as usize;
            dst_row += out_w as usize;
        }
    }
}

/// RVA `0x3e1cc`: `FUN_1003e1cc`
fn fun_1003e1cc(
    param_1: &[i16],
    param_2: i32,
    param_3: i32,
    param_4: i32,
    param_5: &mut [i32],
    param_6: i32,
    param_7: i32,
) -> i32 {
    let mut local_8c = vec![0i16; (param_2 * param_3) as usize];
    let mut local_40 = vec![0i32; param_7 as usize];

    let mut local_34 = 1;
    let mut local_30 = 0;
    let mut local_2c = 0;
    let mut local_28 = 0;
    let mut local_24 = 0;
    let mut local_14 = 0;

    if 0 < param_4 {
        for i_var3 in 1..=param_4 {
            let i_var4 = local_34;
            fun_1003f4fc(
                &mut local_8c,
                param_2,
                param_3,
                param_1,
                param_2,
                param_3,
                i_var3,
                &mut local_24,
                &mut local_28,
                &mut local_2c,
                &mut local_30,
            );
            let err = fun_1003e4fc(&mut local_8c, local_2c, local_30, &mut local_14);
            if err != 0 {
                return err;
            }
            if local_14 == 0 {
                local_40[0] += 1;
                local_40[local_34 as usize] = 0xff;
            }
            let err = fun_1003ea50(
                &mut local_8c,
                local_2c,
                local_30,
                &mut local_34,
                local_14,
                param_5,
                param_6,
            );
            if err != 0 {
                return err;
            }
            if 0x7f < local_34 {
                return 0x100;
            }
            if i_var4 < local_34 {
                for k in i_var4..local_34 {
                    let base = (k * param_6) as usize;
                    param_5[base] += local_24;
                    param_5[base + 1] += local_24;
                    param_5[base + 2] += local_28;
                    param_5[base + 4] = i_var3;
                    param_5[base + 3] += local_28;
                }
            }
        }
    }

    param_5[0] = local_34 - 1;
    param_5[1] = local_40[0] + 1;
    fun_1003efa4(param_5, param_6, param_7, &local_40)
}

/// RVA `0x3bea0`: `FUN_1003bea0` (root entry point of the `subject` module).
///
/// Arguments mirror the Ghidra C parameters:
/// - `face`: 8-`i16` region descriptor (`[4]=w`, `[5]=h`, `[6]=cx`, `[7]=cy`)
/// - `lut`: 64x64 (`4096` `i16`s) color lookup table
/// - `src_rgb`, `src_w`, `src_h`: source 3-channel `i16` image (`src_w * src_h * 3` elements)
/// - `dst_mask`, `dst_w`, `dst_h`: destination 8-bit mask image (`dst_w * dst_h` bytes)
/// - `out_boxes`: output array of `SubjectBox` (up to 100 entries written)
/// - `out_count`: receives the number of written `SubjectBox` entries (capped at 100)
///
/// Returns `0` on success (including `0x100` "no subjects" cases, matching the C root),
/// `0x21` if `src_rgb` or `dst_mask` is empty, or nonzero error code from callees.
pub fn fun_1003bea0(
    face: &[i16],
    lut: &[i16],
    src_rgb: &[i16],
    src_w: i16,
    src_h: i16,
    dst_mask: &mut [u8],
    dst_w: i16,
    dst_h: i16,
    out_boxes: &mut [SubjectBox],
    out_count: &mut u8,
) -> i32 {
    if src_rgb.is_empty() || dst_mask.is_empty() {
        return 0x21;
    }
    let _ = src_h;

    *out_count = 0;
    let dst_len = (dst_w as i32 * dst_h as i32) as usize;
    for b in &mut dst_mask[..dst_len] {
        *b = 0;
    }

    let i_var5 = face[4] as i32;
    let i_var10 = face[5] as i32;
    let i_var9 = face[6] as i32 - (i_var5 - 3) / 2;
    let i_var7 = face[7] as i32 - (i_var10 - 3) / 2;

    let mut local_aa0 = 0;
    let mut local_aa4 = 0;
    let mut local_aa8 = 0;
    fun_1003ccc8(
        i_var5 - 2,
        i_var10 - 2,
        &mut local_aa0,
        &mut local_aa4,
        &mut local_aa8,
    );

    let buf_len = (local_aa0 * local_aa4) as usize;
    let mut local_a9c = vec![0i16; buf_len];
    let mut local_a50 = vec![0i16; buf_len];
    let mut local_a44 = vec![0i16; buf_len];
    let mut local_a38 = vec![0i16; buf_len];
    let mut local_a2c = [0i32; 640];

    let src_stride = (src_w as i32) * 3;
    let src_off = (i_var9 * 3 + (src_w as i32) * 3 * i_var7) as usize;
    let i_var6 = fun_1003c47c(
        &src_rgb[src_off..],
        src_stride,
        &mut local_a9c,
        local_aa0,
        local_aa4,
        &mut local_a50,
        local_aa0,
        local_aa4,
        &mut local_a44,
        local_aa0,
        local_aa4,
        local_aa8,
    );
    let err = if i_var6 == 0 {
        let i_var6 = fun_10036054(
            lut,
            &local_a9c,
            &local_a50,
            &local_a44,
            &mut local_a38,
            local_aa0,
            local_aa4,
        );
        if i_var6 == 0 {
            let mut local_20 = 0;
            let i_var6 = fun_1003d3d8(
                &local_a9c,
                local_aa0,
                &mut local_a38,
                local_aa0,
                local_aa4,
                &mut local_20,
            );
            if i_var6 == 0 {
                let local_18 = 5;
                let local_14 = 0x80;
                let i_var6 = fun_1003e1cc(
                    &local_a38,
                    local_aa0,
                    local_aa4,
                    local_20,
                    &mut local_a2c,
                    local_18,
                    local_14,
                );
                if i_var6 == 0 {
                    let dst_off = (i_var9 + (dst_w as i32) * i_var7) as usize;
                    let i_var6 = fun_10035414(
                        &mut local_a38,
                        local_aa0,
                        local_aa4,
                        &mut local_a2c,
                        local_18,
                        local_14,
                        &mut dst_mask[dst_off..],
                        dst_w as i32,
                        local_aa8,
                    );
                    if i_var6 == 0 {
                        let count = local_a2c[0];
                        if 0 < count {
                            for k in 1..=count {
                                let base = (k * local_18) as usize;
                                local_a2c[base] += i_var9;
                                local_a2c[base + 1] += i_var9;
                                local_a2c[base + 2] += i_var7;
                                local_a2c[base + 3] += i_var7;
                            }
                        }
                        fun_1003ceb8(&local_a2c, local_18, out_boxes, out_count);
                        return 0;
                    }
                    i_var6
                } else {
                    i_var6
                }
            } else {
                i_var6
            }
        } else {
            i_var6
        }
    } else {
        i_var6
    };

    if err != 0x100 {
        return err;
    }
    0
}
