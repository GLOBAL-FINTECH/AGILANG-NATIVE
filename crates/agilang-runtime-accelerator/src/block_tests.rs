// Hardware parity tests for the transformer-block kernels (AGILANG_TEST_VULKAN=1).
// Each kernel is checked against an f64 CPU reference that follows AMI Nano's
// own training formulas (training/train.agi), and the references' backward
// passes are themselves checked against finite differences of their forward
// passes. Shapes are small and odd so every bounds and group path runs.

use super::*;

const SEQ: usize = 37;
const HEADS: usize = 4;
const KVH: usize = 2;
const HD: usize = 16;
const D: usize = 48;
const VOCAB: usize = 300;

fn on() -> bool {
    std::env::var("AGILANG_TEST_VULKAN").ok().as_deref() == Some("1")
}

fn rnd(n: usize, seed: u64) -> Vec<f64> {
    let mut s = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..n)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
        })
        .collect()
}

fn up(values: &[f64]) -> u64 {
    let h = device_tensor_new(values.len().max(1)).unwrap();
    let f: Vec<f32> = values.iter().map(|&v| v as f32).collect();
    if !f.is_empty() {
        device_tensor_write(h, 0, &f).unwrap();
    }
    h
}

fn zeros(n: usize) -> u64 {
    up(&vec![0.0; n])
}

fn down(h: u64, n: usize) -> Vec<f64> {
    device_tensor_read(h, 0, n)
        .unwrap()
        .iter()
        .map(|&v| v as f64)
        .collect()
}

// Rounds through f32, as the device sees its inputs.
fn f32s(values: &[f64]) -> Vec<f64> {
    values.iter().map(|&v| v as f32 as f64).collect()
}

fn close(got: &[f64], want: &[f64], tol: f64, what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    let mut worst = 0.0f64;
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let err = (g - w).abs() / (1.0 + w.abs());
        assert!(g.is_finite(), "{what}[{i}] = {g}");
        worst = worst.max(err);
        assert!(err <= tol, "{what}[{i}]: got {g}, want {w}");
    }
    println!("{what}: worst relative error {worst:.2e}");
}

fn k(op: u32, handles: &[u64], args: &[f64]) {
    device_tensor_kernel(op, handles, args).unwrap();
}

fn release(handles: &[u64]) {
    for &h in handles {
        device_tensor_release(h).unwrap();
    }
}

// ---------- f64 references ----------

fn rms_fwd(x: &[f64], w: &[f64], rows: usize, d: usize, eps: f64) -> (Vec<f64>, Vec<f64>) {
    let mut y = vec![0.0; rows * d];
    let mut r = vec![0.0; rows];
    for i in 0..rows {
        let ss: f64 = x[i * d..(i + 1) * d].iter().map(|v| v * v).sum();
        let rms = (ss / d as f64 + eps).sqrt();
        r[i] = 1.0 / rms;
        for j in 0..d {
            y[i * d + j] = x[i * d + j] / rms * w[j];
        }
    }
    (y, r)
}

fn rms_bwd(
    x: &[f64],
    w: &[f64],
    dy: &[f64],
    rows: usize,
    d: usize,
    eps: f64,
) -> (Vec<f64>, Vec<f64>) {
    let mut dx = vec![0.0; rows * d];
    let mut dw = vec![0.0; d];
    for i in 0..rows {
        let ss: f64 = x[i * d..(i + 1) * d].iter().map(|v| v * v).sum();
        let r = (ss / d as f64 + eps).sqrt();
        let mut gr = 0.0;
        for j in 0..d {
            let u = dy[i * d + j] * w[j];
            dw[j] += dy[i * d + j] * x[i * d + j] / r;
            dx[i * d + j] = u / r;
            gr -= u * x[i * d + j] / (r * r);
        }
        let dss = gr * 0.5 / r / d as f64;
        for j in 0..d {
            dx[i * d + j] += 2.0 * dss * x[i * d + j];
        }
    }
    (dx, dw)
}

fn rope_table(seq: usize, hd: usize, theta: f64) -> Vec<f64> {
    let mut t = vec![0.0; seq * hd];
    for p in 0..seq {
        for i in 0..hd / 2 {
            let a = p as f64 * theta.powf(-2.0 * i as f64 / hd as f64);
            t[(p * hd / 2 + i) * 2] = a.cos();
            t[(p * hd / 2 + i) * 2 + 1] = a.sin();
        }
    }
    t
}

fn rope(x: &[f64], tab: &[f64], seq: usize, heads: usize, hd: usize, sign: f64) -> Vec<f64> {
    let mut y = vec![0.0; x.len()];
    for t in 0..seq {
        for h in 0..heads {
            for i in 0..hd / 2 {
                let c = tab[(t * hd / 2 + i) * 2];
                let s = tab[(t * hd / 2 + i) * 2 + 1] * sign;
                let at = t * heads * hd + h * hd + 2 * i;
                y[at] = x[at] * c - x[at + 1] * s;
                y[at + 1] = x[at] * s + x[at + 1] * c;
            }
        }
    }
    y
}

fn attn_probs(q: &[f64], k: &[f64], scale: f64) -> Vec<f64> {
    let group = HEADS / KVH;
    let mut p = vec![0.0; HEADS * SEQ * SEQ];
    for h in 0..HEADS {
        let g = h / group;
        for i in 0..SEQ {
            let row = h * SEQ * SEQ + i * SEQ;
            let mut top = f64::MIN;
            for j in 0..=i {
                let dot: f64 = (0..HD)
                    .map(|e| q[i * HEADS * HD + h * HD + e] * k[j * KVH * HD + g * HD + e])
                    .sum();
                p[row + j] = dot * scale;
                top = top.max(p[row + j]);
            }
            let mut total = 0.0;
            for j in 0..=i {
                p[row + j] = (p[row + j] - top).exp();
                total += p[row + j];
            }
            for j in 0..=i {
                p[row + j] /= total;
            }
        }
    }
    p
}

fn attn_fwd(q: &[f64], k: &[f64], v: &[f64], scale: f64) -> (Vec<f64>, Vec<f64>) {
    let group = HEADS / KVH;
    let p = attn_probs(q, k, scale);
    let mut o = vec![0.0; SEQ * HEADS * HD];
    for i in 0..SEQ {
        for h in 0..HEADS {
            let g = h / group;
            for e in 0..HD {
                o[i * HEADS * HD + h * HD + e] = (0..=i)
                    .map(|j| p[h * SEQ * SEQ + i * SEQ + j] * v[j * KVH * HD + g * HD + e])
                    .sum();
            }
        }
    }
    (o, p)
}

// AMI's tr_attention_backward.
fn attn_bwd(
    q: &[f64],
    k: &[f64],
    v: &[f64],
    go: &[f64],
    scale: f64,
) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let group = HEADS / KVH;
    let p = attn_probs(q, k, scale);
    let (qw, kw) = (HEADS * HD, KVH * HD);
    let mut dq = vec![0.0; SEQ * qw];
    let mut dk = vec![0.0; SEQ * kw];
    let mut dv = vec![0.0; SEQ * kw];
    for t in 0..SEQ {
        for h in 0..HEADS {
            let g = h / group;
            let mut dw = vec![0.0; SEQ];
            let mut sdw = 0.0;
            for j in 0..=t {
                let wj = p[h * SEQ * SEQ + t * SEQ + j];
                let mut acc = 0.0;
                for e in 0..HD {
                    let gv = go[t * qw + h * HD + e];
                    acc += gv * v[j * kw + g * HD + e];
                    dv[j * kw + g * HD + e] += gv * wj;
                }
                dw[j] = acc;
                sdw += wj * acc;
            }
            for j in 0..=t {
                let ds = p[h * SEQ * SEQ + t * SEQ + j] * (dw[j] - sdw) * scale;
                for e in 0..HD {
                    dq[t * qw + h * HD + e] += ds * k[j * kw + g * HD + e];
                    dk[j * kw + g * HD + e] += ds * q[t * qw + h * HD + e];
                }
            }
        }
    }
    (dq, dk, dv)
}

fn silu(g: f64) -> f64 {
    g / (1.0 + (-g).exp())
}

fn ce(
    logits: &[f64],
    targets: &[f64],
    rows: usize,
    vocab: usize,
    scale: f64,
) -> (Vec<f64>, Vec<f64>) {
    let mut loss = vec![0.0; rows];
    let mut dl = vec![0.0; rows * vocab];
    for r in 0..rows {
        if targets[r] < 0.0 {
            continue;
        }
        let row = &logits[r * vocab..(r + 1) * vocab];
        let top = row.iter().cloned().fold(f64::MIN, f64::max);
        let total: f64 = row.iter().map(|v| (v - top).exp()).sum();
        let t = targets[r] as usize;
        loss[r] = total.ln() + top - row[t];
        for j in 0..vocab {
            let mut g = (row[j] - top).exp() / total;
            if j == t {
                g -= 1.0;
            }
            dl[r * vocab + j] = g * scale;
        }
    }
    (loss, dl)
}

// Directional finite difference of f at x along u, against the analytic dot.
fn check_gradient(f: &dyn Fn(&[f64]) -> f64, x: &[f64], grad: &[f64], seed: u64, what: &str) {
    let u = rnd(x.len(), seed);
    let h = 1e-5;
    let plus: Vec<f64> = x.iter().zip(&u).map(|(a, b)| a + h * b).collect();
    let minus: Vec<f64> = x.iter().zip(&u).map(|(a, b)| a - h * b).collect();
    let numeric = (f(&plus) - f(&minus)) / (2.0 * h);
    let analytic: f64 = grad.iter().zip(&u).map(|(a, b)| a * b).sum();
    assert!(
        (numeric - analytic).abs() <= 1e-6 * (1.0 + analytic.abs()),
        "{what}: finite difference {numeric} vs analytic {analytic}"
    );
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
fn reference_backward_passes_match_finite_differences() {
    let scale = 1.0 / (HD as f64).sqrt();
    let (q, kk, v) = (
        rnd(SEQ * HEADS * HD, 1),
        rnd(SEQ * KVH * HD, 2),
        rnd(SEQ * KVH * HD, 3),
    );
    let go = rnd(SEQ * HEADS * HD, 4);
    let (dq, dk, dv) = attn_bwd(&q, &kk, &v, &go, scale);
    check_gradient(
        &|x| dot(&attn_fwd(x, &kk, &v, scale).0, &go),
        &q,
        &dq,
        5,
        "attention dq",
    );
    check_gradient(
        &|x| dot(&attn_fwd(&q, x, &v, scale).0, &go),
        &kk,
        &dk,
        6,
        "attention dk",
    );
    check_gradient(
        &|x| dot(&attn_fwd(&q, &kk, x, scale).0, &go),
        &v,
        &dv,
        7,
        "attention dv",
    );
    let (x, w, dy) = (rnd(SEQ * D, 8), rnd(D, 9), rnd(SEQ * D, 10));
    let (dx, dw) = rms_bwd(&x, &w, &dy, SEQ, D, 1e-5);
    check_gradient(
        &|z| dot(&rms_fwd(z, &w, SEQ, D, 1e-5).0, &dy),
        &x,
        &dx,
        11,
        "rmsnorm dx",
    );
    check_gradient(
        &|z| dot(&rms_fwd(&x, z, SEQ, D, 1e-5).0, &dy),
        &w,
        &dw,
        12,
        "rmsnorm dw",
    );
    let tab = rope_table(SEQ, HD, 10000.0);
    let back = rope(&go, &tab, SEQ, HEADS, HD, -1.0);
    check_gradient(
        &|z| dot(&rope(z, &tab, SEQ, HEADS, HD, 1.0), &go),
        &q,
        &back,
        13,
        "rope",
    );
    let logits = rnd(5 * VOCAB, 14);
    let targets = vec![3.0, 299.0, -1.0, 0.0, 150.0];
    let (_, dl) = ce(&logits, &targets, 5, VOCAB, 0.25);
    check_gradient(
        &|z| ce(z, &targets, 5, VOCAB, 1.0).0.iter().sum::<f64>() * 0.25,
        &logits,
        &dl,
        15,
        "cross-entropy",
    );
}

#[test]
fn hardware_block_kernels_match_cpu_reference_opt_in() {
    if !on() {
        return;
    }
    let _gpu = super::tests::GPU_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before = device_tensor_count();
    let tol = 2e-4;

    // copy, scale, add, sum of squares
    let a = f32s(&rnd(1000, 20));
    let b = f32s(&rnd(1000, 21));
    let (ha, hb, hy) = (up(&a), up(&b), zeros(1000));
    k(block_ops::COPY, &[hy, ha], &[10.0, 3.0, 500.0]);
    k(block_ops::SCALE, &[hy], &[10.0, 100.0, -2.0]);
    let got = down(hy, 1000);
    for i in 0..1000 {
        let mut want = if (10..510).contains(&i) {
            a[i - 7]
        } else {
            0.0
        };
        if (10..110).contains(&i) {
            want *= -2.0;
        }
        assert_eq!(got[i], want, "copy/scale {i}");
    }
    k(block_ops::ADD, &[hy, ha, hb], &[0.0, 0.0, 0.0, 1000.0]);
    let want: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
    close(&down(hy, 1000), &want, 1e-6, "add");
    let hs = zeros(7);
    k(block_ops::SUM_SQUARES, &[ha, hs], &[0.0, 1000.0, 0.0, 7.0]);
    let total: f64 = down(hs, 7).iter().sum();
    close(
        &[total],
        &[a.iter().map(|v| v * v).sum()],
        1e-5,
        "sum of squares",
    );
    release(&[ha, hb, hy, hs]);

    // RMS norm, offsets inside larger tensors
    let (x, w, dy) = (
        f32s(&rnd(SEQ * D, 22)),
        f32s(&rnd(D, 23)),
        f32s(&rnd(SEQ * D, 24)),
    );
    let pad = |v: &[f64]| [vec![9.0; 5], v.to_vec()].concat();
    let (hx, hw, hdy) = (up(&pad(&x)), up(&pad(&w)), up(&pad(&dy)));
    let (hy, hr, hdx, hdw) = (
        zeros(SEQ * D + 3),
        zeros(SEQ + 2),
        zeros(SEQ * D),
        up(&vec![0.5; D]),
    );
    let n = SEQ as f64;
    k(
        block_ops::RMSNORM_FORWARD,
        &[hx, hw, hy, hr],
        &[5.0, 5.0, 3.0, 2.0, n, D as f64, 1e-5],
    );
    let (wy, wr) = rms_fwd(&x, &w, SEQ, D, 1e-5);
    close(&down(hy, SEQ * D + 3)[3..], &wy, tol, "rmsnorm forward");
    close(&down(hr, SEQ + 2)[2..], &wr, tol, "rmsnorm 1/rms");
    k(
        block_ops::RMSNORM_BACKWARD,
        &[hx, hw, hr, hdy, hdx, hdw],
        &[5.0, 5.0, 2.0, 5.0, 0.0, 0.0, n, D as f64],
    );
    let (wdx, wdw) = rms_bwd(&x, &w, &dy, SEQ, D, 1e-5);
    close(&down(hdx, SEQ * D), &wdx, tol, "rmsnorm dx");
    let acc: Vec<f64> = wdw.iter().map(|v| v + 0.5).collect();
    close(&down(hdw, D), &acc, tol, "rmsnorm dw (accumulated)");
    release(&[hx, hw, hdy, hy, hr, hdx, hdw]);

    // RoPE both ways
    let nq = SEQ * HEADS * HD;
    let xq = f32s(&rnd(nq, 25));
    let tab = f32s(&rope_table(SEQ, HD, 10000.0));
    let (hq, ht, hout) = (up(&xq), up(&tab), zeros(nq));
    for sign in [1.0, -1.0] {
        k(
            block_ops::ROPE,
            &[hq, ht, hout],
            &[0.0, 0.0, 0.0, n, HEADS as f64, HD as f64, sign],
        );
        close(
            &down(hout, nq),
            &rope(&xq, &tab, SEQ, HEADS, HD, sign),
            tol,
            "rope",
        );
    }
    release(&[hq, ht, hout]);

    // Attention forward and backward
    let nk = SEQ * KVH * HD;
    let np = HEADS * SEQ * SEQ;
    let scale = 1.0 / (HD as f64).sqrt();
    let (q, kk, v, go) = (
        f32s(&rnd(nq, 26)),
        f32s(&rnd(nk, 27)),
        f32s(&rnd(nk, 28)),
        f32s(&rnd(nq, 29)),
    );
    let (hq, hk, hv, hgo) = (up(&q), up(&kk), up(&v), up(&go));
    let (hp, ho) = (up(&vec![7.0; np]), zeros(nq));
    let shape = [n, HEADS as f64, KVH as f64, HD as f64, scale];
    k(
        block_ops::ATTENTION_FORWARD,
        &[hq, hk, hv, hp, ho],
        &[&[0.0; 5][..], &shape].concat(),
    );
    let (wo, wp) = attn_fwd(&q, &kk, &v, scale);
    close(&down(hp, np), &wp, tol, "attention probabilities");
    close(&down(ho, nq), &wo, tol, "attention output");
    // Decoding form: only query rows first..SEQ are computed; rows below keep
    // whatever the output and probability tensors held (here 5.0 and 7.0).
    for first in [1usize, SEQ - 1] {
        let (hp2, ho2) = (up(&vec![7.0; np]), up(&vec![5.0; nq]));
        k(
            block_ops::ATTENTION_FORWARD,
            &[hq, hk, hv, hp2, ho2],
            &[&[0.0; 5][..], &shape, &[first as f64]].concat(),
        );
        let row = HEADS * HD;
        let mut want = vec![5.0; nq];
        want[first * row..].copy_from_slice(&wo[first * row..]);
        close(
            &down(ho2, nq),
            &want,
            tol,
            &format!("attention output from row {first}"),
        );
        let got_p = down(hp2, np);
        for h in 0..HEADS {
            for i in 0..SEQ {
                let at = h * SEQ * SEQ + i * SEQ;
                let want_row = if i >= first {
                    wp[at..at + SEQ].to_vec()
                } else {
                    vec![7.0; SEQ]
                };
                close(
                    &got_p[at..at + SEQ],
                    &want_row,
                    tol,
                    "attention probabilities from a row",
                );
            }
        }
        release(&[hp2, ho2]);
    }
    // first must be below the sequence length.
    assert!(device_tensor_kernel(
        block_ops::ATTENTION_FORWARD,
        &[hq, hk, hv, hp, ho],
        &[&[0.0; 5][..], &shape, &[n]].concat(),
    )
    .is_err());
    // argmax: lowest index among equal maxima, offsets on both sides, a count
    // that is not a multiple of 256, a maximum in the last place, one value.
    let mut xs = vec![-3.0; 1000];
    xs[0] = -1.0e30;
    xs[700] = 2.5;
    xs[333] = 2.5;
    let hx = up(&[vec![99.0; 4], xs.clone()].concat());
    let hm = up(&[9.0, 9.0, 9.0]);
    k(block_ops::ARGMAX, &[hx, hm], &[4.0, 1000.0, 1.0]);
    assert_eq!(down(hm, 3), vec![9.0, 333.0, 9.0]);
    xs[999] = 3.0;
    let hx2 = up(&xs);
    k(block_ops::ARGMAX, &[hx2, hm], &[0.0, 1000.0, 0.0]);
    k(block_ops::ARGMAX, &[hx2, hm], &[999.0, 1.0, 2.0]);
    assert_eq!(down(hm, 3), vec![999.0, 333.0, 0.0]);
    let all_low = up(&vec![-5.0; 300]);
    k(block_ops::ARGMAX, &[all_low, hm], &[0.0, 300.0, 1.0]);
    assert_eq!(down(hm, 3)[1], 0.0);
    assert!(device_tensor_kernel(block_ops::ARGMAX, &[hx2, hm], &[0.0, 1001.0, 0.0]).is_err());
    release(&[hx, hx2, hm, all_low]);
    let (hds, hdq, hdk, hdv) = (zeros(np), zeros(nq), zeros(nk), zeros(nk));
    k(
        block_ops::ATTENTION_BACKWARD,
        &[hq, hk, hv, hp, hgo, hds, hdq, hdk, hdv],
        &[&[0.0; 9][..], &shape].concat(),
    );
    let (wdq, wdk, wdv) = attn_bwd(&q, &kk, &v, &go, scale);
    close(&down(hdq, nq), &wdq, tol, "attention dq");
    close(&down(hdk, nk), &wdk, tol, "attention dk");
    close(&down(hdv, nk), &wdv, tol, "attention dv");
    release(&[hq, hk, hv, hgo, hp, ho, hds, hdq, hdk, hdv]);

    // SwiGLU
    let m = 1000;
    let (g, u, dy) = (f32s(&rnd(m, 30)), f32s(&rnd(m, 31)), f32s(&rnd(m, 32)));
    let (hg, hu, hdy, hy, hdg, hdu) = (up(&g), up(&u), up(&dy), zeros(m), zeros(m), zeros(m));
    k(
        block_ops::SWIGLU_FORWARD,
        &[hg, hu, hy],
        &[0.0, 0.0, 0.0, m as f64],
    );
    let wy: Vec<f64> = (0..m).map(|i| silu(g[i]) * u[i]).collect();
    close(&down(hy, m), &wy, tol, "swiglu forward");
    k(
        block_ops::SWIGLU_BACKWARD,
        &[hg, hu, hdy, hdg, hdu],
        &[0.0, 0.0, 0.0, 0.0, 0.0, m as f64],
    );
    let wdu: Vec<f64> = (0..m).map(|i| dy[i] * silu(g[i])).collect();
    let wdg: Vec<f64> = (0..m)
        .map(|i| {
            let s = 1.0 / (1.0 + (-g[i]).exp());
            dy[i] * u[i] * s * (1.0 + g[i] * (1.0 - s))
        })
        .collect();
    close(&down(hdu, m), &wdu, tol, "swiglu dup");
    close(&down(hdg, m), &wdg, tol, "swiglu dgate");
    release(&[hg, hu, hdy, hy, hdg, hdu]);

    // Embedding gather and deterministic scatter-add, repeated ids included
    let table = f32s(&rnd(VOCAB * D, 33));
    let ids: Vec<f64> = (0..SEQ)
        .map(|i| ((i * 7) % 11 + (i % 3) * 140) as f64)
        .collect();
    let (htab, hid, hrow) = (up(&table), up(&ids), zeros(SEQ * D));
    let ev = [0.0, 0.0, 0.0, n, D as f64, VOCAB as f64];
    k(block_ops::EMBED_GATHER, &[htab, hid, hrow], &ev);
    let want: Vec<f64> = (0..SEQ * D)
        .map(|i| table[ids[i / D] as usize * D + i % D])
        .collect();
    assert_eq!(down(hrow, SEQ * D), want, "gather");
    let dy = f32s(&rnd(SEQ * D, 34));
    let (hdt, hdy) = (zeros(VOCAB * D), up(&dy));
    k(block_ops::EMBED_SCATTER_ADD, &[hdt, hid, hdy], &ev);
    let mut want = vec![0.0; VOCAB * D];
    for r in 0..SEQ {
        for e in 0..D {
            want[ids[r] as usize * D + e] += dy[r * D + e];
        }
    }
    close(&down(hdt, VOCAB * D), &want, 1e-6, "scatter-add");
    release(&[htab, hid, hrow, hdt, hdy]);

    // Cross-entropy with a masked row; vocabulary larger than one workgroup
    let rows = 5;
    let vocab = 3001;
    let logits = f32s(
        &rnd(rows * vocab, 35)
            .iter()
            .map(|v| v * 8.0)
            .collect::<Vec<_>>(),
    );
    let targets = vec![3.0, 3000.0, -1.0, 0.0, 1500.0];
    let (hl, htg, hloss, hdl) = (up(&logits), up(&targets), zeros(rows), zeros(rows * vocab));
    k(
        block_ops::CROSS_ENTROPY,
        &[hl, htg, hloss, hdl],
        &[0.0, 0.0, 0.0, 0.0, rows as f64, vocab as f64, 0.25],
    );
    let (wl, wd) = ce(&logits, &targets, rows, vocab, 0.25);
    close(&down(hloss, rows), &wl, tol, "cross-entropy loss");
    close(&down(hdl, rows * vocab), &wd, tol, "cross-entropy dlogits");
    release(&[hl, htg, hloss, hdl]);
    assert_eq!(device_tensor_count(), before);
}

#[test]
fn hardware_block_kernels_refuse_bad_calls_opt_in() {
    if !on() {
        return;
    }
    let _gpu = super::tests::GPU_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let code = |r: RuntimeResult<()>| r.unwrap_err().code;
    let (a, b) = (zeros(10), zeros(10));
    assert_eq!(
        code(device_tensor_kernel(99, &[a], &[])),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::COPY,
            &[a, a],
            &[0.0, 0.0, 1.0]
        )),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        code(device_tensor_kernel(block_ops::COPY, &[a, b], &[0.0, 0.0])),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::COPY,
            &[a, b],
            &[5.0, 0.0, 6.0]
        )),
        ErrorCode::OutOfBounds
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::COPY,
            &[a, b],
            &[0.5, 0.0, 1.0]
        )),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::SCALE,
            &[a],
            &[0.0, 1.0, f64::NAN]
        )),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::COPY,
            &[a, 999_999],
            &[0.0, 0.0, 1.0]
        )),
        ErrorCode::InvalidHandle
    );
    // 3 heads cannot share 2 key/value heads.
    let args = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 3.0, 2.0, 2.0, 1.0];
    let t: Vec<u64> = (0..3).map(|_| zeros(10)).collect();
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::ATTENTION_FORWARD,
            &[t[0], t[1], t[2], a, b],
            &args
        )),
        ErrorCode::InvalidArgument
    );
    device_tensor_kernel(block_ops::SYNC, &[a], &[]).unwrap();
    release(&[a, b, t[0], t[1], t[2]]);
}

#[test]
fn hardware_tiled_matmul_matches_cpu_for_every_layout_opt_in() {
    if !on() {
        return;
    }
    let _gpu = super::tests::GPU_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &(m, kk, n) in &[(1, 1, 1), (70, 33, 130), (64, 64, 64), (129, 17, 65)] {
        let a = f32s(&rnd(m * kk, 40));
        let b = f32s(&rnd(kk * n, 41));
        for flags in 0..4u32 {
            // Stored layouts: A [m,k] or [k,m]; B [k,n] or [n,k].
            let a_at = |r: usize, p: usize| {
                if flags & 1 != 0 {
                    a[p * m + r]
                } else {
                    a[r * kk + p]
                }
            };
            let b_at = |p: usize, c: usize| {
                if flags & 2 != 0 {
                    b[c * kk + p]
                } else {
                    b[p * n + c]
                }
            };
            let want: Vec<f64> = (0..m * n)
                .map(|i| (0..kk).map(|p| a_at(i / n, p) * b_at(p, i % n)).sum())
                .collect();
            let (ha, hb, ho) = (
                up(&[vec![0.0; 3], a.clone()].concat()),
                up(&b),
                zeros(m * n + 2),
            );
            device_tensor_matmul(ho, 2, ha, 3, hb, 0, m, kk, n, flags).unwrap();
            close(
                &down(ho, m * n + 2)[2..],
                &want,
                1e-5,
                &format!("matmul {m}x{kk}x{n} flags {flags}"),
            );
            release(&[ha, hb, ho]);
        }
    }
}

// Operation numbers of device_tensor_kernel, as AGILANG programs pass them.
mod block_ops {
    pub const COPY: u32 = 1;
    pub const SCALE: u32 = 2;
    pub const ADD: u32 = 3;
    pub const RMSNORM_FORWARD: u32 = 4;
    pub const RMSNORM_BACKWARD: u32 = 5;
    pub const ROPE: u32 = 6;
    pub const ATTENTION_FORWARD: u32 = 7;
    pub const ATTENTION_BACKWARD: u32 = 8;
    pub const SWIGLU_FORWARD: u32 = 9;
    pub const SWIGLU_BACKWARD: u32 = 10;
    pub const EMBED_GATHER: u32 = 11;
    pub const EMBED_SCATTER_ADD: u32 = 12;
    pub const CROSS_ENTROPY: u32 = 13;
    pub const SUM_SQUARES: u32 = 14;
    pub const SYNC: u32 = 15;
    pub const Q8_QUANTIZE: u32 = 16;
    pub const Q8_MATMUL: u32 = 17;
    pub const Q8_GATHER: u32 = 18;
    pub const ARGMAX: u32 = 19;
}

// ---------- Q8 weights (ops 16-18) ----------

// CPU reference of the device quantization: per block of 32, scale =
// max|v|/127 in f32, byte = round-half-away(v/scale) clamped to ±127.
fn q8_ref(x: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; x.len()];
    for (b, chunk) in x.chunks(32).enumerate() {
        let f: Vec<f32> = chunk.iter().map(|&v| v as f32).collect();
        let amax = f.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
        let scale = amax / 127.0;
        let inv = if scale > 0.0 { 1.0 / scale } else { 0.0 };
        for (e, &v) in f.iter().enumerate() {
            let q = (v * inv).round().clamp(-127.0, 127.0);
            out[b * 32 + e] = (scale * q) as f64;
        }
    }
    out
}

#[test]
fn hardware_q8_kernels_match_cpu_reference_opt_in() {
    if !on() {
        return;
    }
    let _gpu = super::tests::GPU_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // W is [n,k] with odd n; x is [m,k]; offsets are nonzero everywhere.
    let (m, kk, n) = (3usize, 96usize, 37usize);
    let mut w = rnd(n * kk, 71);
    for v in w[32..64].iter_mut() {
        *v = 0.0; // an all-zero block must give scale 0, not NaN
    }
    w[100] = 9.5; // one large outlier in a block
    let x = rnd(m * kk, 72);
    let words = n * (kk / 32) * 9;
    let (hw, hq) = (up(&[vec![0.0; 5], w.clone()].concat()), zeros(7 + words));
    k(
        block_ops::Q8_QUANTIZE,
        &[hw, hq],
        &[5.0, 7.0, n as f64, kk as f64],
    );
    let wq = q8_ref(&w);
    // matmul against the dequantized reference, accumulated in f64
    let hx = up(&[vec![0.0; 3], x.clone()].concat());
    let hy = zeros(2 + m * n);
    k(
        block_ops::Q8_MATMUL,
        &[hx, hq, hy],
        &[3.0, 7.0, 2.0, m as f64, kk as f64, n as f64],
    );
    let xf = f32s(&x);
    let mut want = vec![0.0; m * n];
    for i in 0..m {
        for j in 0..n {
            want[i * n + j] = dot(&xf[i * kk..(i + 1) * kk], &wq[j * kk..(j + 1) * kk]);
        }
    }
    let got = device_tensor_read(hy, 2, m * n).unwrap();
    close(
        &got.iter().map(|&v| v as f64).collect::<Vec<_>>(),
        &want,
        2e-5,
        "q8 matmul",
    );
    // Both matmul kernels: the matrix-vector one (rows ≤ Q8_MV_ROWS, with a
    // partial last group of 8 outputs and more than 8 blocks per row) and the
    // one-output-per-workgroup one.
    for &(mm, k2, n2) in &[
        (1usize, 320usize, 37usize),
        (16, 64, 9),
        (17, 64, 9),
        (20, 96, 37),
    ] {
        let w2 = rnd(n2 * k2, 80 + mm as u64);
        let x2 = rnd(mm * k2, 90 + mm as u64);
        let w2_words = n2 * (k2 / 32) * 9;
        let (hw2, hq2) = (up(&w2), zeros(w2_words));
        k(
            block_ops::Q8_QUANTIZE,
            &[hw2, hq2],
            &[0.0, 0.0, n2 as f64, k2 as f64],
        );
        let wq2 = q8_ref(&w2);
        let hx2 = up(&[vec![0.0; 5], x2.clone()].concat());
        let hy2 = up(&vec![-7.0; 1 + mm * n2 + 1]);
        k(
            block_ops::Q8_MATMUL,
            &[hx2, hq2, hy2],
            &[5.0, 0.0, 1.0, mm as f64, k2 as f64, n2 as f64],
        );
        let xf2 = f32s(&x2);
        let mut want2 = vec![-7.0; 1 + mm * n2 + 1];
        for i in 0..mm {
            for j in 0..n2 {
                want2[1 + i * n2 + j] = dot(&xf2[i * k2..(i + 1) * k2], &wq2[j * k2..(j + 1) * k2]);
            }
        }
        // The values around y's range stay untouched.
        close(
            &down(hy2, 1 + mm * n2 + 1),
            &want2,
            2e-5,
            &format!("q8 matmul m={mm}"),
        );
        release(&[hw2, hq2, hx2, hy2]);
    }
    // the quantization error itself stays within half a step per weight
    let mut worst = 0.0f64;
    for (b, chunk) in w.chunks(32).enumerate() {
        let amax = chunk.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
        for (e, &v) in chunk.iter().enumerate() {
            let err = (wq[b * 32 + e] - v).abs();
            assert!(err <= amax / 127.0 * 0.5 + 1e-6, "q8 step error at {b}/{e}");
            worst = worst.max(err);
        }
    }
    println!("q8 worst absolute weight error {worst:.2e}");
    // gather rows (including the zero block) from the Q8 table; an invalid id
    // gives NaN as in op 11, which a device read refuses, so it is not read here
    let ids = [36.0, 0.0, 1.0, 36.0];
    let hi = up(&[vec![0.0; 1], ids.to_vec()].concat());
    let hg = zeros(4 + ids.len() * kk);
    k(
        block_ops::Q8_GATHER,
        &[hq, hi, hg],
        &[7.0, 1.0, 4.0, ids.len() as f64, kk as f64, n as f64],
    );
    let g = device_tensor_read(hg, 4, ids.len() * kk).unwrap();
    for (r, &id) in ids.iter().enumerate() {
        for e in 0..kk {
            let v = g[r * kk + e] as f64;
            assert_eq!(
                v,
                wq[id as usize * kk + e] as f32 as f64,
                "q8 gather {r}/{e}"
            );
        }
    }
    // bad calls are refused
    let code = |r: RuntimeResult<()>| r.unwrap_err().code;
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::Q8_QUANTIZE,
            &[hw, hq],
            &[0.0, 0.0, 2.0, 33.0]
        )),
        ErrorCode::InvalidArgument,
        "k not a multiple of 32"
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::Q8_QUANTIZE,
            &[hw, hq],
            &[0.0, 8.0, n as f64, kk as f64]
        )),
        ErrorCode::OutOfBounds,
        "destination too short"
    );
    assert_eq!(
        code(device_tensor_kernel(
            block_ops::Q8_MATMUL,
            &[hx, hq, hy],
            &[3.0, 7.0, 2.0, m as f64, kk as f64, (n + 1) as f64]
        )),
        ErrorCode::OutOfBounds,
        "more rows than the Q8 tensor holds"
    );
    release(&[hw, hq, hx, hy, hi, hg]);
}
