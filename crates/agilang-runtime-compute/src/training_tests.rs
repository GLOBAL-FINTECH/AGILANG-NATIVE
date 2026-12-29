use super::*;

fn t(shape: &[usize], values: &[f64]) -> Tensor {
    Tensor::new(shape.to_vec(), values.to_vec()).unwrap()
}

#[test]
fn scalar_matrix_seed_and_repeat_backward() -> RuntimeResult<()> {
    let mut tape = AutogradTape::default();
    let a = tape.variable(t(&[1, 2], &[2., 3.]), true);
    let b = tape.variable(t(&[2, 1], &[4., 5.]), true);
    let c = tape.matmul(a, b)?;
    let d = tape.mul(c, c)?;
    tape.backward(d)?;
    assert_eq!(tape.gradient(a)?.unwrap().data(), &[184., 230.]);
    tape.backward(d)?;
    assert_eq!(tape.gradient(a)?.unwrap().data(), &[368., 460.]);
    tape.zero_grad();
    assert!(tape.gradient(a)?.is_none());
    tape.backward(c)?;
    assert_eq!(tape.gradient(b)?.unwrap().data(), &[2., 3.]);
    Ok(())
}

#[test]
fn broadcast_batch_and_bias_gradients() -> RuntimeResult<()> {
    let mut tape = AutogradTape::default();
    let a = tape.variable(t(&[2, 1, 2], &[1., 2., 3., 4.]), true);
    let b = tape.variable(t(&[2, 1], &[2., 3.]), true);
    let bias = tape.variable(t(&[1], &[1.]), true);
    let c = tape.matmul(a, b)?;
    let y = tape.add(c, bias)?;
    assert_eq!(tape.value(y)?, &t(&[2, 1, 1], &[9., 19.]));
    let loss = tape.mean(y)?;
    tape.backward(loss)?;
    assert_eq!(tape.gradient(b)?.unwrap(), &t(&[2, 1], &[2., 3.]));
    assert_eq!(tape.gradient(bias)?.unwrap().data(), &[1.]);
    let v = t(&[2], &[2., 3.]);
    assert_eq!(v.matmul(&v)?.data(), &[13.]);
    assert_eq!(tape.value(a)?.matmul(&v)?.shape(), &[2, 1]);
    assert!(v.add(&Tensor::ones(vec![3])?).is_err());
    Ok(())
}

#[test]
fn axis_normalization_and_masked_loss() -> RuntimeResult<()> {
    let x = t(&[3, 2], &[1000., 1000., 0., 0., -1000., 1000.]);
    let p = x.softmax_dim(-1)?;
    assert_eq!(p.data(), &[0.5, 0.5, 0.5, 0.5, 0., 1.]);
    let q = x.softmax_dim(0)?;
    assert_eq!(q.data(), &[1., 0.5, 0., 0., 0., 0.5]);
    assert!(x.softmax_dim(-3).is_err());
    assert!(x.token_loss(&[-100; 3], -100).is_err());
    assert!(x.token_loss(&[0, 1, 2], -100).is_err());
    let mut tape = AutogradTape::default();
    let a = tape.variable(x, true);
    let loss = tape.cross_entropy(a, &[-100, 1, 0], -100)?;
    let expected = (2000. + 2.0_f64.ln()) / 2.;
    assert!((tape.value(loss)?.data()[0] - expected).abs() < 1e-12);
    tape.backward(loss)?;
    let grad = tape.gradient(a)?.unwrap();
    assert_eq!(grad.data(), &[0., 0., 0.25, -0.25, -0.5, 0.5]);
    Ok(())
}

#[test]
fn composed_gradient_matches_central_difference() -> RuntimeResult<()> {
    let x = t(&[2, 2], &[-1., 0.1, 1., 0.5]);
    let mut tape = AutogradTape::default();
    let a = tape.variable(x.clone(), true);
    let b = tape.log_softmax_dim(a, 0)?;
    let c = tape.softmax_dim(b, 1)?;
    let loss = tape.cross_entropy(c, &[0, 1], -100)?;
    tape.backward(loss)?;
    let f = |v: &Tensor| -> RuntimeResult<f64> {
        let p = v.log_softmax_dim(0)?.softmax_dim(1)?;
        Ok(p.token_loss(&[0, 1], -100)?.0)
    };
    for (i, &g) in tape.gradient(a)?.unwrap().data().iter().enumerate() {
        let mut v = x.clone();
        v.data[i] += 1e-5;
        let hi = f(&v)?;
        v.data[i] -= 2e-5;
        let lo = f(&v)?;
        assert!((g - (hi - lo) / 2e-5).abs() < 1e-8);
    }
    Ok(())
}
