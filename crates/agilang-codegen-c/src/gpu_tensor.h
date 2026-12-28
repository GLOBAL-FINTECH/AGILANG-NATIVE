/* Device tensors: f32 buffers kept on the Vulkan GPU across calls.
 * Each call returns a status (0 = ok, otherwise a runtime error code such as
 * 2 invalid handle, 4 out of range or 13 no Vulkan GPU) instead of exiting;
 * gpu_tensor_new returns a handle > 0 or minus the status, and gpu_tensor_read
 * returns an empty list on failure. gpu_tensor_status() is the calling
 * thread's last status. Matmuls are queued; a read waits for earlier work. */
#ifdef _WIN32
#define AGI_GPU_TLS __declspec(thread)
#else
#define AGI_GPU_TLS _Thread_local
#endif
extern uint32_t agi_gpu_tensor_new(size_t len, uint64_t* out_handle);
extern uint32_t agi_gpu_tensor_write(uint64_t handle, size_t offset, const float* data, size_t len);
extern uint32_t agi_gpu_tensor_read(uint64_t handle, size_t offset, size_t count, float* out, size_t out_capacity);
extern uint32_t agi_gpu_tensor_matmul(uint64_t out, size_t out_offset, uint64_t a, size_t a_offset, uint64_t b, size_t b_offset, size_t m, size_t k, size_t n, uint32_t flags);
extern uint32_t agi_gpu_tensor_release(uint64_t handle);
extern uint64_t agi_gpu_tensor_count(void);
extern uint32_t agi_gpu_tensor_fill(uint64_t handle, size_t offset, size_t count, double value);
extern uint32_t agi_gpu_tensor_axpy(uint64_t y, size_t y_offset, uint64_t x, size_t x_offset, size_t count, double alpha);
extern uint32_t agi_gpu_tensor_adamw(uint64_t params, uint64_t grads, uint64_t m, uint64_t v, size_t offset, size_t count,
                                     uint64_t step, double lr, double beta1, double beta2, double eps, double weight_decay);
extern uint32_t agi_gpu_tensor_kernel(uint32_t op, const uint64_t* handles, size_t handles_len, const double* args, size_t args_len);

#define AGI_GPU_INVALID_ARGUMENT 1
#define AGI_GPU_OUT_OF_BOUNDS 4
#define AGI_GPU_INTERNAL 255
static AGI_GPU_TLS int64_t agi_gpu_status;

static int64_t agi_gpu_set(uint32_t status) {
    agi_gpu_status = (int64_t)status;
    return (int64_t)status;
}
static int64_t agi_io_gpu_tensor_status(void) { return agi_gpu_status; }

static int64_t agi_io_gpu_tensor_new(int64_t len) {
    if (len <= 0 || (uint64_t)len > SIZE_MAX / sizeof(float)) return -agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    uint64_t handle = 0;
    uint32_t status = agi_gpu_tensor_new((size_t)len, &handle);
    agi_gpu_set(status);
    if (status != 0) return -(int64_t)status;
    if (handle == 0 || handle > (uint64_t)INT64_MAX) return -agi_gpu_set(AGI_GPU_INTERNAL);
    return (int64_t)handle;
}

/* Writes xs[src .. src+count) to the tensor starting at value `offset`. */
static int64_t agi_io_gpu_tensor_write(int64_t h, int64_t offset, agi_list_f64 xs, int64_t src, int64_t count) {
    if (h <= 0 || offset < 0 || src < 0 || count < 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    if ((uint64_t)src > xs.length || (uint64_t)count > xs.length - (size_t)src) return agi_gpu_set(AGI_GPU_OUT_OF_BOUNDS);
    if (count == 0) return agi_gpu_set(agi_gpu_tensor_write((uint64_t)h, (size_t)offset, NULL, 0));
    float* data = (float*)malloc(sizeof(float) * (size_t)count);
    if (!data) return agi_gpu_set(AGI_GPU_INTERNAL);
    for (int64_t i = 0; i < count; ++i) {
        double value = xs.data[src + i];
        if (!isfinite(value) || fabs(value) > 3.4028234663852886e38) {
            free(data);
            return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
        }
        data[i] = (float)value;
    }
    uint32_t status = agi_gpu_tensor_write((uint64_t)h, (size_t)offset, data, (size_t)count);
    free(data);
    return agi_gpu_set(status);
}

static agi_list_f64 agi_io_gpu_tensor_read(int64_t h, int64_t offset, int64_t count) {
    agi_list_f64 out = {0};
    if (h <= 0 || offset < 0 || count <= 0 || (uint64_t)count > SIZE_MAX / sizeof(double)) {
        agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
        return out;
    }
    float* values = (float*)malloc(sizeof(float) * (size_t)count);
    if (!values) { agi_gpu_set(AGI_GPU_INTERNAL); return out; }
    uint32_t status = agi_gpu_tensor_read((uint64_t)h, (size_t)offset, (size_t)count, values, (size_t)count);
    if (agi_gpu_set(status) != 0) { free(values); return out; }
    out.data = agi_num_alloc((size_t)count);
    if (!out.data) { free(values); agi_gpu_set(AGI_GPU_INTERNAL); return out; }
    for (int64_t i = 0; i < count; ++i) out.data[i] = (double)values[i];
    free(values);
    out.length = (size_t)count;
    out.capacity = (size_t)count;
    out.owns_data = true;
    return out;
}

/* out[out_off ..] = op(A)·op(B) with A at a[a_off ..] and B at b[b_off ..]. */
static int64_t agi_io_gpu_tensor_matmul(int64_t out, int64_t out_off, int64_t a, int64_t a_off, int64_t b, int64_t b_off,
                                        int64_t m, int64_t k, int64_t n, int64_t flags) {
    if (out <= 0 || a <= 0 || b <= 0 || out_off < 0 || a_off < 0 || b_off < 0 ||
        m <= 0 || k <= 0 || n <= 0 || flags < 0 || flags > 3)
        return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    return agi_gpu_set(agi_gpu_tensor_matmul((uint64_t)out, (size_t)out_off, (uint64_t)a, (size_t)a_off, (uint64_t)b,
                                             (size_t)b_off, (size_t)m, (size_t)k, (size_t)n, (uint32_t)flags));
}

static int64_t agi_io_gpu_tensor_release(int64_t h) {
    if (h <= 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    return agi_gpu_set(agi_gpu_tensor_release((uint64_t)h));
}

static int64_t agi_io_gpu_tensor_count(void) { return (int64_t)agi_gpu_tensor_count(); }

/* Writes xs[src], xs[src+stride], ... (count values) to the tensor from value
 * `offset`: for example one field of every record in a strided list. */
static int64_t agi_io_gpu_tensor_write_strided(int64_t h, int64_t offset, agi_list_f64 xs, int64_t src, int64_t stride, int64_t count) {
    if (h <= 0 || offset < 0 || src < 0 || stride <= 0 || count < 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    if (count == 0) return agi_gpu_set(agi_gpu_tensor_write((uint64_t)h, (size_t)offset, NULL, 0));
    if ((uint64_t)src >= xs.length || (uint64_t)(count - 1) > (xs.length - 1 - (size_t)src) / (uint64_t)stride)
        return agi_gpu_set(AGI_GPU_OUT_OF_BOUNDS);
    float* data = (float*)malloc(sizeof(float) * (size_t)count);
    if (!data) return agi_gpu_set(AGI_GPU_INTERNAL);
    for (int64_t i = 0; i < count; ++i) {
        double value = xs.data[src + i * stride];
        if (!isfinite(value) || fabs(value) > 3.4028234663852886e38) {
            free(data);
            return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
        }
        data[i] = (float)value;
    }
    uint32_t status = agi_gpu_tensor_write((uint64_t)h, (size_t)offset, data, (size_t)count);
    free(data);
    return agi_gpu_set(status);
}

static int64_t agi_io_gpu_tensor_fill(int64_t h, int64_t offset, int64_t count, double value) {
    if (h <= 0 || offset < 0 || count < 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    return agi_gpu_set(agi_gpu_tensor_fill((uint64_t)h, (size_t)offset, (size_t)count, value));
}

/* y[y_off ..][..count] += alpha * x[x_off ..][..count] */
static int64_t agi_io_gpu_tensor_axpy(int64_t y, int64_t y_off, int64_t x, int64_t x_off, int64_t count, double alpha) {
    if (y <= 0 || x <= 0 || y_off < 0 || x_off < 0 || count < 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    return agi_gpu_set(agi_gpu_tensor_axpy((uint64_t)y, (size_t)y_off, (uint64_t)x, (size_t)x_off, (size_t)count, alpha));
}

/* One AdamW step on params/grads/m/v[offset .. offset+count); step counts from 1. */
static int64_t agi_io_gpu_tensor_adamw(int64_t p, int64_t g, int64_t m, int64_t v, int64_t offset, int64_t count, int64_t step,
                                       double lr, double beta1, double beta2, double eps, double weight_decay) {
    if (p <= 0 || g <= 0 || m <= 0 || v <= 0 || offset < 0 || count < 0 || step <= 0)
        return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    return agi_gpu_set(agi_gpu_tensor_adamw((uint64_t)p, (uint64_t)g, (uint64_t)m, (uint64_t)v, (size_t)offset, (size_t)count,
                                            (uint64_t)step, lr, beta1, beta2, eps, weight_decay));
}

/* Queues transformer-block kernel `op` (1-15) on the tensors listed in `handles`
 * (whole positive numbers) with the numbers in `args`; see docs/VULKAN_GPU_BACKEND.md. */
static int64_t agi_io_gpu_tensor_kernel(int64_t op, agi_list_f64 handles, agi_list_f64 args) {
    uint64_t hs[16];
    if (op <= 0 || op > 255 || handles.length == 0 || handles.length > 16 || args.length > 32)
        return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    for (size_t i = 0; i < handles.length; ++i) {
        double h = handles.data[i];
        if (!(h >= 1.0 && h <= 9007199254740992.0) || h != floor(h)) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
        hs[i] = (uint64_t)h;
    }
    return agi_gpu_set(agi_gpu_tensor_kernel((uint32_t)op, hs, handles.length, args.length ? args.data : NULL, args.length));
}

/* Reads count values from the tensor at `offset` into xs[dst .. dst+count) in place
 * (the list keeps its length; no new list is made). xs is unchanged on failure. */
static int64_t agi_io_gpu_tensor_read_into(int64_t h, int64_t offset, int64_t count, agi_list_f64 xs, int64_t dst) {
    if (h <= 0 || offset < 0 || count < 0 || dst < 0) return agi_gpu_set(AGI_GPU_INVALID_ARGUMENT);
    if ((uint64_t)dst > xs.length || (uint64_t)count > xs.length - (size_t)dst) return agi_gpu_set(AGI_GPU_OUT_OF_BOUNDS);
    if (count == 0) return agi_gpu_set(0);
    float* values = (float*)malloc(sizeof(float) * (size_t)count);
    if (!values) return agi_gpu_set(AGI_GPU_INTERNAL);
    uint32_t status = agi_gpu_tensor_read((uint64_t)h, (size_t)offset, (size_t)count, values, (size_t)count);
    if (status == 0)
        for (int64_t i = 0; i < count; ++i) xs.data[dst + i] = (double)values[i];
    free(values);
    return agi_gpu_set(status);
}
