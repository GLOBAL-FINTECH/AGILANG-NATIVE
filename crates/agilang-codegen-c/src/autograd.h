/* The ABI copies all inputs, and writes only to exact-length output arrays. */
extern int64_t agi_ad_variable(const double*, size_t, const double*, size_t, int64_t);
extern int64_t agi_ad_op(int64_t, int64_t, int64_t, int64_t);
extern int64_t agi_ad_loss(int64_t, const double*, size_t);
extern int64_t agi_ad_read(int64_t, double*, size_t, int64_t);
extern int64_t agi_ad_control(int64_t, int64_t);
extern int64_t agi_ad_update(int64_t, int64_t, double*, size_t, double, double);
static int64_t agi_io_ad_variable(agi_list_f64 a, agi_list_f64 b, int64_t c) {
    return agi_ad_variable(a.data, a.length, b.data, b.length, c);
}
static int64_t agi_io_ad_add(int64_t a, int64_t b) {
    return agi_ad_op(1, a, b, 0);
}
static int64_t agi_io_ad_sub(int64_t a, int64_t b) {
    return agi_ad_op(2, a, b, 0);
}
static int64_t agi_io_ad_mul(int64_t a, int64_t b) {
    return agi_ad_op(3, a, b, 0);
}
static int64_t agi_io_ad_matmul(int64_t a, int64_t b) {
    return agi_ad_op(4, a, b, 0);
}
static int64_t agi_io_ad_relu(int64_t a) {
    return agi_ad_op(5, a, 0, 0);
}
static int64_t agi_io_ad_mean(int64_t a) {
    return agi_ad_op(6, a, 0, 0);
}
static int64_t agi_io_ad_transpose(int64_t a) {
    return agi_ad_op(7, a, 0, 0);
}
static int64_t agi_io_ad_softmax(int64_t a, int64_t b) {
    return agi_ad_op(8, a, b, 0);
}
static int64_t agi_io_ad_log_softmax(int64_t a, int64_t b) {
    return agi_ad_op(9, a, b, 0);
}
static int64_t agi_io_ad_sigmoid(int64_t a) {
    return agi_ad_op(10, a, 0, 0);
}
static int64_t agi_io_ad_tanh(int64_t a) {
    return agi_ad_op(11, a, 0, 0);
}
static int64_t agi_io_ad_silu(int64_t a) {
    return agi_ad_op(12, a, 0, 0);
}
static int64_t agi_io_ad_gelu_tanh(int64_t a) {
    return agi_ad_op(13, a, 0, 0);
}
static int64_t agi_io_ad_exp(int64_t a) {
    return agi_ad_op(14, a, 0, 0);
}
static int64_t agi_io_ad_log(int64_t a) {
    return agi_ad_op(15, a, 0, 0);
}
static int64_t agi_io_ad_reciprocal(int64_t a) {
    return agi_ad_op(16, a, 0, 0);
}
static int64_t agi_io_ad_rsqrt(int64_t a) {
    return agi_ad_op(17, a, 0, 0);
}
static int64_t agi_io_ad_linear(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(18, a, b, c);
}
static int64_t agi_io_ad_cross_entropy(int64_t a, agi_list_f64 b) {
    return agi_ad_loss(a, b.data, b.length);
}
static int64_t agi_io_ad_read(int64_t a, agi_list_f64 b) {
    return agi_ad_read(a, b.data, b.length, 0);
}
static int64_t agi_io_ad_grad(int64_t a, agi_list_f64 b) {
    return agi_ad_read(a, b.data, b.length, 1);
}
static int64_t agi_io_ad_backward(int64_t a) {
    return agi_ad_control(1, a);
}
static int64_t agi_io_ad_zero_grad(void) {
    return agi_ad_control(2, 0);
}
static int64_t agi_io_ad_reset(void) {
    return agi_ad_control(3, 0);
}
static int64_t agi_io_ad_adamw(int64_t a) {
    return agi_ad_control(4, a);
}
static int64_t agi_io_ad_release(int64_t a) {
    return agi_ad_control(5, a);
}
static int64_t agi_io_ad_step(int64_t a, int64_t b, agi_list_f64 c, double d, double e) {
    return agi_ad_update(a, b, c.data, c.length, d, e);
}
static int64_t agi_io_ad_mean_last(int64_t a) {
    return agi_ad_op(19, a, 0, 0);
}
static int64_t agi_io_ad_layer_norm(int64_t a) {
    return agi_ad_op(20, a, 0, 0);
}
static int64_t agi_io_ad_rms_norm(int64_t a) {
    return agi_ad_op(21, a, 0, 0);
}
static int64_t agi_io_ad_causal_attention(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(22, a, b, c);
}
static int64_t agi_io_ad_embedding(int64_t a, int64_t b) {
    return agi_ad_op(23, a, b, 0);
}
static int64_t agi_io_ad_matmul_backend(int64_t mode) {
    return agi_ad_control(6, mode);
}
static int64_t agi_io_ad_matmul_mode(void) {
    return agi_ad_control(7, 0);
}
extern int64_t agi_ad_gpu_linear(const double*, size_t, const double*, size_t, const double*, size_t, int64_t);
static int64_t agi_io_ad_gpu_linear(agi_list_f64 a, agi_list_f64 b, agi_list_f64 c, int64_t d) {
    return agi_ad_gpu_linear(a.data, a.length, b.data, b.length, c.data, c.length, d);
}
extern int64_t agi_ad_gpu_step(int64_t, double, double);
static int64_t agi_io_ad_gpu_step(int64_t a, double b, double c) {
    return agi_ad_gpu_step(a, b, c);
}
extern int64_t agi_ad_gpu_weights(int64_t, double*, size_t);
static int64_t agi_io_ad_gpu_weights(int64_t a, agi_list_f64 b) {
    return agi_ad_gpu_weights(a, b.data, b.length);
}
extern int64_t agi_ad_loader(int64_t, int64_t, int64_t, int64_t);
static int64_t agi_io_ad_loader(int64_t a, int64_t b, int64_t c, int64_t d) {
    return agi_ad_loader(a, b, c, d);
}
extern int64_t agi_ad_next(int64_t, double*, size_t);
static int64_t agi_io_ad_next(int64_t a, agi_list_f64 b) {
    return agi_ad_next(a, b.data, b.length);
}
extern int64_t agi_ad_rewind(int64_t, int64_t);
static int64_t agi_io_ad_rewind(int64_t a, int64_t b) {
    return agi_ad_rewind(a, b);
}
extern int64_t agi_ad_gather(const double*, size_t, const double*, size_t, int64_t, double*, size_t);
static int64_t agi_io_ad_gather(agi_list_f64 a, agi_list_f64 b, int64_t c, agi_list_f64 d) {
    return agi_ad_gather(a.data, a.length, b.data, b.length, c, d.data, d.length);
}
extern int64_t agi_ad_dropout(int64_t, double, int64_t, int64_t);
extern int64_t agi_ad_state(int64_t, double*, size_t, int64_t);
static int64_t agi_io_ad_dropout(int64_t a, double p, int64_t seed, int64_t train) {
    return agi_ad_dropout(a, p, seed, train);
}
static int64_t agi_io_ad_mse(int64_t a, int64_t b) {
    return agi_ad_op(24, a, b, 0);
}
static int64_t agi_io_ad_div(int64_t a, int64_t b) {
    return agi_ad_op(25, a, b, 0);
}
static int64_t agi_io_ad_state_save(int64_t a, agi_list_f64 out) {
    return agi_ad_state(a, out.data, out.length, 0);
}
static int64_t agi_io_ad_state_load(int64_t a, agi_list_f64 data) {
    return agi_ad_state(a, data.data, data.length, 1);
}
static int64_t agi_io_ad_nvidia_count(void) {
    return agi_ad_control(8, 0);
}
static int64_t agi_io_ad_cuda_count(void) {
    return agi_ad_control(9, 0);
}
extern int64_t agi_ad_layout(int64_t, int64_t, const double*, size_t);
extern int64_t agi_ad_narrow(int64_t, int64_t, int64_t, int64_t);
static int64_t agi_io_ad_unsqueeze(int64_t a, int64_t b) {
    return agi_ad_op(26, a, b, 0);
}
static int64_t agi_io_ad_squeeze(int64_t a, int64_t b) {
    return agi_ad_op(27, a, b, 0);
}
static int64_t agi_io_ad_repeat_interleave(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(28, a, b, c);
}
static int64_t agi_io_ad_cat(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(29, a, b, c);
}
static int64_t agi_io_ad_stack(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(30, a, b, c);
}
static int64_t agi_io_ad_gqa(int64_t a, int64_t b, int64_t c) {
    return agi_ad_op(31, a, b, c);
}
static int64_t agi_io_ad_permute(int64_t a, agi_list_f64 b) {
    return agi_ad_layout(1, a, b.data, b.length);
}
static int64_t agi_io_ad_reshape(int64_t a, agi_list_f64 b) {
    return agi_ad_layout(2, a, b.data, b.length);
}
static int64_t agi_io_ad_expand(int64_t a, agi_list_f64 b) {
    return agi_ad_layout(3, a, b.data, b.length);
}
static int64_t agi_io_ad_narrow(int64_t a, int64_t b, int64_t c, int64_t d) {
    return agi_ad_narrow(a, b, c, d);
}
