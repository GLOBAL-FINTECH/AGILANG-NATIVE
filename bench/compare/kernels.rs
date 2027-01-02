// The kernels of bench/loops/loops.agi in Rust. KERNEL=name runs one.
use std::time::Instant;

fn sum_loop(n: i64) -> i64 {
    let mut s: i64 = 0;
    for i in 0..n {
        s = s.wrapping_add(i.wrapping_mul(3) ^ (i >> 2));
    }
    s
}

fn sieve(n: usize) -> i64 {
    let mut flags = vec![true; n];
    let mut count = 0;
    for i in 2..n {
        if flags[i] {
            count += 1;
            let mut j = i * i;
            while j < n {
                flags[j] = false;
                j += i;
            }
        }
    }
    count
}

fn matmul(n: usize) -> f64 {
    let a: Vec<f64> = (0..n * n).map(|i| (i % 7) as f64 * 0.5).collect();
    let b: Vec<f64> = (0..n * n).map(|i| (i % 5) as f64 * 0.25).collect();
    let mut c = vec![0.0f64; n * n];
    for i in 0..n {
        for k in 0..n {
            let x = a[i * n + k];
            for j in 0..n {
                c[i * n + j] = c[i * n + j] + x * b[k * n + j];
            }
        }
    }
    c.iter().sum()
}

fn fib(n: i64) -> i64 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

fn bytes_loop(n: usize) -> i64 {
    let mut buf = vec![0u8; n];
    for (i, b) in buf.iter_mut().enumerate() {
        *b = ((i * 31 + 7) & 255) as u8;
    }
    let mut h: i64 = 5381;
    for &b in &buf {
        h = (h.wrapping_mul(33) + b as i64) & 0xffffffff;
    }
    h
}

fn main() {
    let pick = std::env::var("KERNEL").unwrap_or_else(|_| "all".into());
    let run = |name: &str, f: &dyn Fn() -> i64| {
        if pick == "all" || pick == name {
            let t = Instant::now();
            let r = f();
            println!("{} {} {} ms", name, r, t.elapsed().as_millis());
        }
    };
    run("sum", &|| sum_loop(200_000_000));
    run("sieve", &|| sieve(20_000_000));
    run("matmul", &|| matmul(300) as i64);
    run("fib", &|| fib(32));
    run("bytes", &|| bytes_loop(100_000_000));
}
