//! Dense reference operations for decoder training.
use super::*;

impl AutogradTape {
    pub fn mean_last(&mut self, a: NodeId) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let mut shape = x.shape.clone();
        let width = shape.pop().ok_or_else(|| invalid("empty shape"))?;
        shape.push(1);
        let data = x
            .data()
            .chunks_exact(width)
            .map(|row| row.iter().sum::<f64>() / width as f64)
            .collect();
        let y = Tensor::new(shape, data)?;
        Ok(self.push(y, TapeOp::MeanLast(a), self.nodes[a].requires_grad))
    }

    /// Normalize the final axis. Apply affine weights with mul and add.
    pub fn normalize_last(&mut self, a: NodeId, center: bool, eps: f64) -> RuntimeResult<NodeId> {
        if !eps.is_finite() || eps <= 0.0 {
            return Err(invalid("expected positive epsilon"));
        }
        let x = if center {
            let mean = self.mean_last(a)?;
            self.sub(a, mean)?
        } else {
            a
        };
        let square = self.mul(x, x)?;
        let moment = self.mean_last(square)?;
        let epsilon = self.variable(Tensor::new(vec![1], vec![eps])?, false);
        let variance = self.add(moment, epsilon)?;
        let inv = self.pointwise(variance, Pointwise::Rsqrt)?;
        self.mul(x, inv)
    }

    /// Equal query/key sequence lengths. Leading batch axes may broadcast.
    pub fn causal_attention(&mut self, q: NodeId, k: NodeId, v: NodeId) -> RuntimeResult<NodeId> {
        let x = self.value(q)?;
        if x.rank() < 2 {
            return Err(invalid("expected query matrix"));
        }
        let seq = x.shape[x.rank() - 2];
        let width = x.shape[x.rank() - 1];
        for id in [k, v] {
            let y = self.value(id)?;
            if y.rank() < 2 || y.shape[y.rank() - 2] != seq {
                return Err(invalid("sequence lengths must match"));
            }
        }
        let kt = self.transpose_last(k)?;
        let scores = self.matmul(q, kt)?;
        let scaled = self.scale(scores, 1.0 / (width as f64).sqrt())?;
        let mut p = self.value(scaled)?.clone();
        for (i, row) in p.data.chunks_exact_mut(seq).enumerate() {
            let (visible, masked) = row.split_at_mut(i % seq + 1);
            masked.fill(0.0);
            let max = visible.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let mut sum = 0.0;
            for value in visible.iter_mut() {
                *value = (*value - max).exp();
                sum += *value;
            }
            for value in visible {
                *value /= sum;
            }
        }
        // Zero masked probabilities also give exactly zero masked gradients.
        let op = TapeOp::Norm(scaled, -1, false);
        let probs = self.push(p, op, self.nodes[scaled].requires_grad);
        self.matmul(probs, v)
    }

    /// Integer IDs are a constant tensor. Duplicate IDs add gradients.
    pub fn embedding(&mut self, table: NodeId, ids: NodeId) -> RuntimeResult<NodeId> {
        let w = self.value(table)?;
        let indices = self.value(ids)?;
        if w.rank() != 2 || self.nodes[ids].requires_grad {
            return Err(invalid("expected matrix and constant token IDs"));
        }
        let width = w.shape[1];
        let mut shape = indices.shape.clone();
        shape.push(width);
        let mut data = Vec::new();
        data.try_reserve_exact(checked_element_count(&shape)?)
            .map_err(|_| invalid("embedding allocation failed"))?;
        for &id in indices.data() {
            if id.fract() != 0.0 || id < 0.0 || id >= w.shape[0] as f64 {
                return Err(invalid("token ID outside vocabulary"));
            }
            let start = id as usize * width;
            data.extend_from_slice(&w.data[start..start + width]);
        }
        let y = Tensor::new(shape, data)?;
        let op = TapeOp::Embedding(table, ids);
        Ok(self.push(y, op, self.nodes[table].requires_grad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_ids_accumulate_and_future_tokens_are_hidden() -> RuntimeResult<()> {
        let mut t = AutogradTape::default();
        let table = Tensor::new(vec![3, 1], vec![3., 6., 12.])?;
        let w = t.variable(table, true);
        let ids = t.variable(Tensor::new(vec![3], vec![0., 1., 1.])?, false);
        let v = t.embedding(w, ids)?;
        let q = t.variable(Tensor::zeros(vec![3, 1])?, false);
        let h = t.causal_attention(q, q, v)?;
        assert_eq!(t.value(h)?.data(), &[3., 4.5, 5.]);
        let loss = t.mean(h)?;
        t.backward(loss)?;
        let g = t.gradient(w)?.unwrap().data();
        assert!((g[0] - 11.0 / 18.0).abs() < 1e-12);
        assert!((g[1] - 7.0 / 18.0).abs() < 1e-12);
        assert_eq!(g[2], 0.0);
        Ok(())
    }

    #[test]
    fn decoder_gradient_matches_central_difference() -> RuntimeResult<()> {
        fn run(x: f64, center: bool) -> RuntimeResult<(f64, f64)> {
            let mut t = AutogradTape::default();
            let data = Tensor::new(vec![1, 2, 3], vec![1., x, 2., 2., 1., 0.])?;
            let a = t.variable(data, true);
            let h = t.normalize_last(a, center, 1e-5)?;
            let y = t.causal_attention(h, h, h)?;
            let loss = t.cross_entropy(y, &[-100, 0], -100)?;
            t.backward(loss)?;
            let grad = t.gradient(a)?.unwrap().data()[1];
            Ok((t.value(loss)?.data()[0], grad))
        }
        for center in [true, false] {
            let (_, g) = run(0.5, center)?;
            let diff = run(0.50001, center)?.0 - run(0.49999, center)?.0;
            assert!((g - diff / 2e-5).abs() < 1e-8);
        }
        Ok(())
    }
}
