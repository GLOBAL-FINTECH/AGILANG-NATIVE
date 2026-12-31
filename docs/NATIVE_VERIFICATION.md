# AGI native verification foundations

`std.buffer` implements bounds-checked, owned byte buffers with checked
range operations, zeroed growth, copying slices and explicit destruction. It
does not turn raw pointers into a memory-safe language; callers must provide
valid external input/output memory and avoid aliasing handles.

`std.verify` implements deterministic seeded integer property testing with
counterexample replay, simple shrinking toward zero, and exhaustive
breadth-first finite-state safety checks with caller-provided transition and
invariant functions. It reports the count of visited states, failing state
and invalid transition details. It is not temporal liveness checking, symbolic
verification or compiler proof generation.

Both modules are written in AGILANG. See
`examples/native/buffer_probe.agi` and `examples/native/verify_probe.agi`
for executable regression programs; use --backend native and --backend c
on supported hosts. No C fallback functionality is removed.
