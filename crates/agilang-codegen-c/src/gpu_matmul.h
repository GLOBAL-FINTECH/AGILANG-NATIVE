#ifndef AGI_RUNTIME_BUFFER_DEFINED
#define AGI_RUNTIME_BUFFER_DEFINED
typedef struct { uint8_t* data; size_t len; size_t capacity; } agi_runtime_buffer;
#endif
extern uint32_t agi_accelerator_matmul_f32(const float* left, size_t left_len, const float* right, size_t right_len, size_t m, size_t k, size_t n, uint32_t policy, float* out, size_t out_capacity);
extern uint32_t agi_runtime_last_error_json(agi_runtime_buffer* out);
extern void agi_buffer_free(agi_runtime_buffer* buffer);

static void agi_gpu_matmul_fail(const char* message, uint32_t status) {
    agi_runtime_buffer error = {0};
    if (status != 0 && agi_runtime_last_error_json(&error) == 0 && error.data) {
        fprintf(stderr, "gpu_matmul failed: %.*s\n", (int)error.len, (const char*)error.data);
        agi_buffer_free(&error);
    } else {
        fprintf(stderr, "gpu_matmul failed: %s\n", message);
    }
    exit(status != 0 ? (int)status : 1);
}

static float* agi_gpu_matmul_to_f32(const agi_list_f64* xs) {
    if (!xs->data || !xs->length || xs->length > SIZE_MAX / sizeof(float))
        agi_gpu_matmul_fail("invalid matrix input", 0);
    float* data = (float*)malloc(sizeof(float) * xs->length);
    if (!data) agi_gpu_matmul_fail("out of memory", 0);
    for (size_t i = 0; i < xs->length; ++i) {
        double value = xs->data[i];
        if (!isfinite(value) || fabs(value) > 3.4028234663852886e38) {
            free(data);
            agi_gpu_matmul_fail("matrix entry outside finite f32 range", 0);
        }
        data[i] = (float)value;
    }
    return data;
}

// Row-major A[m,k] x B[k,n]. policy: 0 = CPU, 1 = prefer GPU, 2 = require GPU, 3 = multi-GPU, 4 = NVIDIA multi-GPU.
// Values are computed in f32 on the device and widened back to f64.
static agi_list_f64 agi_gpu_matmul_f64(agi_list_f64 a, agi_list_f64 b, int64_t m, int64_t k, int64_t n, int64_t policy) {
    if (m <= 0 || k <= 0 || n <= 0) agi_gpu_matmul_fail("matrix dimensions must be positive", 0);
    if (policy < 0 || policy > 4) agi_gpu_matmul_fail("policy must be 0 (CPU), 1 (prefer GPU), 2 (require GPU), 3 (multi-GPU) or 4 (NVIDIA multi-GPU)", 0);
    if ((uint64_t)m > SIZE_MAX / (uint64_t)k || (uint64_t)k > SIZE_MAX / (uint64_t)n ||
        (uint64_t)m > SIZE_MAX / (uint64_t)n)
        agi_gpu_matmul_fail("matrix size overflow", 0);
    size_t out_len = (size_t)m * (size_t)n;
    if (a.length != (size_t)m * (size_t)k || b.length != (size_t)k * (size_t)n)
        agi_gpu_matmul_fail("matrix data length does not match dimensions", 0);
    if (out_len > SIZE_MAX / sizeof(double)) agi_gpu_matmul_fail("output byte size overflow", 0);
    float* left = agi_gpu_matmul_to_f32(&a);
    float* right = agi_gpu_matmul_to_f32(&b);
    float* result = (float*)malloc(sizeof(float) * out_len);
    if (!result) agi_gpu_matmul_fail("out of memory", 0);
    uint32_t status = agi_accelerator_matmul_f32(left, a.length, right, b.length, (size_t)m, (size_t)k, (size_t)n, (uint32_t)policy, result, out_len);
    free(left);
    free(right);
    if (status != 0) { free(result); agi_gpu_matmul_fail("accelerator call failed", status); }
    agi_list_f64 out = {0};
    out.data = agi_num_alloc(out_len);
    if (!out.data) agi_gpu_matmul_fail("out of memory", 0);
    for (size_t i = 0; i < out_len; ++i) out.data[i] = (double)result[i];
    free(result);
    out.length = out_len;
    out.capacity = out_len;
    out.owns_data = true;
    return out;
}
