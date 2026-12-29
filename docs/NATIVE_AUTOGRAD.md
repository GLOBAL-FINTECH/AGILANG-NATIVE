# Native CPU training from AGILANG

Use the compiler and runtime ABI from the same revision. See
[autograd_probe.agi](../examples/native/autograd_probe.agi) for a complete
40-step classifier and [decoder_probe.agi](../examples/native/decoder_probe.agi)
for a tiny masked next-token example.

Run both after building the native compiler and runtime.

```sh
agilang run examples/native/autograd_probe.agi
agilang run examples/native/decoder_probe.agi
```

## Lifetime and errors

Each thread owns a single graph and an independent set of optimizers.
Node constructors and ad_adamw return positive integer handles. Other calls
return zero on success. Every call returns -1 on failure. Check errors before
consuming output. Discard a failed graph with ad_reset. Do not share handles
between threads. Keep parameters in your own arrays.

1. Create a trainable node with ad_variable and one ad_adamw handle per parameter.
2. Build a fresh graph for each step. Array values are copied into the graph.
3. Run ad_backward on a scalar loss. Leaf gradients accumulate across calls.
4. Read gradients or call ad_step with the same parameter array. Do not perform
   another forward pass on stale nodes. For tied weights, reuse the same node.
5. Call ad_reset to release the graph. Optimizer moments survive. Recreate
   parameter nodes from updated arrays for the next step.
6. Call ad_release on each optimizer at the end. Thread exit also drops state.

## Builtins

All handles and axes use i64. Input and output arrays are flat row-major f64.
Use exact nonnegative integers in token arrays and positive integers in shapes.

| Call | Result or effect |
|---|---|
| ad_variable(data, shape, trainable) | Copy data. Use 1 for parameters and 0 for constants |
| ad_add(a,b), ad_sub(a,b), ad_mul(a,b) | Elementwise arithmetic with broadcast gradients |
| ad_matmul(a,b), ad_transpose(a) | Batched products and last-two-axis transpose |
| ad_linear(x,w,b) | x times transposed w plus b. Weights use [output,input] |
| ad_mean(x), ad_mean_last(x) | Global scalar or final-axis mean retaining a singleton dimension |
| ad_relu, ad_sigmoid, ad_tanh, ad_silu, ad_gelu_tanh | Unary activations. GELU uses the tanh approximation |
| ad_exp, ad_log, ad_reciprocal, ad_rsqrt | Unary math. Nonfinite values or derivatives fail |
| ad_softmax(x,axis), ad_log_softmax(x,axis) | Axis normalization. -1 selects the last axis |
| ad_embedding(table,ids) | Gather rows of a 2D table using a constant ID node |
| ad_layer_norm(x), ad_rms_norm(x) | Normalize the final axis with epsilon 1e-5. Apply affine weights separately |
| ad_causal_attention(q,k,v) | Dense scaled dot-product attention with equal sequence lengths and no dropout |
| ad_cross_entropy(x,labels) | Last-axis classes, one flat label per position. Mask -100. All ignored returns -1 |
| ad_read(x,out), ad_grad(x,out) | Copy values or gradients to an exact-length array |
| ad_backward(loss), ad_zero_grad() | Reverse pass or clear stored gradients |
| ad_adamw(x), ad_step(opt,x,data,lr,decay) | Allocate moments or update the matching parameter array |
| ad_reset(), ad_release(opt) | Discard nodes or release one optimizer |

This is a dense CPU reference implementation. Attention materializes square
score and probability matrices. The graph stores intermediate tensors and
derivatives. Measure peak memory on small batches before scaling. No device
transfer, GPU autograd, fused attention or optimizer serialization is implied.
The examples are synthetic and do not load or replace AMI checkpoints.
