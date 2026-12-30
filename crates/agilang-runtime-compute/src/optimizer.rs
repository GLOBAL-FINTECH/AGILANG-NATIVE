//! CPU optimizer helpers for supervised training.
use super::*;

/// Returns the global L2 norm before clipping. A rejected input leaves all
/// gradients untouched. Pass all parameter gradients together for global clipping.
pub fn clip_grad_norm(grads: &mut [&mut [f64]], max_norm: f64) -> RuntimeResult<f64> {
    if !max_norm.is_finite() || max_norm < 0.0 {
        return Err(invalid("invalid maximum gradient norm"));
    }
    let mut norm = 0.0_f64;
    for g in grads.iter() {
        for &v in g.iter() {
            norm = norm.hypot(v);
        }
    }
    if !norm.is_finite() {
        return Err(invalid("non-finite gradient norm"));
    }
    let factor = (max_norm / (norm + 1e-6)).min(1.0);
    for g in grads {
        for v in g.iter_mut() {
            *v *= factor;
        }
    }
    Ok(norm)
}

impl AdamState {
    /// Decoupled weight decay. Validate the complete step before publishing
    /// any parameters or moments. No additional parameter-sized buffers.
    pub fn update_adamw(
        &mut self,
        parameters: &mut [f64],
        gradients: &[f64],
        learning_rate: f64,
        weight_decay: f64,
    ) -> RuntimeResult<()> {
        let len = parameters.len();
        if gradients.len() != len || self.first.len() != len || self.second.len() != len {
            return Err(invalid("Adam parameter shape mismatch"));
        }
        if !learning_rate.is_finite()
            || learning_rate <= 0.0
            || !weight_decay.is_finite()
            || weight_decay < 0.0
            || !(0.0..1.0).contains(&self.beta1)
            || !(0.0..1.0).contains(&self.beta2)
            || !self.epsilon.is_finite()
            || self.epsilon <= 0.0
        {
            return Err(invalid("invalid Adam hyperparameters"));
        }
        let step = self
            .step
            .checked_add(1)
            .ok_or_else(|| invalid("Adam step overflow"))?;
        let (b1, b2, eps) = (self.beta1, self.beta2, self.epsilon);
        let c1 = 1.0 - b1.powf(step as f64);
        let c2 = 1.0 - b2.powf(step as f64);
        let decay = 1.0 - learning_rate * weight_decay;
        let next = |p: f64, g: f64, m: f64, v: f64| {
            let first = b1 * m + (1.0 - b1) * g;
            let second = b2 * v + (1.0 - b2) * g * g;
            let delta = learning_rate * (first / c1) / ((second / c2).sqrt() + eps);
            (p * decay - delta, first, second)
        };
        for (i, &p) in parameters.iter().enumerate() {
            let (w, m, v) = next(p, gradients[i], self.first[i], self.second[i]);
            if !w.is_finite() || !m.is_finite() || !v.is_finite() || self.second[i] < 0.0 {
                return Err(invalid("invalid Adam state or update"));
            }
        }
        for (i, p) in parameters.iter_mut().enumerate() {
            let updated = next(*p, gradients[i], self.first[i], self.second[i]);
            (*p, self.first[i], self.second[i]) = updated;
        }
        self.step = step;
        Ok(())
    }
}
