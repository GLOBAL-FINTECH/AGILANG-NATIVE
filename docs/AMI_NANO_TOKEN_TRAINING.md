# AMI Nano training primitives

This change covers the native CPU token-loss path and the Rust compute crate.
Existing checkpoints and GPU shaders are unchanged. A trainer must opt in to
these functions. There is no automatic change to AMI Nano training.

## Native AGILANG

See `examples/native/token_loss_probe.agi`. The three builtins take flat,
contiguous f64 arrays. Each consecutive group of width values is a row of
logits. Allocate a separate, equally sized output array first.

- `tensor_softmax(x, width, out)` and `tensor_log_softmax(x, width, out)`
  return success.
- `tensor_cross_entropy(x, labels, width, grad)` returns a mean loss and
  writes the derivative with respect to logits. Each row has one integer
  class ID stored in a floating-point array. Use -100 for ignored rows.
  A negative result means the step must be skipped and grad discarded.
  Do not divide the derivative by the batch size again.

Shift targets once. Logits at position t predict the token at t+1.
Mask the target if it is part of the prompt or padding. Keep the first
answer token and end-of-answer token supervised. For unequal microbatches,
weight each mean gradient by its valid token count divided by the total
valid token count before summing. Skip batches with no valid targets.

## Rust runtime

Run `cargo test -p agilang-runtime-compute` and
`cargo test -p agilang-codegen-c worker_and_packed_tensor_probes`.
Use `softmax_dim(-1)` for the vocabulary axis. The older `softmax()`
retains global normalization for compatibility. Matmul promotes vectors,
broadcasts leading dimensions and returns [1] for a vector dot product.
The runtime still requires nonempty shapes with positive dimensions.

Leaf gradients accumulate across backward calls. Call `zero_grad()` to
reset them. Intermediate gradients are cleared on every reverse pass.
Create a fresh tape after updating weights. The token-loss node retains
a dense derivative. Budget memory for this before using long sequences.
Gradient clipping should happen after accumulation and before AdamW.
The existing Adam update uses zero weight decay.

## Verification boundary

Tests cover analytic fixtures, central differences, masked token loss,
repeated backward, and a two-class training example. This is not a full
PyTorch conformance result. The next comparison needs identical weights,
tokens, masks, optimizer state and precision for each backend. Compare
logits, loss, per-layer gradients, moments, weights and generated tokens.
The Rust tape, batched matmul and CPU optimizer are not exported as new
AGILANG builtins in this patch. GPU parity, mixed precision, distributed
training and end-to-end AMI Nano validation remain open.
