// ---------- Transformer block kernels on device tensors ----------
//
// One entry point, `tensor_kernel(op, handles, args)`, queues the operations a
// decoder layer needs for training without leaving the GPU: copies, adds,
// RMS norm, rotary positions, causal grouped-query attention, SwiGLU,
// embedding gather/scatter, cross-entropy and sums of squares, each with its
// backward pass, plus 8-bit (Q8) weight storage for inference (ops 16-18).
// Every tensor is f32 except Q8 matrices (see OP_Q8_QUANTIZE). Every operation writes its outputs
// (overwrites) except where noted as accumulating (`+=`). All handles of one
// operation must be different tensors on one GPU. Integer arguments are
// element offsets and sizes; float arguments are op-specific. Like matmuls,
// operations are queued; a read (or op 15, sync) waits for them.

use super::*;

pub(crate) const OP_COPY: u32 = 1;
pub(crate) const OP_SCALE: u32 = 2;
pub(crate) const OP_ADD: u32 = 3;
pub(crate) const OP_RMSNORM_FORWARD: u32 = 4;
pub(crate) const OP_RMSNORM_BACKWARD: u32 = 5;
pub(crate) const OP_ROPE: u32 = 6;
pub(crate) const OP_ATTENTION_FORWARD: u32 = 7;
pub(crate) const OP_ATTENTION_BACKWARD: u32 = 8;
pub(crate) const OP_SWIGLU_FORWARD: u32 = 9;
pub(crate) const OP_SWIGLU_BACKWARD: u32 = 10;
pub(crate) const OP_EMBED_GATHER: u32 = 11;
pub(crate) const OP_EMBED_SCATTER_ADD: u32 = 12;
pub(crate) const OP_CROSS_ENTROPY: u32 = 13;
pub(crate) const OP_SUM_SQUARES: u32 = 14;
pub(crate) const OP_SYNC: u32 = 15;
// 8-bit weights (Q8, blocks of 32 along a row). A Q8 matrix of `rows` rows of
// `k` columns (k a multiple of 32) lives in an ordinary device tensor used as
// raw 32-bit words: per row, k/32 blocks of 9 words, word 0 the block's f32
// scale (as bits) and words 1-8 the 32 signed bytes, little-endian, value =
// scale · byte. Offsets into a Q8 tensor count words. 1.125 bytes per weight,
// so a model too large for the GPU in f32 can still be resident.
pub(crate) const OP_Q8_QUANTIZE: u32 = 16;
pub(crate) const OP_Q8_MATMUL: u32 = 17;
pub(crate) const OP_Q8_GATHER: u32 = 18;
pub(crate) const OP_ARGMAX: u32 = 19;
// AMI KV extension: raw packed device words; offsets count words on packed side.
pub(crate) const OP_KV_PACK: u32 = 20;
pub(crate) const OP_KV_UNPACK: u32 = 21;

// Kernel ids inside KernelKind::Block.
const K_COPY: u8 = 1;
const K_SCALE: u8 = 2;
const K_ADD: u8 = 3;
const K_RMS_FWD: u8 = 4;
const K_RMS_DX: u8 = 5;
const K_RMS_DW: u8 = 6;
const K_ROPE: u8 = 7;
const K_ATT_P: u8 = 8;
const K_ATT_O: u8 = 9;
const K_ATT_DS: u8 = 10;
const K_ATT_DQ: u8 = 11;
const K_ATT_DKV: u8 = 12;
const K_SWI_F: u8 = 13;
const K_SWI_B: u8 = 14;
const K_GATHER: u8 = 15;
const K_SCATTER: u8 = 16;
const K_CE: u8 = 17;
const K_SUMSQ: u8 = 18;
const K_Q8_QUANT: u8 = 19;
const K_Q8_MM: u8 = 20;
const K_Q8_GATHER: u8 = 21;
const K_Q8_MV: u8 = 22;
const K_ARGMAX: u8 = 23;
const K_KV_PACK: u8 = 24;
const K_KV_UNPACK: u8 = 25;
// Q8 matmuls with at most this many rows of x use the matrix-vector kernel
// (block_tests checks 16 and 17 rows).
const Q8_MV_ROWS: u32 = 16;

// Every block kernel reads the same 64-byte uniform: twelve u32 then four f32.
const HEADER: &str = r#"
struct P {
    a0: u32, a1: u32, a2: u32, a3: u32, a4: u32, a5: u32,
    a6: u32, a7: u32, a8: u32, a9: u32, a10: u32, a11: u32,
    f0: f32, f1: f32, f2: f32, f3: f32,
};
var<workgroup> red: array<f32, 256>;
fn reduce_sum(v: f32, t: u32) -> f32 {
    red[t] = v;
    workgroupBarrier();
    for (var s: u32 = 128u; s > 0u; s = s >> 1u) {
        if (t < s) { red[t] = red[t] + red[t + s]; }
        workgroupBarrier();
    }
    let r = red[0];
    workgroupBarrier();
    return r;
}
fn reduce_max(v: f32, t: u32) -> f32 {
    red[t] = v;
    workgroupBarrier();
    for (var s: u32 = 128u; s > 0u; s = s >> 1u) {
        if (t < s) { red[t] = max(red[t], red[t + s]); }
        workgroupBarrier();
    }
    let r = red[0];
    workgroupBarrier();
    return r;
}
"#;

const COPY: &str = r#"
@group(0) @binding(0) var<storage, read_write> dst: array<f32>;
@group(0) @binding(1) var<storage, read> src: array<f32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a2) { return; }
    dst[p.a0 + i] = src[p.a1 + i];
}
"#;

const SCALE: &str = r#"
@group(0) @binding(0) var<storage, read_write> x: array<f32>;
@group(0) @binding(1) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a2) { return; }
    x[p.a0 + i] = x[p.a0 + i] * p.f0;
}
"#;

const ADD: &str = r#"
@group(0) @binding(0) var<storage, read_write> y: array<f32>;
@group(0) @binding(1) var<storage, read> a: array<f32>;
@group(0) @binding(2) var<storage, read> b: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a2) { return; }
    y[p.a0 + i] = a[p.a1 + i] + b[p.a3 + i];
}
"#;

// y = x / rms(x) * w per row; rinv[row] = 1 / rms(x).
const RMS_FWD: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> w: array<f32>;
@group(0) @binding(2) var<storage, read_write> y: array<f32>;
@group(0) @binding(3) var<storage, read_write> rinv: array<f32>;
@group(0) @binding(4) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let row = wg.x;
    let t = lid.x;
    let d = p.a5;
    let base = p.a0 + row * d;
    var ss: f32 = 0.0;
    for (var j: u32 = t; j < d; j = j + 256u) {
        let v = x[base + j];
        ss = ss + v * v;
    }
    let total = reduce_sum(ss, t);
    let r = 1.0 / sqrt(total / f32(d) + p.f0);
    for (var j: u32 = t; j < d; j = j + 256u) {
        y[p.a2 + row * d + j] = x[base + j] * r * w[p.a1 + j];
    }
    if (t == 0u) { rinv[p.a3 + row] = r; }
}
"#;

// dx = r·w·dy − x·r³·Σ(w·dy·x)/d per row.
const RMS_DX: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> w: array<f32>;
@group(0) @binding(2) var<storage, read> rinv: array<f32>;
@group(0) @binding(3) var<storage, read> dy: array<f32>;
@group(0) @binding(4) var<storage, read_write> dx: array<f32>;
@group(0) @binding(5) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let row = wg.x;
    let t = lid.x;
    let d = p.a6;
    let r = rinv[p.a2 + row];
    var acc: f32 = 0.0;
    for (var j: u32 = t; j < d; j = j + 256u) {
        acc = acc + w[p.a1 + j] * dy[p.a3 + row * d + j] * x[p.a0 + row * d + j];
    }
    let dot = reduce_sum(acc, t);
    let c = r * r * r * dot / f32(d);
    for (var j: u32 = t; j < d; j = j + 256u) {
        let u = w[p.a1 + j] * dy[p.a3 + row * d + j];
        dx[p.a4 + row * d + j] = u * r - x[p.a0 + row * d + j] * c;
    }
}
"#;

// dw[j] += Σ_rows dy·x·r (one invocation per column, rows in order).
const RMS_DW: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> rinv: array<f32>;
@group(0) @binding(2) var<storage, read> dy: array<f32>;
@group(0) @binding(3) var<storage, read_write> dw: array<f32>;
@group(0) @binding(4) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let j = id.x + id.y * p.a11;
    let d = p.a6;
    if (j >= d) { return; }
    var acc: f32 = 0.0;
    for (var row: u32 = 0u; row < p.a5; row = row + 1u) {
        acc = acc + dy[p.a3 + row * d + j] * x[p.a0 + row * d + j] * rinv[p.a2 + row];
    }
    dw[p.a4 + j] = dw[p.a4 + j] + acc;
}
"#;

// Rotates pairs (2i, 2i+1) of every head by the table's angle for position t:
// tab[(t·hd/2 + i)·2] = cos, +1 = sin. sign −1 rotates back (the backward pass).
const ROPE: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> tab: array<f32>;
@group(0) @binding(2) var<storage, read_write> y: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let k = id.x + id.y * p.a11;
    if (k >= p.a6) { return; }
    let heads = p.a4;
    let half = p.a5 / 2u;
    let per_t = heads * half;
    let t = k / per_t;
    let rem = k % per_t;
    let h = rem / half;
    let i = rem % half;
    let at = t * heads * p.a5 + h * p.a5 + 2u * i;
    let c = tab[p.a1 + (t * half + i) * 2u];
    let s = tab[p.a1 + (t * half + i) * 2u + 1u] * p.f0;
    let a = x[p.a0 + at];
    let b = x[p.a0 + at + 1u];
    y[p.a2 + at] = a * c - b * s;
    y[p.a2 + at + 1u] = a * s + b * c;
}
"#;

// Softmax weights of query row i, head h over keys 0..=i; zero above i.
// probs[h·seq·seq + i·seq + j]. One workgroup per (i, h), for rows i ≥ a7.
const ATT_P: &str = r#"
@group(0) @binding(0) var<storage, read> q: array<f32>;
@group(0) @binding(1) var<storage, read> k: array<f32>;
@group(0) @binding(2) var<storage, read_write> pr: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
var<workgroup> qrow: array<f32, 256>;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let i = p.a7 + wg.x;
    let h = wg.y;
    let t = lid.x;
    let seq = p.a3;
    let heads = p.a4;
    let kvh = p.a5;
    let hd = p.a6;
    let g = h / (heads / kvh);
    if (t < hd) { qrow[t] = q[p.a0 + i * heads * hd + h * hd + t]; }
    workgroupBarrier();
    let row = p.a2 + h * seq * seq + i * seq;
    var top: f32 = -3.0e38;
    for (var j: u32 = t; j < seq; j = j + 256u) {
        if (j <= i) {
            var dot: f32 = 0.0;
            let kb = p.a1 + j * kvh * hd + g * hd;
            for (var e: u32 = 0u; e < hd; e = e + 1u) { dot = fma(qrow[e], k[kb + e], dot); }
            let s = dot * p.f0;
            pr[row + j] = s;
            top = max(top, s);
        }
    }
    let m = reduce_max(top, t);
    var sum: f32 = 0.0;
    for (var j: u32 = t; j < seq; j = j + 256u) {
        if (j <= i) {
            let e = exp(pr[row + j] - m);
            pr[row + j] = e;
            sum = sum + e;
        }
    }
    let total = reduce_sum(sum, t);
    for (var j: u32 = t; j < seq; j = j + 256u) {
        if (j <= i) { pr[row + j] = pr[row + j] / total; } else { pr[row + j] = 0.0; }
    }
}
"#;

// out[i, h, e] = Σ_{j≤i} probs[h, i, j] · v[j, g, e], for rows i ≥ a8.
const ATT_O: &str = r#"
@group(0) @binding(0) var<storage, read> pr: array<f32>;
@group(0) @binding(1) var<storage, read> v: array<f32>;
@group(0) @binding(2) var<storage, read_write> o: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let idx = id.x + id.y * p.a11;
    if (idx >= p.a7) { return; }
    let seq = p.a3;
    let heads = p.a4;
    let kvh = p.a5;
    let hd = p.a6;
    let i = p.a8 + idx / (heads * hd);
    let rem = idx % (heads * hd);
    let h = rem / hd;
    let e = rem % hd;
    let g = h / (heads / kvh);
    let row = p.a0 + h * seq * seq + i * seq;
    var acc: f32 = 0.0;
    for (var j: u32 = 0u; j <= i; j = j + 1u) {
        acc = fma(pr[row + j], v[p.a1 + j * kvh * hd + g * hd + e], acc);
    }
    o[p.a2 + p.a8 * heads * hd + idx] = acc;
}
"#;

// ds[h,i,j] = P·(dP − Σ_j P·dP)·scale, dP[j] = Σ_e dout[i,h,e]·v[j,g,e]; zero above i.
const ATT_DS: &str = r#"
@group(0) @binding(0) var<storage, read> pr: array<f32>;
@group(0) @binding(1) var<storage, read> dout: array<f32>;
@group(0) @binding(2) var<storage, read> v: array<f32>;
@group(0) @binding(3) var<storage, read_write> ds: array<f32>;
@group(0) @binding(4) var<uniform> p: P;
var<workgroup> grow: array<f32, 256>;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let i = wg.x;
    let h = wg.y;
    let t = lid.x;
    let seq = p.a4;
    let heads = p.a5;
    let kvh = p.a6;
    let hd = p.a7;
    let g = h / (heads / kvh);
    if (t < hd) { grow[t] = dout[p.a1 + i * heads * hd + h * hd + t]; }
    workgroupBarrier();
    let row = h * seq * seq + i * seq;
    var acc: f32 = 0.0;
    for (var j: u32 = t; j < seq; j = j + 256u) {
        if (j <= i) {
            var dp: f32 = 0.0;
            let vb = p.a2 + j * kvh * hd + g * hd;
            for (var e: u32 = 0u; e < hd; e = e + 1u) { dp = fma(grow[e], v[vb + e], dp); }
            ds[p.a3 + row + j] = dp;
            acc = acc + pr[p.a0 + row + j] * dp;
        }
    }
    let sdw = reduce_sum(acc, t);
    for (var j: u32 = t; j < seq; j = j + 256u) {
        if (j <= i) {
            ds[p.a3 + row + j] = pr[p.a0 + row + j] * (ds[p.a3 + row + j] - sdw) * p.f0;
        } else {
            ds[p.a3 + row + j] = 0.0;
        }
    }
}
"#;

// dq[i, h, e] = Σ_{j≤i} ds[h, i, j] · k[j, g, e].
const ATT_DQ: &str = r#"
@group(0) @binding(0) var<storage, read> ds: array<f32>;
@group(0) @binding(1) var<storage, read> k: array<f32>;
@group(0) @binding(2) var<storage, read_write> dq: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let idx = id.x + id.y * p.a11;
    if (idx >= p.a7) { return; }
    let seq = p.a3;
    let heads = p.a4;
    let kvh = p.a5;
    let hd = p.a6;
    let i = idx / (heads * hd);
    let rem = idx % (heads * hd);
    let h = rem / hd;
    let e = rem % hd;
    let g = h / (heads / kvh);
    let row = p.a0 + h * seq * seq + i * seq;
    var acc: f32 = 0.0;
    for (var j: u32 = 0u; j <= i; j = j + 1u) {
        acc = fma(ds[row + j], k[p.a1 + j * kvh * hd + g * hd + e], acc);
    }
    dq[p.a2 + idx] = acc;
}
"#;

// dk[j, g, e] = Σ_{h∈g} Σ_{i≥j} ds[h,i,j]·q[i,h,e]; dv likewise with probs and dout.
const ATT_DKV: &str = r#"
@group(0) @binding(0) var<storage, read> ds: array<f32>;
@group(0) @binding(1) var<storage, read> pr: array<f32>;
@group(0) @binding(2) var<storage, read> q: array<f32>;
@group(0) @binding(3) var<storage, read> dout: array<f32>;
@group(0) @binding(4) var<storage, read_write> dk: array<f32>;
@group(0) @binding(5) var<storage, read_write> dv: array<f32>;
@group(0) @binding(6) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let idx = id.x + id.y * p.a11;
    if (idx >= p.a10) { return; }
    let seq = p.a6;
    let heads = p.a7;
    let kvh = p.a8;
    let hd = p.a9;
    let group = heads / kvh;
    let j = idx / (kvh * hd);
    let rem = idx % (kvh * hd);
    let g = rem / hd;
    let e = rem % hd;
    var ak: f32 = 0.0;
    var av: f32 = 0.0;
    for (var hh: u32 = 0u; hh < group; hh = hh + 1u) {
        let h = g * group + hh;
        for (var i: u32 = j; i < seq; i = i + 1u) {
            let at = h * seq * seq + i * seq + j;
            let qi = i * heads * hd + h * hd + e;
            ak = fma(ds[p.a0 + at], q[p.a2 + qi], ak);
            av = fma(pr[p.a1 + at], dout[p.a3 + qi], av);
        }
    }
    dk[p.a4 + idx] = ak;
    dv[p.a5 + idx] = av;
}
"#;

const SWI_F: &str = r#"
@group(0) @binding(0) var<storage, read> gate: array<f32>;
@group(0) @binding(1) var<storage, read> up: array<f32>;
@group(0) @binding(2) var<storage, read_write> y: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a3) { return; }
    let g = gate[p.a0 + i];
    y[p.a2 + i] = g / (1.0 + exp(-g)) * up[p.a1 + i];
}
"#;

const SWI_B: &str = r#"
@group(0) @binding(0) var<storage, read> gate: array<f32>;
@group(0) @binding(1) var<storage, read> up: array<f32>;
@group(0) @binding(2) var<storage, read> dy: array<f32>;
@group(0) @binding(3) var<storage, read_write> dg: array<f32>;
@group(0) @binding(4) var<storage, read_write> du: array<f32>;
@group(0) @binding(5) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a5) { return; }
    let g = gate[p.a0 + i];
    let s = 1.0 / (1.0 + exp(-g));
    let o = dy[p.a2 + i];
    du[p.a4 + i] = o * g * s;
    dg[p.a3 + i] = o * up[p.a1 + i] * s * (1.0 + g * (1.0 - s));
}
"#;

// out[r·d + e] = table[ids[r]·d + e]; an id outside the vocabulary gives NaN.
const GATHER: &str = r#"
@group(0) @binding(0) var<storage, read> table: array<f32>;
@group(0) @binding(1) var<storage, read> ids: array<f32>;
@group(0) @binding(2) var<storage, read_write> o: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a6) { return; }
    let d = p.a4;
    let r = i / d;
    let e = i % d;
    let tok = ids[p.a1 + r];
    if (tok >= 0.0 && tok < f32(p.a5) && tok == floor(tok)) {
        o[p.a2 + i] = table[p.a0 + u32(tok) * d + e];
    } else {
        o[p.a2 + i] = bitcast<f32>(0x7fc00000u);
    }
}
"#;

// dtable[ids[r]·d + e] += dy[r·d + e]; one invocation per column e, rows in order.
const SCATTER: &str = r#"
@group(0) @binding(0) var<storage, read_write> dt: array<f32>;
@group(0) @binding(1) var<storage, read> ids: array<f32>;
@group(0) @binding(2) var<storage, read> dy: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let e = id.x + id.y * p.a11;
    let d = p.a4;
    if (e >= d) { return; }
    for (var r: u32 = 0u; r < p.a3; r = r + 1u) {
        let tok = ids[p.a1 + r];
        if (tok >= 0.0 && tok < f32(p.a5)) {
            let at = p.a0 + u32(tok) * d + e;
            dt[at] = dt[at] + dy[p.a2 + r * d + e];
        }
    }
}
"#;

// Per row: loss = logsumexp − logit[target]; dlogits = scale·(softmax − onehot).
// A negative target masks the row (loss 0, gradient 0); one ≥ vocab gives NaN.
const CE: &str = r#"
@group(0) @binding(0) var<storage, read> lg: array<f32>;
@group(0) @binding(1) var<storage, read> tg: array<f32>;
@group(0) @binding(2) var<storage, read_write> loss: array<f32>;
@group(0) @binding(3) var<storage, read_write> dl: array<f32>;
@group(0) @binding(4) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let row = wg.x;
    let t = lid.x;
    let vocab = p.a5;
    let base = p.a0 + row * vocab;
    let ob = p.a3 + row * vocab;
    let tv = tg[p.a1 + row];
    let masked = tv < 0.0;
    var top: f32 = -3.0e38;
    for (var j: u32 = t; j < vocab; j = j + 256u) { top = max(top, lg[base + j]); }
    let m = reduce_max(top, t);
    var sum: f32 = 0.0;
    for (var j: u32 = t; j < vocab; j = j + 256u) { sum = sum + exp(lg[base + j] - m); }
    let total = reduce_sum(sum, t);
    let tgt = u32(max(tv, 0.0));
    let valid = tv < f32(vocab) && tv == floor(tv);
    for (var j: u32 = t; j < vocab; j = j + 256u) {
        var g = exp(lg[base + j] - m) / total;
        if (valid && j == tgt) { g = g - 1.0; }
        if (masked) { g = 0.0; }
        dl[ob + j] = g * p.f0;
    }
    if (t == 0u) {
        if (masked) {
            loss[p.a2 + row] = 0.0;
        } else if (valid) {
            loss[p.a2 + row] = log(total) + m - lg[base + tgt];
        } else {
            loss[p.a2 + row] = bitcast<f32>(0x7fc00000u);
        }
    }
}
"#;

// out[g] = Σ x² over the values g·256 + t + k·groups·256.
const SUMSQ: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read_write> o: array<f32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let t = lid.x;
    var acc: f32 = 0.0;
    let stride = p.a3 * 256u;
    for (var i: u32 = wg.x * 256u + t; i < p.a1; i = i + stride) {
        let v = x[p.a0 + i];
        acc = fma(v, v, acc);
    }
    let total = reduce_sum(acc, t);
    if (t == 0u) { o[p.a2 + wg.x] = total; }
}
"#;

// Q8 quantization: one invocation per block of 32 values of an f32 matrix.
// scale = max|v| / 127 (0 for an all-zero block); byte = round(v / scale).
const Q8_QUANT: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read_write> q: array<u32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let b = id.x + id.y * p.a11;
    if (b >= p.a2) { return; }
    let src = p.a0 + b * 32u;
    var amax: f32 = 0.0;
    for (var e: u32 = 0u; e < 32u; e = e + 1u) { amax = max(amax, abs(x[src + e])); }
    let scale = amax / 127.0;
    var inv: f32 = 0.0;
    if (scale > 0.0) { inv = 1.0 / scale; }
    let dst = p.a1 + b * 9u;
    q[dst] = bitcast<u32>(scale);
    for (var w: u32 = 0u; w < 8u; w = w + 1u) {
        var word: u32 = 0u;
        for (var j: u32 = 0u; j < 4u; j = j + 1u) {
            let v = clamp(round(x[src + w * 4u + j] * inv), -127.0, 127.0);
            word = word | ((bitcast<u32>(i32(v)) & 255u) << (8u * j));
        }
        q[dst + 1u + w] = word;
    }
}
"#;

// y[i,j] = Σ_k x[i,k] · W[j,k] with W in Q8 ([n rows of k]). One workgroup per
// output value; 256 threads, four per block (8 bytes each), 64 blocks a pass.
const Q8_MM: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> w: array<u32>;
@group(0) @binding(2) var<storage, read_write> y: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
fn sbyte(word: u32, j: u32) -> f32 {
    return f32(bitcast<i32>(word << (24u - 8u * j)) >> 24u);
}
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let t = lid.x;
    let o = wg.x + wg.y * p.a11;
    if (o >= p.a3 * p.a5) { return; }
    let i = o / p.a5;
    let j = o % p.a5;
    let k = p.a4;
    let nb = k / 32u;
    let part = t % 4u;
    var acc: f32 = 0.0;
    for (var blk: u32 = t / 4u; blk < nb; blk = blk + 64u) {
        let base = p.a1 + (j * nb + blk) * 9u;
        let scale = bitcast<f32>(w[base]);
        let xb = p.a0 + i * k + blk * 32u + part * 8u;
        let w0 = w[base + 1u + part * 2u];
        let w1 = w[base + 2u + part * 2u];
        var s: f32 = 0.0;
        for (var e: u32 = 0u; e < 4u; e = e + 1u) {
            s = fma(sbyte(w0, e), x[xb + e], s);
            s = fma(sbyte(w1, e), x[xb + 4u + e], s);
        }
        acc = fma(scale, s, acc);
    }
    let total = reduce_sum(acc, t);
    if (t == 0u) { y[p.a2 + i * p.a5 + j] = total; }
}
"#;

// y[i·n + j] = Σ_k x[i·k + c] · W[j, c] for few rows of x (decoding). Each
// workgroup computes 8 outputs of one x row with 32 invocations per output, so
// a reduction serves 8 outputs and every invocation reads 8 blocks of its row.
const Q8_MV: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read> w: array<u32>;
@group(0) @binding(2) var<storage, read_write> y: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
fn sbyte(word: u32, j: u32) -> f32 {
    return f32(bitcast<i32>(word << (24u - 8u * j)) >> 24u);
}
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let t = lid.x;
    let lane = t % 32u;
    let groups = (p.a5 + 7u) / 8u;
    let o = wg.x + wg.y * p.a11;
    if (o >= p.a3 * groups) { return; }
    let i = o / groups;
    let j = (o % groups) * 8u + t / 32u;
    let k = p.a4;
    let nb = k / 32u;
    let part = lane % 4u;
    var acc: f32 = 0.0;
    if (j < p.a5) {
        for (var blk: u32 = lane / 4u; blk < nb; blk = blk + 8u) {
            let base = p.a1 + (j * nb + blk) * 9u;
            let xb = p.a0 + i * k + blk * 32u + part * 8u;
            let w0 = w[base + 1u + part * 2u];
            let w1 = w[base + 2u + part * 2u];
            var s: f32 = 0.0;
            for (var e: u32 = 0u; e < 4u; e = e + 1u) {
                s = fma(sbyte(w0, e), x[xb + e], s);
                s = fma(sbyte(w1, e), x[xb + 4u + e], s);
            }
            acc = fma(bitcast<f32>(w[base]), s, acc);
        }
    }
    red[t] = acc;
    workgroupBarrier();
    for (var s: u32 = 16u; s > 0u; s = s >> 1u) {
        if (lane < s) { red[t] = red[t] + red[t + s]; }
        workgroupBarrier();
    }
    if (lane == 0u && j < p.a5) { y[p.a2 + i * p.a5 + j] = red[t]; }
}
"#;

// out[a2] = the index of the largest of x[a0 ..][..a1], the lowest index among
// equal values, as an f32 (exact below 2^24). One workgroup of 256.
const ARGMAX: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read_write> o: array<f32>;
@group(0) @binding(2) var<uniform> p: P;
var<workgroup> at: array<u32, 256>;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(local_invocation_id) lid: vec3<u32>) {
    let t = lid.x;
    var best: f32 = -3.4e38;
    var idx: u32 = 0xffffffffu;
    for (var i: u32 = t; i < p.a1; i = i + 256u) {
        let v = x[p.a0 + i];
        if (idx == 0xffffffffu || v > best) { best = v; idx = i; }
    }
    red[t] = best;
    at[t] = idx;
    workgroupBarrier();
    for (var s: u32 = 128u; s > 0u; s = s >> 1u) {
        if (t < s) {
            let b = red[t + s];
            let j = at[t + s];
            if (j != 0xffffffffu && (at[t] == 0xffffffffu || b > red[t] || (b == red[t] && j < at[t]))) {
                red[t] = b;
                at[t] = j;
            }
        }
        workgroupBarrier();
    }
    if (t == 0u) { o[p.a2] = f32(at[0]); }
}
"#;
// y[r·d + e] = Q8 table row ids[r], column e (NaN for an invalid id).
const Q8_GATHER: &str = r#"
@group(0) @binding(0) var<storage, read> table: array<u32>;
@group(0) @binding(1) var<storage, read> ids: array<f32>;
@group(0) @binding(2) var<storage, read_write> o: array<f32>;
@group(0) @binding(3) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a6) { return; }
    let d = p.a4;
    let r = i / d;
    let e = i % d;
    let tok = ids[p.a1 + r];
    if (tok >= 0.0 && tok < f32(p.a5) && tok == floor(tok)) {
        let base = p.a0 + (u32(tok) * (d / 32u) + e / 32u) * 9u;
        let c = e % 32u;
        let word = table[base + 1u + c / 4u];
        let b = f32(bitcast<i32>(word << (24u - 8u * (c % 4u))) >> 24u);
        o[p.a2 + i] = bitcast<f32>(table[base]) * b;
    } else {
        o[p.a2 + i] = bitcast<f32>(0x7fc00000u);
    }
}
"#;

// KV packing operates on contiguous rows, not model weights. Q4 has
// 32 values / 5 words (f32 scale + 4 words of signed nibbles); F16/BF16
// have two 16-bit encodings per word. Nonfinite input is marked invalid
// and becomes NaN at unpack, never a silently valid cache value.
const KV_PACK: &str = r#"
@group(0) @binding(0) var<storage, read> x: array<f32>;
@group(0) @binding(1) var<storage, read_write> q: array<u32>;
@group(0) @binding(2) var<uniform> p: P;
fn finite(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7f800000u) != 0x7f800000u;
}
fn half_bits(x: f32) -> u32 {
    if (!finite(x) || abs(x) > 65504.0) { return 0x7e00u; }
    return pack2x16float(vec2<f32>(x, 0.0)) & 65535u;
}
fn brain_bits(x: f32) -> u32 {
    if (!finite(x)) { return 0x7fc0u; }
    let b = bitcast<u32>(x);
    let rounded = (b + 0x7fffu + ((b >> 16u) & 1u)) >> 16u;
    if ((rounded & 0x7f80u) == 0x7f80u) { return 0x7fc0u; }
    return rounded;
}
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let b = id.x + id.y * p.a11;
    if (b >= p.a2) { return; }
    if (p.a3 == 4u) {
        let src = p.a0 + b * 32u;
        let dst = p.a1 + b * 5u;
        var amax = 0.0;
        var valid = true;
        for (var i: u32 = 0u; i < 32u; i = i + 1u) {
            let value = x[src + i];
            valid = valid && finite(value);
            amax = max(amax, abs(value));
        }
        if (!valid) {
            q[dst] = 0x7fc00000u;
            for (var w: u32 = 0u; w < 4u; w = w + 1u) { q[dst + 1u + w] = 0u; }
            return;
        }
        let scale = amax / 7.0;
        q[dst] = bitcast<u32>(scale);
        for (var w: u32 = 0u; w < 4u; w = w + 1u) {
            var word: u32 = 0u;
            for (var j: u32 = 0u; j < 8u; j = j + 1u) {
                var value = 0.0;
                if (scale > 0.0) { value = clamp(round(x[src + w * 8u + j] / scale), -7.0, 7.0); }
                word = word | ((bitcast<u32>(i32(value)) & 15u) << (4u * j));
            }
            q[dst + 1u + w] = word;
        }
    } else {
        let src = p.a0 + 2u * b;
        var lo: u32 = 0u;
        var hi: u32 = 0u;
        if (p.a3 == 16u) {
            lo = half_bits(x[src]);
            hi = half_bits(x[src + 1u]);
        } else {
            lo = brain_bits(x[src]);
            hi = brain_bits(x[src + 1u]);
        }
        q[p.a1 + b] = lo | (hi << 16u);
    }
}
"#;

const KV_UNPACK: &str = r#"
@group(0) @binding(0) var<storage, read> q: array<u32>;
@group(0) @binding(1) var<storage, read_write> y: array<f32>;
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x + id.y * p.a11;
    if (i >= p.a2) { return; }
    var value: f32 = 0.0;
    if (p.a3 == 4u) {
        let base = p.a0 + (i / 32u) * 5u;
        let c = i % 32u;
        let word = q[base + 1u + c / 8u];
        let nibble = bitcast<i32>(word << (28u - 4u * (c % 8u))) >> 28u;
        value = bitcast<f32>(q[base]) * f32(nibble);
    } else {
        let word = q[p.a0 + i / 2u];
        if (p.a3 == 16u) {
            let pair = unpack2x16float(word);
            value = select(pair.x, pair.y, (i % 2u) != 0u);
        } else {
            value = bitcast<f32>(((word >> (16u * (i % 2u))) & 65535u) << 16u);
        }
    }
    y[p.a1 + i] = value;
}
"#;

fn kv_packed_words(rows: u32, width: u32, format: u32) -> RuntimeResult<usize> {
    positive(&[rows, width])?;
    match format {
        4 if width % 32 == 0 => mul(&[rows, width / 32, 5]),
        16 | 17 if width % 2 == 0 => mul(&[rows, width / 2]),
        _ => Err(AgilangError::invalid_argument(
            "KV format must be 4 (width multiple of 32), 16 or 17 (even width)",
        )),
    }
}

/// Words a Q8 matrix of `rows` × `k` occupies (k a multiple of 32).
pub(crate) fn q8_words(rows: u32, k: u32) -> RuntimeResult<usize> {
    if k == 0 || k % 32 != 0 {
        return Err(AgilangError::invalid_argument(
            "Q8 rows must have a nonzero multiple of 32 columns",
        ));
    }
    mul(&[rows, k / 32, 9])
}

/// Source, storage bindings (read-only flags) and uniform size of a block kernel.
pub(crate) fn spec(id: u8) -> (String, &'static [bool], u64, &'static str) {
    let (body, storage, label): (&str, &'static [bool], &str) = match id {
        K_COPY => (COPY, &[false, true], "AGILANG copy"),
        K_SCALE => (SCALE, &[false], "AGILANG scale"),
        K_ADD => (ADD, &[false, true, true], "AGILANG add"),
        K_RMS_FWD => (RMS_FWD, &[true, true, false, false], "AGILANG rmsnorm"),
        K_RMS_DX => (
            RMS_DX,
            &[true, true, true, true, false],
            "AGILANG rmsnorm dx",
        ),
        K_RMS_DW => (RMS_DW, &[true, true, true, false], "AGILANG rmsnorm dw"),
        K_ROPE => (ROPE, &[true, true, false], "AGILANG rope"),
        K_ATT_P => (ATT_P, &[true, true, false], "AGILANG attention weights"),
        K_ATT_O => (ATT_O, &[true, true, false], "AGILANG attention output"),
        K_ATT_DS => (ATT_DS, &[true, true, true, false], "AGILANG attention ds"),
        K_ATT_DQ => (ATT_DQ, &[true, true, false], "AGILANG attention dq"),
        K_ATT_DKV => (
            ATT_DKV,
            &[true, true, true, true, false, false],
            "AGILANG attention dk dv",
        ),
        K_SWI_F => (SWI_F, &[true, true, false], "AGILANG swiglu"),
        K_SWI_B => (
            SWI_B,
            &[true, true, true, false, false],
            "AGILANG swiglu backward",
        ),
        K_GATHER => (GATHER, &[true, true, false], "AGILANG embedding gather"),
        K_SCATTER => (SCATTER, &[false, true, true], "AGILANG embedding scatter"),
        K_CE => (CE, &[true, true, false, false], "AGILANG cross-entropy"),
        K_Q8_QUANT => (Q8_QUANT, &[true, false], "AGILANG q8 quantize"),
        K_Q8_MM => (Q8_MM, &[true, true, false], "AGILANG q8 matmul"),
        K_Q8_GATHER => (Q8_GATHER, &[true, true, false], "AGILANG q8 gather"),
        K_Q8_MV => (Q8_MV, &[true, true, false], "AGILANG q8 matrix-vector"),
        K_ARGMAX => (ARGMAX, &[true, false], "AGILANG argmax"),
        K_KV_PACK => (KV_PACK, &[true, false], "AGILANG KV pack"),
        K_KV_UNPACK => (KV_UNPACK, &[true, false], "AGILANG KV unpack"),
        _ => (SUMSQ, &[true, false], "AGILANG sum of squares"),
    };
    (format!("{HEADER}{body}"), storage, 64, label)
}

fn uniform(a: [u32; 12], f: [f32; 4]) -> Vec<u8> {
    a.iter()
        .flat_map(|x| x.to_le_bytes())
        .chain(f.iter().flat_map(|x| x.to_le_bytes()))
        .collect()
}

struct Args<'a> {
    values: &'a [f64],
}

impl Args<'_> {
    fn int(&self, i: usize) -> RuntimeResult<u32> {
        let v = self.values[i];
        if v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= f64::from(u32::MAX) {
            Ok(v as u32)
        } else {
            Err(AgilangError::invalid_argument(format!(
                "kernel argument {i} must be a whole number from 0 to 4294967295, not {v}"
            )))
        }
    }
    fn float(&self, i: usize) -> RuntimeResult<f32> {
        let v = self.values[i];
        if v.is_finite() && v.abs() <= f64::from(f32::MAX) {
            Ok(v as f32)
        } else {
            Err(AgilangError::invalid_argument(format!(
                "kernel argument {i} must be a finite f32 value, not {v}"
            )))
        }
    }
}

fn need(len: usize, want: usize, what: &str) -> RuntimeResult<()> {
    if len == want {
        Ok(())
    } else {
        Err(AgilangError::invalid_argument(format!(
            "this kernel takes {want} {what}, not {len}"
        )))
    }
}

fn mul(values: &[u32]) -> RuntimeResult<usize> {
    values.iter().try_fold(1usize, |acc, &v| {
        acc.checked_mul(v as usize)
            .ok_or_else(|| AgilangError::new(ErrorCode::Overflow, "kernel size overflow"))
    })
}

fn positive(values: &[u32]) -> RuntimeResult<()> {
    if values.iter().all(|&v| v > 0) {
        Ok(())
    } else {
        Err(AgilangError::invalid_argument(
            "kernel sizes must be nonzero",
        ))
    }
}

// Queues one dispatch of a block kernel over an explicit workgroup grid.
fn dispatch(
    ctx: &mut Context,
    id: u8,
    handles: &[u64],
    grid: (u32, u32),
    bytes: Vec<u8>,
) -> RuntimeResult<()> {
    let max = ctx.device.limits().max_compute_workgroups_per_dimension;
    if grid.0 > max || grid.1 > max {
        return Err(unavailable(
            "kernel workgroup grid exceeds the adapter's dispatch limits",
        ));
    }
    let storage = spec(id).1.len() as u32;
    if storage > ctx.device.limits().max_storage_buffers_per_shader_stage {
        return Err(unavailable(format!(
            "this kernel needs {storage} storage buffers per shader stage"
        )));
    }
    run_dispatch(ctx, KernelKind::Block(id), handles, grid, &bytes)
}

// One invocation per value, 256 per workgroup; a11 carries the grid row width.
fn elementwise(
    ctx: &mut Context,
    id: u8,
    handles: &[u64],
    count: usize,
    mut a: [u32; 12],
    f: [f32; 4],
) -> RuntimeResult<()> {
    if count == 0 {
        return Ok(());
    }
    let (gx, gy, row) = element_grid(ctx, count)?;
    a[11] = row;
    dispatch(ctx, id, handles, (gx, gy), uniform(a, f))
}

fn ranges(ctx: &Context, checks: &[(u64, u32, usize)]) -> RuntimeResult<()> {
    for &(handle, offset, count) in checks {
        let len = ctx
            .tensors
            .get(&handle)
            .map(|t| t.len)
            .ok_or_else(|| invalid_handle(handle))?;
        check_range(len, offset as usize, count)?;
    }
    Ok(())
}

// Attention sizes shared by forward and backward: (seq, heads, kv heads, head dim).
fn attention_shape(seq: u32, heads: u32, kvh: u32, hd: u32) -> RuntimeResult<()> {
    positive(&[seq, heads, kvh, hd])?;
    if heads % kvh != 0 {
        return Err(AgilangError::invalid_argument(
            "attention heads must be a multiple of the key/value heads",
        ));
    }
    if hd > 256 {
        return Err(AgilangError::invalid_argument(
            "attention head dimension must be at most 256",
        ));
    }
    Ok(())
}

pub(crate) fn tensor_kernel(op: u32, handles: &[u64], values: &[f64]) -> RuntimeResult<()> {
    if handles.is_empty() {
        return Err(AgilangError::invalid_argument(
            "a kernel needs at least one tensor",
        ));
    }
    check_distinct(handles)?;
    let mut cached = pool()?;
    let ctx = tensors_owner(tensor_cards(&mut cached)?, handles)?;
    let a = Args { values };
    let h = handles;
    match op {
        OP_COPY => {
            need(h.len(), 2, "tensors")?;
            need(values.len(), 3, "arguments")?;
            let (dst, src, n) = (a.int(0)?, a.int(1)?, a.int(2)?);
            ranges(ctx, &[(h[0], dst, n as usize), (h[1], src, n as usize)])?;
            elementwise(
                ctx,
                K_COPY,
                h,
                n as usize,
                [dst, src, n, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                [0.0; 4],
            )
        }
        OP_SCALE => {
            need(h.len(), 1, "tensors")?;
            need(values.len(), 3, "arguments")?;
            let (off, n, alpha) = (a.int(0)?, a.int(1)?, a.float(2)?);
            ranges(ctx, &[(h[0], off, n as usize)])?;
            elementwise(
                ctx,
                K_SCALE,
                h,
                n as usize,
                [off, 0, n, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                [alpha, 0.0, 0.0, 0.0],
            )
        }
        OP_ADD => {
            need(h.len(), 3, "tensors")?;
            need(values.len(), 4, "arguments")?;
            let (y, x1, x2, n) = (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?);
            let c = n as usize;
            ranges(ctx, &[(h[0], y, c), (h[1], x1, c), (h[2], x2, c)])?;
            elementwise(
                ctx,
                K_ADD,
                h,
                c,
                [y, x1, n, x2, 0, 0, 0, 0, 0, 0, 0, 0],
                [0.0; 4],
            )
        }
        OP_RMSNORM_FORWARD => {
            need(h.len(), 4, "tensors")?;
            need(values.len(), 7, "arguments")?;
            let (x, w, y, r, rows, d) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            let eps = a.float(6)?;
            positive(&[rows, d])?;
            let n = mul(&[rows, d])?;
            ranges(
                ctx,
                &[
                    (h[0], x, n),
                    (h[1], w, d as usize),
                    (h[2], y, n),
                    (h[3], r, rows as usize),
                ],
            )?;
            let bytes = uniform(
                [x, w, y, r, rows, d, 0, 0, 0, 0, 0, 0],
                [eps, 0.0, 0.0, 0.0],
            );
            dispatch(ctx, K_RMS_FWD, h, (rows, 1), bytes)
        }
        OP_RMSNORM_BACKWARD => {
            need(h.len(), 6, "tensors")?;
            need(values.len(), 8, "arguments")?;
            let (x, w, r, dy, dx, dw) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            let (rows, d) = (a.int(6)?, a.int(7)?);
            positive(&[rows, d])?;
            let n = mul(&[rows, d])?;
            ranges(
                ctx,
                &[
                    (h[0], x, n),
                    (h[1], w, d as usize),
                    (h[2], r, rows as usize),
                    (h[3], dy, n),
                    (h[4], dx, n),
                    (h[5], dw, d as usize),
                ],
            )?;
            let u = [x, w, r, dy, dx, rows, d, 0, 0, 0, 0, 0];
            dispatch(
                ctx,
                K_RMS_DX,
                &[h[0], h[1], h[2], h[3], h[4]],
                (rows, 1),
                uniform(u, [0.0; 4]),
            )?;
            let u = [x, 0, r, dy, dw, rows, d, 0, 0, 0, 0, 0];
            elementwise(
                ctx,
                K_RMS_DW,
                &[h[0], h[2], h[3], h[5]],
                d as usize,
                u,
                [0.0; 4],
            )
        }
        OP_ROPE => {
            need(h.len(), 3, "tensors")?;
            need(values.len(), 7, "arguments")?;
            let (x, tab, y, seq, heads, hd) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            let sign = a.float(6)?;
            positive(&[seq, heads, hd])?;
            if hd % 2 != 0 || (sign != 1.0 && sign != -1.0) {
                return Err(AgilangError::invalid_argument(
                    "rope needs an even head dimension and sign 1 or -1",
                ));
            }
            let n = mul(&[seq, heads, hd])?;
            ranges(
                ctx,
                &[(h[0], x, n), (h[1], tab, mul(&[seq, hd])?), (h[2], y, n)],
            )?;
            let pairs = n / 2;
            let u = [x, tab, y, seq, heads, hd, pairs as u32, 0, 0, 0, 0, 0];
            elementwise(ctx, K_ROPE, h, pairs, u, [sign, 0.0, 0.0, 0.0])
        }
        OP_ATTENTION_FORWARD => {
            // An optional 11th argument, first, computes only query rows
            // first..seq (decoding: earlier rows' outputs are already known).
            need(h.len(), 5, "tensors")?;
            if values.len() != 11 {
                need(values.len(), 10, "arguments")?;
            }
            let (q, k, v, pr, o) = (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?, a.int(4)?);
            let (seq, heads, kvh, hd) = (a.int(5)?, a.int(6)?, a.int(7)?, a.int(8)?);
            let scale = a.float(9)?;
            let first = if values.len() == 11 { a.int(10)? } else { 0 };
            attention_shape(seq, heads, kvh, hd)?;
            if first >= seq {
                return Err(AgilangError::invalid_argument(
                    "attention first row must be below the sequence length",
                ));
            }
            let nq = mul(&[seq, heads, hd])?;
            let nk = mul(&[seq, kvh, hd])?;
            let np = mul(&[heads, seq, seq])?;
            ranges(
                ctx,
                &[
                    (h[0], q, nq),
                    (h[1], k, nk),
                    (h[2], v, nk),
                    (h[3], pr, np),
                    (h[4], o, nq),
                ],
            )?;
            let u = [q, k, pr, seq, heads, kvh, hd, first, 0, 0, 0, 0];
            dispatch(
                ctx,
                K_ATT_P,
                &[h[0], h[1], h[3]],
                (seq - first, heads),
                uniform(u, [scale, 0.0, 0.0, 0.0]),
            )?;
            let outs = mul(&[seq - first, heads, hd])?;
            let u = [pr, v, o, seq, heads, kvh, hd, outs as u32, first, 0, 0, 0];
            elementwise(ctx, K_ATT_O, &[h[3], h[2], h[4]], outs, u, [0.0; 4])
        }
        OP_ATTENTION_BACKWARD => {
            need(h.len(), 9, "tensors")?;
            need(values.len(), 14, "arguments")?;
            let o: Vec<u32> = (0..9).map(|i| a.int(i)).collect::<RuntimeResult<_>>()?;
            let (seq, heads, kvh, hd) = (a.int(9)?, a.int(10)?, a.int(11)?, a.int(12)?);
            let scale = a.float(13)?;
            attention_shape(seq, heads, kvh, hd)?;
            let nq = mul(&[seq, heads, hd])?;
            let nk = mul(&[seq, kvh, hd])?;
            let np = mul(&[heads, seq, seq])?;
            // q k v probs dout ds dq dk dv
            let sizes = [nq, nk, nk, np, nq, np, nq, nk, nk];
            let checks: Vec<(u64, u32, usize)> = (0..9).map(|i| (h[i], o[i], sizes[i])).collect();
            ranges(ctx, &checks)?;
            let u = [o[3], o[4], o[2], o[5], seq, heads, kvh, hd, 0, 0, 0, 0];
            dispatch(
                ctx,
                K_ATT_DS,
                &[h[3], h[4], h[2], h[5]],
                (seq, heads),
                uniform(u, [scale, 0.0, 0.0, 0.0]),
            )?;
            let u = [o[5], o[1], o[6], seq, heads, kvh, hd, nq as u32, 0, 0, 0, 0];
            elementwise(ctx, K_ATT_DQ, &[h[5], h[1], h[6]], nq, u, [0.0; 4])?;
            let u = [
                o[5], o[3], o[0], o[4], o[7], o[8], seq, heads, kvh, hd, nk as u32, 0,
            ];
            elementwise(
                ctx,
                K_ATT_DKV,
                &[h[5], h[3], h[0], h[4], h[7], h[8]],
                nk,
                u,
                [0.0; 4],
            )
        }
        OP_SWIGLU_FORWARD => {
            need(h.len(), 3, "tensors")?;
            need(values.len(), 4, "arguments")?;
            let (g, up, y, n) = (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?);
            let c = n as usize;
            ranges(ctx, &[(h[0], g, c), (h[1], up, c), (h[2], y, c)])?;
            elementwise(
                ctx,
                K_SWI_F,
                h,
                c,
                [g, up, y, n, 0, 0, 0, 0, 0, 0, 0, 0],
                [0.0; 4],
            )
        }
        OP_SWIGLU_BACKWARD => {
            need(h.len(), 5, "tensors")?;
            need(values.len(), 6, "arguments")?;
            let o: Vec<u32> = (0..6).map(|i| a.int(i)).collect::<RuntimeResult<_>>()?;
            let c = o[5] as usize;
            let checks: Vec<(u64, u32, usize)> = (0..5).map(|i| (h[i], o[i], c)).collect();
            ranges(ctx, &checks)?;
            let u = [o[0], o[1], o[2], o[3], o[4], o[5], 0, 0, 0, 0, 0, 0];
            elementwise(ctx, K_SWI_B, h, c, u, [0.0; 4])
        }
        OP_EMBED_GATHER | OP_EMBED_SCATTER_ADD => {
            need(h.len(), 3, "tensors")?;
            need(values.len(), 6, "arguments")?;
            let (t, ids, y, rows, d, vocab) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            positive(&[rows, d, vocab])?;
            let n = mul(&[rows, d])?;
            ranges(
                ctx,
                &[
                    (h[0], t, mul(&[vocab, d])?),
                    (h[1], ids, rows as usize),
                    (h[2], y, n),
                ],
            )?;
            if op == OP_EMBED_GATHER {
                let u = [t, ids, y, rows, d, vocab, n as u32, 0, 0, 0, 0, 0];
                elementwise(ctx, K_GATHER, h, n, u, [0.0; 4])
            } else {
                let u = [t, ids, y, rows, d, vocab, 0, 0, 0, 0, 0, 0];
                elementwise(ctx, K_SCATTER, h, d as usize, u, [0.0; 4])
            }
        }
        OP_CROSS_ENTROPY => {
            need(h.len(), 4, "tensors")?;
            need(values.len(), 7, "arguments")?;
            let (lg, tg, loss, dl, rows, vocab) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            let scale = a.float(6)?;
            positive(&[rows, vocab])?;
            let n = mul(&[rows, vocab])?;
            ranges(
                ctx,
                &[
                    (h[0], lg, n),
                    (h[1], tg, rows as usize),
                    (h[2], loss, rows as usize),
                    (h[3], dl, n),
                ],
            )?;
            let u = [lg, tg, loss, dl, rows, vocab, 0, 0, 0, 0, 0, 0];
            dispatch(ctx, K_CE, h, (rows, 1), uniform(u, [scale, 0.0, 0.0, 0.0]))
        }
        OP_SUM_SQUARES => {
            need(h.len(), 2, "tensors")?;
            need(values.len(), 4, "arguments")?;
            let (x, n, o, groups) = (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?);
            positive(&[n, groups])?;
            ranges(ctx, &[(h[0], x, n as usize), (h[1], o, groups as usize)])?;
            let u = [x, n, o, groups, 0, 0, 0, 0, 0, 0, 0, 0];
            dispatch(ctx, K_SUMSQ, h, (groups, 1), uniform(u, [0.0; 4]))
        }
        OP_Q8_QUANTIZE => {
            // handles: f32 source, Q8 destination; args: src, dst (words), rows, k
            need(h.len(), 2, "tensors")?;
            need(values.len(), 4, "arguments")?;
            let (src, dst, rows, k) = (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?);
            positive(&[rows])?;
            let words = q8_words(rows, k)?;
            let blocks = mul(&[rows, k / 32])?;
            ranges(ctx, &[(h[0], src, mul(&[rows, k])?), (h[1], dst, words)])?;
            let u = [src, dst, blocks as u32, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            elementwise(ctx, K_Q8_QUANT, h, blocks, u, [0.0; 4])
        }
        OP_Q8_MATMUL => {
            // handles: f32 x [m,k], Q8 W [n,k], f32 y [m,n]; args: x, w (words), y, m, k, n
            need(h.len(), 3, "tensors")?;
            need(values.len(), 6, "arguments")?;
            let (x, w, y) = (a.int(0)?, a.int(1)?, a.int(2)?);
            let (m, k, n) = (a.int(3)?, a.int(4)?, a.int(5)?);
            positive(&[m, n])?;
            let words = q8_words(n, k)?;
            let outs = mul(&[m, n])?;
            ranges(
                ctx,
                &[(h[0], x, mul(&[m, k])?), (h[1], w, words), (h[2], y, outs)],
            )?;
            // Few rows (decoding): 8 outputs per workgroup; else one each.
            let (id, groups) = if m <= Q8_MV_ROWS {
                (K_Q8_MV, mul(&[m, n.div_ceil(8)])?)
            } else {
                (K_Q8_MM, outs)
            };
            let max = ctx.device.limits().max_compute_workgroups_per_dimension as usize;
            let gx = groups.min(max);
            let gy = groups.div_ceil(gx);
            let u = [x, w, y, m, k, n, 0, 0, 0, 0, 0, gx as u32];
            dispatch(ctx, id, h, (gx as u32, gy as u32), uniform(u, [0.0; 4]))
        }
        OP_Q8_GATHER => {
            // handles: Q8 table [vocab,d], f32 ids, f32 y; args: t (words), ids, y, rows, d, vocab
            need(h.len(), 3, "tensors")?;
            need(values.len(), 6, "arguments")?;
            let (t, ids, y, rows, d, vocab) = (
                a.int(0)?,
                a.int(1)?,
                a.int(2)?,
                a.int(3)?,
                a.int(4)?,
                a.int(5)?,
            );
            positive(&[rows, vocab])?;
            let words = q8_words(vocab, d)?;
            let n = mul(&[rows, d])?;
            ranges(
                ctx,
                &[(h[0], t, words), (h[1], ids, rows as usize), (h[2], y, n)],
            )?;
            let u = [t, ids, y, rows, d, vocab, n as u32, 0, 0, 0, 0, 0];
            elementwise(ctx, K_Q8_GATHER, h, n, u, [0.0; 4])
        }
        OP_KV_PACK | OP_KV_UNPACK => {
            // handles: source, destination; args: source offset, destination
            // offset, rows, width, format (4=Q4, 16=FP16, 17=BF16).
            need(h.len(), 2, "tensors")?;
            need(values.len(), 5, "arguments")?;
            let (src, dst, rows, width, format) =
                (a.int(0)?, a.int(1)?, a.int(2)?, a.int(3)?, a.int(4)?);
            let words = kv_packed_words(rows, width, format)?;
            let n = mul(&[rows, width])?;
            let (id, count, src_len, dst_len) = if op == OP_KV_PACK {
                let blocks = if format == 4 { n / 32 } else { n / 2 };
                (K_KV_PACK, blocks, n, words)
            } else {
                (K_KV_UNPACK, n, words, n)
            };
            // Shader offsets and invocation indices are u32, not host usize.
            if src_len as u64 + u64::from(src) > u64::from(u32::MAX)
                || dst_len as u64 + u64::from(dst) > u64::from(u32::MAX)
            {
                return Err(AgilangError::invalid_argument(
                    "KV packed range exceeds u32",
                ));
            }
            ranges(ctx, &[(h[0], src, src_len), (h[1], dst, dst_len)])?;
            let u = [src, dst, count as u32, format, 0, 0, 0, 0, 0, 0, 0, 0];
            elementwise(ctx, id, h, count, u, [0.0; 4])
        }
        OP_ARGMAX => {
            // handles: f32 x, f32 out; args: x_off, count, out_off
            need(h.len(), 2, "tensors")?;
            need(values.len(), 3, "arguments")?;
            let (x, n, o) = (a.int(0)?, a.int(1)?, a.int(2)?);
            positive(&[n])?;
            if n >= 1 << 24 {
                return Err(AgilangError::invalid_argument(
                    "argmax count must be below 2^24 so the index is exact in f32",
                ));
            }
            ranges(ctx, &[(h[0], x, n as usize), (h[1], o, 1)])?;
            let u = [x, n, o, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            dispatch(ctx, K_ARGMAX, h, (1, 1), uniform(u, [0.0; 4]))
        }
        OP_SYNC => {
            need(values.len(), 0, "arguments")?;
            flush_batch(ctx);
            ctx.device.poll(wgpu::Maintain::Wait);
            ctx.batches.clear();
            ctx.in_flight.clear();
            Ok(())
        }
        _ => Err(AgilangError::invalid_argument(format!(
            "unknown device kernel {op}; kernels are numbered 1 to 21"
        ))),
    }
}
