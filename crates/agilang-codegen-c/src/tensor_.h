/* Thread-owned packed weights. One positive scale per tensor. */
#ifdef _WIN32
#define AGI_LOCAL __declspec(thread)
#else
#define AGI_LOCAL _Thread_local
#endif
typedef struct {
    int64_t id;
    size_t n, bytes;
    int bits;
    double scale;
    unsigned char *data;
} agi_packed;

static AGI_LOCAL agi_packed agi_weights[128];

static agi_packed *agi_weight(int64_t h) {
    if (h <= 0 || agi_weights[h%128].id != h) agi_io_fail("invalid tensor handle");
    return &agi_weights[h%128];
}

static int64_t agi_io_tensor_pack(agi_list_f64 x, int64_t bits) {
    if (!x.data || !x.length || x.length > SIZE_MAX / sizeof(double) ||
        (bits != 4 && bits != 8 && bits != 32)) return -1;
    size_t slot = 0;
    while (slot < 128 && agi_weights[slot].id) slot++;
    if (slot == 128) return -1;
    double peak = 0;
    for (size_t i=0; i<x.length; i++) {
        if (!isfinite(x.data[i]) || fabs(x.data[i]) > 3.4028234663852886e38) return -1;
        if (fabs(x.data[i]) > peak) peak = fabs(x.data[i]);
    }
    size_t n = bits == 4 ? x.length/2 + x.length%2 : bits == 8 ? x.length : x.length*4;
    if (n > INT64_MAX) return -1;
    int64_t id = agi_next_handle((unsigned)slot);
    if (id < 1) return -1;
    unsigned char *p = (unsigned char *)calloc(n,1);
    if (!p) return -1;
    int limit = bits == 4 ? 7 : 127;
    double scale = bits == 32 || peak == 0 ? 1.0 : peak/limit;
    if (!scale) scale = peak;
    for (size_t i=0; i<x.length; i++) {
        if (bits == 32) {
            float v = (float)x.data[i];
            memcpy(p+i*4,&v,4);
        } else {
            int q = (int)round(x.data[i]/scale);
            if (q > limit) q = limit;
            if (q < -limit) q = -limit;
            if (bits == 8) p[i] = (unsigned char)q;
            else p[i/2] |= (unsigned char)((q & 15) << (4*(i%2)));
        }
    }
    agi_packed *t = &agi_weights[slot];
    t->data = p;
    t->id = id;
    t->n = x.length;
    t->bytes = n;
    t->scale = scale;
    t->bits = (int)bits;
    return t->id;
}
static double agi_unpack(const agi_packed *t, size_t i) {
    if (t->bits == 32) {
        float v;
        memcpy(&v,t->data+4*i,4);
        return v;
    }
    int q = t->bits == 8 ? t->data[i] : (t->data[i/2] >> (4*(i%2))) & 15;
    if (q >= (1 << (t->bits-1))) q -= 1 << t->bits;
    return q*t->scale;
}
static int64_t agi_io_tensor_bytes(int64_t h) { return (int64_t)agi_weight(h)->bytes; }
static double agi_io_tensor_get(int64_t h,int64_t i) {
    agi_packed *t = agi_weight(h);
    if (i < 0 || (size_t)i >= t->n) agi_io_fail("tensor index out of range");
    return agi_unpack(t,(size_t)i);
}
static bool agi_io_tensor_matvec(int64_t h,agi_list_f64 x,agi_list_f64 y) {
    agi_packed *t = agi_weight(h);
    if (!x.data || !y.data || !x.length || x.data == y.data || t->n%x.length || y.length != t->n/x.length)
        return false;
    for (size_t row=0; row<y.length; row++) {
        double sum = 0;
        for (size_t i=0; i<x.length; i++)
            sum += agi_unpack(t,row*x.length+i)*x.data[i];
        y.data[row] = sum;
    }
    return true;
}
static bool agi_io_tensor_release(int64_t h) {
    if (h <= 0 || agi_weights[h%128].id != h) return false;
    free(agi_weights[h%128].data);
    agi_weights[h%128].data = NULL;
    agi_weights[h%128].id = 0;
    return true;
}

#define AGI_TENSOR_THREAD_CLEANUP 1
static void agi_tensor_cleanup_thread(void) {
    for (int i=0; i<128; i++)
        if (agi_weights[i].id) (void)agi_io_tensor_release(agi_weights[i].id);
}

/* Contiguous [tokens, classes] training primitives. Validate before writing. */
static bool agi_io_tensor_normalize(agi_list_f64 x, int64_t width, agi_list_f64 out, bool logs) {
    if (width <= 0 || (uint64_t)width > SIZE_MAX || !x.data || !out.data ||
        !x.length || x.length != out.length || x.length % (size_t)width ||
        x.data == out.data) return false;
    size_t n = (size_t)width;
    for (size_t i = 0; i < x.length; ++i)
        if (!isfinite(x.data[i])) return false;
    for (size_t i = 0; i < x.length; i += n) {
        double peak = x.data[i], sum = 0;
        for (size_t j = 1; j < n; ++j)
            if (x.data[i+j] > peak) peak = x.data[i+j];
        for (size_t j = 0; j < n; ++j) sum += exp(x.data[i+j] - peak);
        double z = log(sum);
        for (size_t j = 0; j < n; ++j) {
            double v = x.data[i+j] - peak - z;
            out.data[i+j] = logs ? v : exp(v);
        }
    }
    return true;
}
static bool agi_io_tensor_softmax(agi_list_f64 x, int64_t width, agi_list_f64 out) {
    return agi_io_tensor_normalize(x, width, out, false);
}
static bool agi_io_tensor_log_softmax(agi_list_f64 x, int64_t width, agi_list_f64 out) {
    return agi_io_tensor_normalize(x, width, out, true);
}
/* Target -100 masks prompt/padding. Negative return means invalid input.
   grad receives d(mean loss)/d(logits), including zeroes on ignored rows. */
static double agi_io_tensor_cross_entropy(agi_list_f64 x, agi_list_f64 targets,
                                         int64_t width, agi_list_f64 grad) {
    if (!targets.data || width <= 0 || (uint64_t)width > SIZE_MAX ||
        targets.length != x.length / (size_t)width || targets.data == grad.data)
        return -1;
    size_t count = 0, n = (size_t)width;
    for (size_t i = 0; i < targets.length; ++i) {
        double t = targets.data[i];
        if (t == -100) continue;
        if (!isfinite(t) || t < 0 || t >= (double)n || floor(t) != t) return -1;
        ++count;
    }
    if (!count || !agi_io_tensor_log_softmax(x, width, grad)) return -1;
    double loss = 0;
    for (size_t i = 0; i < targets.length; ++i) {
        double t = targets.data[i];
        double *row = grad.data + i*n;
        if (t == -100) {
            for (size_t j = 0; j < n; ++j) row[j] = 0;
            continue;
        }
        loss -= row[(size_t)t] / (double)count;
        for (size_t j = 0; j < n; ++j)
            row[j] = (exp(row[j]) - (j == (size_t)t)) / (double)count;
    }
    return isfinite(loss) ? loss : -1;
}
