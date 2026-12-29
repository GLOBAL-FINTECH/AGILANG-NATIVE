//! Contiguous, row-major tensor operations for token training.
use super::*;

fn broadcast(a: &[usize], b: &[usize]) -> RuntimeResult<Vec<usize>> {
    let mut out = vec![1; a.len().max(b.len())];
    for shape in [a, b] {
        for (dst, &d) in out.iter_mut().rev().zip(shape.iter().rev()) {
            if *dst != 1 && d != 1 && *dst != d {
                return Err(invalid("incompatible broadcast dimensions"));
            }
            *dst = d.max(*dst);
        }
    }
    Ok(out)
}

// Map a flat output index back to one operand, dropping broadcast axes.
fn project(mut i: usize, output: &[usize], input: &[usize]) -> usize {
    let mut stride = 1;
    let mut offset = 0;
    for (&o, &d) in output.iter().rev().zip(input.iter().rev()) {
        if d != 1 {
            offset += (i % o) * stride;
        }
        stride *= d;
        i /= o;
    }
    offset
}

fn buffer(shape: &[usize]) -> RuntimeResult<Vec<f64>> {
    let len = checked_element_count(shape)?;
    let mut data = Vec::new();
    data.try_reserve_exact(len)
        .map_err(|_| invalid("tensor allocation failed"))?;
    data.resize(len, 0.0);
    Ok(data)
}

impl Tensor {
    pub(super) fn binary(&self, b: &Self, f: fn(f64, f64) -> f64) -> RuntimeResult<Self> {
        let shape = broadcast(&self.shape, &b.shape)?;
        let mut data = buffer(&shape)?;
        if self.shape == b.shape {
            for ((v, &x), &y) in data.iter_mut().zip(&self.data).zip(&b.data) {
                *v = f(x, y);
            }
        } else {
            for (i, v) in data.iter_mut().enumerate() {
                let x = self.data[project(i, &shape, &self.shape)];
                let y = b.data[project(i, &shape, &b.shape)];
                *v = f(x, y);
            }
        }
        Self::new(shape, data)
    }

    pub(super) fn reduce_to(self, shape: &[usize]) -> RuntimeResult<Self> {
        if self.shape == shape {
            return Ok(self);
        }
        if broadcast(shape, &self.shape)? != self.shape {
            return Err(invalid("cannot reduce gradient to requested shape"));
        }
        let mut out = buffer(shape)?;
        for (i, v) in self.data.iter().enumerate() {
            out[project(i, &self.shape, shape)] += v;
        }
        Self::new(shape.to_vec(), out)
    }

    /// Transpose the last two axes independently for every matrix.
    pub fn transpose_last(&self) -> RuntimeResult<Self> {
        if self.rank() < 2 {
            return Err(invalid("matrix transpose requires rank >= 2"));
        }
        let r = self.rank();
        let (m, n) = (self.shape[r - 2], self.shape[r - 1]);
        let mut shape = self.shape.clone();
        shape.swap(r - 2, r - 1);
        let mut out = buffer(&shape)?;
        for (x, y) in self.data.chunks(m * n).zip(out.chunks_mut(m * n)) {
            for i in 0..m {
                for j in 0..n {
                    y[j * m + i] = x[i * n + j];
                }
            }
        }
        Self::new(shape, out)
    }

    fn matrix_shape(&self, left: bool) -> Vec<usize> {
        match (self.shape.as_slice(), left) {
            ([k], true) => vec![1, *k],
            ([k], false) => vec![*k, 1],
            _ => self.shape.clone(),
        }
    }

    /// Broadcast leading axes. Vector dot products use the native scalar shape [1].
    pub fn matmul(&self, rhs: &Self) -> RuntimeResult<Self> {
        let a = self.matrix_shape(true);
        let b = rhs.matrix_shape(false);
        let (p, q) = (a.len() - 2, b.len() - 2);
        let (m, k, n) = (a[p], a[p + 1], b[q + 1]);
        if k != b[q] {
            return Err(invalid("matmul inner dimensions do not match"));
        }
        let batch = broadcast(&a[..p], &b[..q])?;
        let mut shape = batch.clone();
        shape.extend([m, n]);
        let mut data = buffer(&shape)?;
        for (h, out) in data.chunks_mut(m * n).enumerate() {
            let x = project(h, &batch, &a[..p]) * m * k;
            let y = project(h, &batch, &b[..q]) * k * n;
            for i in 0..m {
                for t in 0..k {
                    let v = self.data[x + i * k + t];
                    for j in 0..n {
                        out[i * n + j] += v * rhs.data[y + t * n + j];
                    }
                }
            }
        }
        if rhs.rank() == 1 {
            shape.pop();
        }
        if self.rank() == 1 && shape.len() > 1 {
            shape.remove(batch.len());
        }
        Self::new(shape, data)
    }

    pub(super) fn matmul_grad(&self, b: &Self, g: &Self) -> RuntimeResult<(Self, Self)> {
        let x = self.reshape(self.matrix_shape(true))?;
        let y = b.reshape(b.matrix_shape(false))?;
        let mut shape = broadcast(&x.shape[..x.rank() - 2], &y.shape[..y.rank() - 2])?;
        shape.extend([x.shape[x.rank() - 2], y.shape[y.rank() - 1]]);
        let grad = g.reshape(shape)?;
        let dx = grad.matmul(&y.transpose_last()?)?.reduce_to(&x.shape)?;
        let dy = x.transpose_last()?.matmul(&grad)?.reduce_to(&y.shape)?;
        Ok((
            dx.reshape(self.shape.clone())?,
            dy.reshape(b.shape.clone())?,
        ))
    }
}
