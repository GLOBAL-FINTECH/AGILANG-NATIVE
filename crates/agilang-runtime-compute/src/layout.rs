//! Row-major materialized layout operations and grouped-query attention.
use super::*;

fn axis(dim: isize, rank: usize) -> RuntimeResult<usize> {
    let n = rank as isize;
    if dim < -n || dim >= n {
        return Err(invalid("layout axis outside rank"));
    }
    Ok(dim.rem_euclid(n) as usize)
}

fn storage(shape: &[usize]) -> RuntimeResult<Vec<f64>> {
    let mut data = Vec::new();
    data.try_reserve_exact(checked_element_count(shape)?)
        .map_err(|_| invalid("layout allocation failed"))?;
    Ok(data)
}

impl Tensor {
    pub fn permute(&self, order: &[usize]) -> RuntimeResult<Self> {
        let rank = self.rank();
        if order.len() != rank {
            return Err(invalid("permutation must include every axis"));
        }
        let mut seen = vec![false; rank];
        let mut shape = Vec::with_capacity(rank);
        for &i in order {
            if i >= rank || seen[i] {
                return Err(invalid("invalid or repeated permutation axis"));
            }
            seen[i] = true;
            shape.push(self.shape[i]);
        }
        let mut stride = vec![1; rank];
        for i in (1..rank).rev() {
            stride[i - 1] = stride[i] * self.shape[i];
        }
        let mut data = storage(&shape)?;
        for mut index in 0..self.len() {
            let mut offset = 0;
            for &i in order.iter().rev() {
                offset += index % self.shape[i] * stride[i];
                index /= self.shape[i];
            }
            data.push(self.data[offset]);
        }
        Self::new(shape, data)
    }

    pub fn narrow(&self, dim: usize, start: usize, len: usize) -> RuntimeResult<Self> {
        if dim >= self.rank()
            || len == 0
            || start >= self.shape[dim]
            || len > self.shape[dim] - start
        {
            return Err(invalid("slice out of bounds"));
        }
        let mut shape = self.shape.clone();
        shape[dim] = len;
        let mut data = storage(&shape)?;
        let step = self.shape[dim + 1..].iter().product::<usize>();
        for block in self.data.chunks_exact(step * self.shape[dim]) {
            data.extend_from_slice(&block[start * step..(start + len) * step]);
        }
        Self::new(shape, data)
    }

    pub(super) fn narrow_grad(&self, g: &Self, dim: usize, start: usize) -> RuntimeResult<Self> {
        let mut dx = Self::zeros(self.shape.clone())?;
        let step = self.shape[dim + 1..].iter().product::<usize>();
        let n = step * g.shape[dim];
        let blocks = dx.data.chunks_exact_mut(step * self.shape[dim]);
        for (dst, src) in blocks.zip(g.data.chunks_exact(n)) {
            dst[start * step..start * step + n].copy_from_slice(src);
        }
        Ok(dx)
    }

    pub fn repeat_interleave(&self, dim: usize, copies: usize) -> RuntimeResult<Self> {
        if dim >= self.rank() || copies == 0 {
            return Err(invalid("expected valid axis and positive repeats"));
        }
        let mut shape = self.shape.clone();
        shape[dim] = shape[dim]
            .checked_mul(copies)
            .ok_or_else(|| invalid("repeat dimension overflow"))?;
        let mut data = storage(&shape)?;
        let step = self.shape[dim + 1..].iter().product::<usize>();
        for row in self.data.chunks_exact(step) {
            for _ in 0..copies {
                data.extend_from_slice(row);
            }
        }
        Self::new(shape, data)
    }

    pub(super) fn interleave_grad(
        &self,
        g: &Self,
        dim: usize,
        copies: usize,
    ) -> RuntimeResult<Self> {
        let step = self.shape[dim + 1..].iter().product::<usize>();
        let mut dx = Self::zeros(self.shape.clone())?;
        let rows = dx.data.chunks_exact_mut(step);
        for (dst, block) in rows.zip(g.data.chunks_exact(step * copies)) {
            for row in block.chunks_exact(step) {
                for (d, v) in dst.iter_mut().zip(row) {
                    *d += v;
                }
            }
        }
        Self::new(dx.shape, dx.data)
    }

    pub fn cat(&self, b: &Self, dim: usize) -> RuntimeResult<Self> {
        if dim >= self.rank() || self.rank() != b.rank() {
            return Err(invalid("concatenation rank mismatch"));
        }
        let mut shape = self.shape.clone();
        for (i, (&x, &y)) in self.shape.iter().zip(&b.shape).enumerate() {
            if i != dim && x != y {
                return Err(invalid("concatenation dimensions differ"));
            }
        }
        shape[dim] = shape[dim]
            .checked_add(b.shape[dim])
            .ok_or_else(|| invalid("concatenation overflow"))?;
        let mut data = storage(&shape)?;
        let step = self.shape[dim + 1..].iter().product::<usize>();
        let lhs = self.data.chunks_exact(step * self.shape[dim]);
        let rhs = b.data.chunks_exact(step * b.shape[dim]);
        for (x, y) in lhs.zip(rhs) {
            data.extend_from_slice(x);
            data.extend_from_slice(y);
        }
        Self::new(shape, data)
    }
}

impl AutogradTape {
    fn layout_node(&mut self, a: NodeId, v: Tensor, op: TapeOp) -> NodeId {
        self.push(v, op, self.nodes[a].requires_grad)
    }

    pub fn reshape(&mut self, a: NodeId, shape: Vec<usize>) -> RuntimeResult<NodeId> {
        let v = self.value(a)?.reshape(shape)?;
        Ok(self.layout_node(a, v, TapeOp::Reshape(a)))
    }

    pub fn unsqueeze(&mut self, a: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        let mut shape = self.value(a)?.shape.clone();
        shape.insert(axis(dim, shape.len() + 1)?, 1);
        self.reshape(a, shape)
    }

    pub fn squeeze(&mut self, a: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        let mut shape = self.value(a)?.shape.clone();
        let i = axis(dim, shape.len())?;
        if shape[i] == 1 && shape.len() > 1 {
            shape.remove(i);
        }
        self.reshape(a, shape)
    }

    pub fn permute(&mut self, a: NodeId, dims: &[isize]) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let indices = dims.iter().map(|&i| axis(i, x.rank()));
        let order = indices.collect::<RuntimeResult<Vec<_>>>()?;
        let v = x.permute(&order)?;
        let data = order.iter().map(|&i| i as f64).collect();
        let meta = self.variable(Tensor::new(vec![order.len()], data)?, false);
        Ok(self.layout_node(a, v, TapeOp::Permute(a, meta)))
    }

    pub fn narrow(
        &mut self,
        a: NodeId,
        dim: isize,
        start: usize,
        len: usize,
    ) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let i = axis(dim, x.rank())?;
        let v = x.narrow(i, start, len)?;
        Ok(self.layout_node(a, v, TapeOp::Narrow(a, i, start)))
    }

    pub fn repeat_interleave(
        &mut self,
        a: NodeId,
        dim: isize,
        copies: usize,
    ) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let i = axis(dim, x.rank())?;
        let v = x.repeat_interleave(i, copies)?;
        Ok(self.layout_node(a, v, TapeOp::Interleave(a, i, copies)))
    }

    pub fn cat(&mut self, a: NodeId, b: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let i = axis(dim, x.rank())?;
        let v = x.cat(self.value(b)?, i)?;
        let grad = self.nodes[a].requires_grad || self.nodes[b].requires_grad;
        Ok(self.push(v, TapeOp::Cat(a, b, i), grad))
    }

    pub fn stack(&mut self, a: NodeId, b: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        self.value(a)?.same_shape(self.value(b)?)?;
        let x = self.unsqueeze(a, dim)?;
        let y = self.unsqueeze(b, dim)?;
        self.cat(x, y, dim)
    }

    pub fn expand(&mut self, a: NodeId, shape: Vec<usize>) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        if shape.len() < x.rank() {
            return Err(invalid("cannot expand to fewer axes"));
        }
        for (&src, &dst) in x.shape.iter().rev().zip(shape.iter().rev()) {
            if src != 1 && src != dst {
                return Err(invalid("can only expand singleton axes"));
            }
        }
        let mut data = storage(&shape)?;
        data.resize(checked_element_count(&shape)?, 0.);
        let v = x.add(&Tensor::new(shape, data)?)?;
        Ok(self.layout_node(a, v, TapeOp::Expand(a)))
    }

    /// Causal self-attention on [batch, heads, sequence, width].
    pub fn grouped_attention(&mut self, q: NodeId, k: NodeId, v: NodeId) -> RuntimeResult<NodeId> {
        let (x, y, z) = (self.value(q)?, self.value(k)?, self.value(v)?);
        if x.rank() != 4 || y.rank() != 4 || z.rank() != 4 {
            return Err(invalid("grouped attention requires rank four"));
        }
        let (qh, kh) = (x.shape[1], y.shape[1]);
        if x.shape[0] != y.shape[0]
            || y.shape[..3] != z.shape[..3]
            || x.shape[2..] != y.shape[2..]
            || qh.checked_rem(kh) != Some(0)
        {
            return Err(invalid("incompatible grouped attention shapes"));
        }
        if qh == kh {
            return self.causal_attention(q, k, v);
        }
        let keys = self.repeat_interleave(k, 1, qh / kh)?;
        let values = self.repeat_interleave(v, 1, qh / kh)?;
        self.causal_attention(q, keys, values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rearrange_slice_and_join_gradients() -> RuntimeResult<()> {
        let mut t = AutogradTape::default();
        let x = Tensor::new(vec![2, 3], vec![1., 2., 3., 4., 5., 6.])?;
        let a = t.variable(x, true);
        let b = t.permute(a, &[-1, 0])?;
        assert_eq!(t.value(b)?.data(), &[1., 4., 2., 5., 3., 6.]);
        let c = t.narrow(b, 0, 1, 2)?;
        let d = t.stack(c, c, -1)?;
        let e = t.cat(d, d, 1)?;
        assert_eq!(t.value(e)?.shape(), &[2, 4, 2]);
        let loss = t.mean(e)?;
        t.backward(loss)?;
        let g = t.gradient(a)?.unwrap();
        assert_eq!(g.data(), &[0., 0.25, 0.25, 0., 0.25, 0.25]);
        assert!(t.narrow(a, 0, usize::MAX, 1).is_err());
        assert!(t.permute(a, &[0, 0]).is_err());
        assert!(t.stack(a, b, 0).is_err());
        assert!(t.repeat_interleave(a, 0, usize::MAX).is_err());
        Ok(())
    }

    #[test]
    fn expand_reduces_all_broadcast_axes() -> RuntimeResult<()> {
        let mut t = AutogradTape::default();
        let a = t.variable(Tensor::ones(vec![2])?, true);
        let b = t.unsqueeze(a, 0)?;
        let c = t.expand(b, vec![2, 4, 2])?;
        let d = t.reshape(c, vec![1, 16])?;
        let e = t.squeeze(d, 0)?;
        assert_eq!(t.value(e)?.shape(), &[16]);
        let loss = t.mean(e)?;
        t.backward(loss)?;
        assert_eq!(t.gradient(a)?.unwrap().data(), &[0.5, 0.5]);
        assert!(t.expand(a, vec![3]).is_err());
        Ok(())
    }

    #[test]
    fn grouped_heads_preserve_order_and_sum_shared_gradients() -> RuntimeResult<()> {
        let mut t = AutogradTape::default();
        let q = t.variable(Tensor::zeros(vec![1, 8, 2, 64])?, true);
        let k = t.variable(Tensor::zeros(vec![1, 4, 2, 64])?, true);
        let data = vec![1., 3., 4., 8., 7., 9., 2., 8.];
        let v = t.variable(Tensor::new(vec![1, 4, 2, 1], data)?, true);
        let y = t.grouped_attention(q, k, v)?;
        let expected = [
            1., 2., 1., 2., 4., 6., 4., 6., 7., 8., 7., 8., 2., 5., 2., 5.,
        ];
        assert_eq!(t.value(y)?.data(), expected);
        let loss = t.mean(y)?;
        t.backward(loss)?;
        for pair in t.gradient(v)?.unwrap().data().chunks_exact(2) {
            assert_eq!(pair, &[0.1875, 0.0625]);
        }
        let bad = t.variable(Tensor::zeros(vec![1, 7, 2, 64])?, false);
        assert!(t.grouped_attention(bad, k, v).is_err());
        Ok(())
    }

    #[test]
    fn grouped_attention_gradients_match_central_difference() -> RuntimeResult<()> {
        fn run(data: &[f64]) -> RuntimeResult<(f64, Vec<f64>)> {
            let mut t = AutogradTape::default();
            let mut node = |heads, values: &[f64]| {
                let x = Tensor::new(vec![1, heads, 3, 2], values.to_vec())?;
                Ok::<_, AgilangError>(t.variable(x, true))
            };
            let q = node(8, &data[..48])?;
            let k = node(4, &data[48..72])?;
            let v = node(4, &data[72..])?;
            let y = t.grouped_attention(q, k, v)?;
            let square = t.mul(y, y)?;
            let loss = t.mean(square)?;
            t.backward(loss)?;
            let mut grad = Vec::new();
            for id in [q, k, v] {
                grad.extend_from_slice(t.gradient(id)?.unwrap().data());
            }
            Ok((t.value(loss)?.data()[0], grad))
        }

        let mut x: Vec<f64> = (0..96).map(|i| (i as f64 * 0.71).sin()).collect();
        let (_, g) = run(&x)?;
        for i in 0..x.len() {
            let original = x[i];
            x[i] = original + 1e-5;
            let hi = run(&x)?.0;
            x[i] = original - 1e-5;
            let lo = run(&x)?.0;
            x[i] = original;
            let reference = (hi - lo) / 2e-5;
            assert!((g[i] - reference).abs() < 1e-8, "gradient {i}");
        }
        Ok(())
    }
}
