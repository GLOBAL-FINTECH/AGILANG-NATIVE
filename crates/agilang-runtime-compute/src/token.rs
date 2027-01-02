//! Normalisation and masked language-model loss.
use super::*;

impl Tensor {
    fn axis(&self, dim: isize) -> RuntimeResult<(usize, usize)> {
        let rank = self.rank() as isize;
        if dim < -rank || dim >= rank {
            return Err(invalid("axis out of range"));
        }
        let i = dim.rem_euclid(rank) as usize;
        Ok((self.shape[i], self.shape[i + 1..].iter().product()))
    }

    pub fn log_softmax_dim(&self, dim: isize) -> RuntimeResult<Self> {
        let (width, step) = self.axis(dim)?;
        let mut out = self.clone();
        for block in out.data.chunks_mut(width * step) {
            for start in 0..step {
                let row = &mut block[start..];
                let it = row.iter().step_by(step).copied();
                let peak = it.clone().fold(f64::NEG_INFINITY, f64::max);
                let z = it.map(|v| (v - peak).exp()).sum::<f64>().ln();
                for v in row.iter_mut().step_by(step) {
                    *v = *v - peak - z;
                }
            }
        }
        Self::new(out.shape, out.data)
    }

    pub fn softmax_dim(&self, dim: isize) -> RuntimeResult<Self> {
        let mut out = self.log_softmax_dim(dim)?;
        for v in &mut out.data {
            *v = v.exp();
        }
        Ok(out)
    }

    pub(super) fn norm_grad(&self, g: &Self, dim: isize, log: bool) -> RuntimeResult<Self> {
        let (width, step) = self.axis(dim)?;
        let mut out = g.clone();
        for base in (0..self.len()).step_by(width * step) {
            for j in 0..step {
                let indices = (base + j..base + width * step).step_by(step);
                let mut sum = 0.0;
                for i in indices.clone() {
                    let factor = if log { 1.0 } else { self.data[i] };
                    sum += g.data[i] * factor;
                }
                for i in indices {
                    out.data[i] = if log {
                        g.data[i] - self.data[i].exp() * sum
                    } else {
                        self.data[i] * (g.data[i] - sum)
                    };
                }
            }
        }
        Self::new(out.shape, out.data)
    }

    /// Last axis is classes. Each preceding position has one integer target.
    /// Reject empty supervision rather than updating weights with a NaN.
    pub fn token_loss(&self, labels: &[i64], ignore: i64) -> RuntimeResult<(f64, Self)> {
        let n = self.shape[self.rank() - 1];
        let count = labels.iter().filter(|&&t| t != ignore).count();
        if count == 0 || labels.len() != self.len() / n {
            return Err(invalid("empty or mismatched supervision"));
        }
        let mut grad = self.log_softmax_dim(-1)?;
        let mut loss = 0.0;
        for (row, &t) in grad.data.chunks_mut(n).zip(labels) {
            if t == ignore {
                row.fill(0.0);
                continue;
            }
            if t < 0 || t as u64 >= n as u64 {
                return Err(invalid("target outside vocabulary"));
            }
            loss -= row[t as usize] / count as f64;
            for (j, v) in row.iter_mut().enumerate() {
                let target = if j == t as usize { 1.0 } else { 0.0 };
                *v = (v.exp() - target) / count as f64;
            }
        }
        Ok((loss, grad))
    }
}

impl AutogradTape {
    pub fn zero_grad(&mut self) {
        for node in &mut self.nodes {
            node.gradient = None;
        }
    }

    pub fn softmax_dim(&mut self, a: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        let v = self.value(a)?.softmax_dim(dim)?;
        Ok(self.push(v, TapeOp::Norm(a, dim, false), self.nodes[a].requires_grad))
    }

    pub fn log_softmax_dim(&mut self, a: NodeId, dim: isize) -> RuntimeResult<NodeId> {
        let v = self.value(a)?.log_softmax_dim(dim)?;
        Ok(self.push(v, TapeOp::Norm(a, dim, true), self.nodes[a].requires_grad))
    }

    pub fn cross_entropy(
        &mut self,
        a: NodeId,
        labels: &[i64],
        ignore: i64,
    ) -> RuntimeResult<NodeId> {
        let (loss, grad) = self.value(a)?.token_loss(labels, ignore)?;
        let scalar = Tensor::new(vec![1], vec![loss])?;
        let derivative = self.variable(grad, false);
        let op = TapeOp::TokenLoss(a, derivative);
        Ok(self.push(scalar, op, self.nodes[a].requires_grad))
    }
}
