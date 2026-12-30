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
/* A view into the same allocation can start at a different address. Reject
 * intersecting ranges before any output write, without pointer-end overflow. */
static bool agi_tensor_overlap(agi_list_f64 x, agi_list_f64 y) {
    uintptr_t a = (uintptr_t)x.data, b = (uintptr_t)y.data;
    return a <= b ? b-a < x.length*sizeof(double)
                  : a-b < y.length*sizeof(double);
}

/* Keep the scalar reference's accumulation order and per-weight scaling.
 * Dispatch once per matrix, and for INT4 consume both nibbles from each
 * byte. No dequantized matrix or per-token allocation is needed. */
static bool agi_io_tensor_matvec(int64_t h,agi_list_f64 x,agi_list_f64 y) {
    agi_packed *t = agi_weight(h);
    if (!x.data || !y.data || !x.length || t->n%x.length ||
        y.length != t->n/x.length || agi_tensor_overlap(x,y))
        return false;
    const size_t cols = x.length;
    const double scale = t->scale;
    if (t->bits == 4) {
        for (size_t row=0; row<y.length; row++) {
            size_t offset = row*cols;
            size_t i = 0;
            double sum = 0;
            /* An odd row start shares a packed byte with the previous row. */
            if (offset & 1) {
                int high = t->data[offset/2] >> 4;
                sum += ((high ^ 8)-8)*scale*x.data[i++];
                offset++;
            }
            for (; cols-i >= 2; i+=2, offset+=2) {
                unsigned byte = t->data[offset/2];
                int low = (int)(byte & 15), high = (int)(byte >> 4);
                sum += ((low ^ 8)-8)*scale*x.data[i];
                sum += ((high ^ 8)-8)*scale*x.data[i+1];
            }
            if (i < cols) {
                int low = t->data[offset/2] & 15;
                sum += ((low ^ 8)-8)*scale*x.data[i];
            }
            y.data[row] = sum;
        }
    } else if (t->bits == 8) {
        for (size_t row=0; row<y.length; row++) {
            const unsigned char *weights = t->data + row*cols;
            double sum = 0;
            for (size_t i=0; i<cols; i++) {
                int q = ((int)weights[i] ^ 128)-128;
                sum += q*scale*x.data[i];
            }
            y.data[row] = sum;
        }
    } else {
        for (size_t row=0; row<y.length; row++) {
            const unsigned char *weights = t->data + row*cols*4;
            double sum = 0;
            for (size_t i=0; i<cols; i++) {
                float v;
                memcpy(&v,weights+i*4,4);
                sum += (double)v*x.data[i];
            }
            y.data[row] = sum;
        }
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
