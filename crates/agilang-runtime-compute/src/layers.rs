use super::*;

impl AutogradTape {
    pub fn sub(&mut self, a: NodeId, b: NodeId) -> RuntimeResult<NodeId> {
        let neg = self.scale(b, -1.0)?;
        self.add(a, neg)
    }

    pub fn scale(&mut self, a: NodeId, factor: f64) -> RuntimeResult<NodeId> {
        let scalar = self.variable(Tensor::new(vec![1], vec![factor])?, false);
        self.mul(a, scalar)
    }

    pub fn linear(&mut self, x: NodeId, weight: NodeId, bias: NodeId) -> RuntimeResult<NodeId> {
        let w = self.transpose_last(weight)?;
        let y = self.matmul(x, w)?;
        self.add(y, bias)
    }

    pub fn transpose_last(&mut self, a: NodeId) -> RuntimeResult<NodeId> {
        let v = self.value(a)?.transpose_last()?;
        Ok(self.push(v, TapeOp::Transpose(a), self.nodes[a].requires_grad))
    }

    /// Differentiable pointwise functions. Store the local derivative on
    /// the tape as a constant so the backward pass needs no recomputation.
    pub fn pointwise(&mut self, a: NodeId, op: Pointwise) -> RuntimeResult<NodeId> {
        let x = self.value(a)?;
        let mut values = Vec::with_capacity(x.len());
        let mut slopes = Vec::with_capacity(x.len());
        for &v in x.data() {
            let (y, slope) = op.eval(v);
            values.push(y);
            slopes.push(slope);
        }
        let y = Tensor::new(x.shape.clone(), values)?;
        let dx = Tensor::new(x.shape.clone(), slopes)?;
        let d = self.variable(dx, false);
        Ok(self.push(y, TapeOp::Pointwise(a, d), self.nodes[a].requires_grad))
    }
}

#[derive(Clone, Copy)]
pub enum Pointwise {
    Sigmoid,
    Tanh,
    Silu,
    GeluTanh,
    Exp,
    Log,
    Reciprocal,
    Rsqrt,
}

impl Pointwise {
    fn eval(self, x: f64) -> (f64, f64) {
        match self {
            Self::Sigmoid => {
                let s = 1.0 / (1.0 + (-x).exp());
                (s, s * (1.0 - s))
            }
            Self::Tanh => {
                let t = x.tanh();
                (t, 1.0 - t * t)
            }
            Self::Silu => {
                let s = 1.0 / (1.0 + (-x).exp());
                (x * s, s + x * s * (1.0 - s))
            }
            Self::GeluTanh => {
                let c = (2.0 / std::f64::consts::PI).sqrt();
                let u = 0.044715 * x * x;
                let t = (c * x * (1.0 + u)).tanh();
                let dt = (1.0 - t * t) * c * (1.0 + 3.0 * u);
                (0.5 * x * (1.0 + t), 0.5 * (1.0 + t + x * dt))
            }
            Self::Exp => (x.exp(), x.exp()),
            Self::Log => (x.ln(), x.recip()),
            Self::Reciprocal => (x.recip(), -x.recip().powi(2)),
            Self::Rsqrt => {
                let y = x.sqrt().recip();
                (y, -0.5 * y.powi(3))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointwise_gradients_match_finite_differences() -> RuntimeResult<()> {
        use Pointwise::*;
        for op in [Sigmoid, Tanh, Silu, GeluTanh, Exp, Log, Reciprocal, Rsqrt] {
            let mut tape = AutogradTape::default();
            let a = tape.variable(Tensor::new(vec![1], vec![0.75])?, true);
            let y = tape.pointwise(a, op)?;
            tape.backward(y)?;
            let g = tape.gradient(a)?.unwrap().data()[0];
            let reference = (op.eval(0.750001).0 - op.eval(0.749999).0) / 2e-6;
            assert!((g - reference).abs() < 1e-8);
        }
        Ok(())
    }
}
