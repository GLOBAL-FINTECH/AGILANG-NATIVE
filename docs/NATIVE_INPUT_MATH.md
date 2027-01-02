# Native bounded input and special math

`std.scan` uses a borrowed pointer and explicit byte length, stopping at NUL
or the supplied limit. Use `scan_view` and pass the address of the resulting
`AgiScan` to `scan_i64`, `scan_u64`, `scan_f64`, `scan_word`, `scan_byte`
and `scan_skip_space`. A conversion width of zero uses the remaining input;
a positive width caps the conversion after leading whitespace. Integer bases
are 2–36 or zero (C-style autodetection). Negative unsigned inputs and signed
or unsigned integer overflow fail without advancing the cursor or changing
the output. The word capacity includes its terminating NUL. A failed word
conversion is not silently truncated. Floating input supports the existing
decimal, infinity and NaN parser in std.stdlib, including its range behavior;
hexadecimal floating-point input is not implemented. The caller must supply
valid memory, keep the input alive, and avoid overlapping output with input.
This is not the C variadic scanf/fscanf/sscanf API.

`std.math` adds erf, erfc, tgamma, lgamma, using series, continued fractions,
recurrence, Stirling expansion and reflection. Gamma returns NaN at negative
integer poles, signed infinity at signed zero, and lgamma returns log absolute
gamma. No floating-point exception flags or errno compatibility is claimed.
Approximate binary64 results may differ from libm, especially near poles,
overflow, tiny erfc tails and lgamma zeros. Fused multiply-add is not provided.

Regression programs: examples/native/scan_probe.agi and
examples/native/special_math_probe.agi. The hosted CI compiles and runs them
with forced C and supported native backends; direct-native execution on
macOS is not currently enabled. The C fallback stays unchanged.
