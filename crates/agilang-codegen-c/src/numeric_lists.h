/* Native numeric list operations; backing allocations belong to the active scope. */
static agi_list_f64 agi_list_from_array_f64(const double* xs, size_t n) {
    agi_list_f64 out = {0};
    if (n == 0) return out;
    double* data = agi_num_alloc(n);
    if (!data) return out;
    for (size_t i = 0; i < n; ++i) data[i] = xs[i];
    out.data = data;
    out.length = n;
    out.capacity = n;
    out.owns_data = true;
    return out;
}

static agi_list_f64 agi_list_clone_f64(const agi_list_f64* xs) {
    if (!xs || xs->length == 0 || !xs->data) {
        agi_list_f64 empty = {0};
        return empty;
    }
    return agi_list_from_array_f64(xs->data, xs->length);
}

static agi_list_f64 agi_list_clone_value_f64(agi_list_f64 xs) { return agi_list_clone_f64(&xs); }
static void agi_list_free_f64(agi_list_f64* xs) {
    if (!xs) return;
    xs->data = NULL; xs->length = 0; xs->capacity = 0; xs->owns_data = false;
}

static bool agi_list_reserve_f64(agi_list_f64* xs, size_t requested) {
    if (!xs) return false;
    if (requested <= xs->capacity && xs->owns_data) return true;
    size_t capacity = requested > xs->length ? requested : xs->length;
    double* data = agi_num_alloc(capacity);
    if (!data && capacity > 0) return false;
    for (size_t i = 0; i < xs->length; ++i) data[i] = xs->data[i];
    xs->data = data; xs->capacity = capacity; xs->owns_data = true;
    return true;
}

static bool agi_list_pop_f64(agi_list_f64* xs, double* out_value) {
    if (!xs || xs->length == 0) return false;
    if (out_value) *out_value = xs->data[xs->length - 1];
    xs->length -= 1; return true;
}

static bool agi_list_insert_f64(agi_list_f64* xs, size_t index, double value) {
    if (!xs || index > xs->length) return false;
    if (xs->length == xs->capacity || !xs->owns_data) {
        size_t next = xs->capacity > 0 ? xs->capacity * 2 : 4;
        if (next < xs->length + 1) next = xs->length + 1;
        if (!agi_list_reserve_f64(xs, next)) return false;
    }
    for (size_t i = xs->length; i > index; --i) xs->data[i] = xs->data[i - 1];
    xs->data[index] = value; xs->length += 1; return true;
}

static bool agi_list_remove_f64(agi_list_f64* xs, size_t index, double* out_value) {
    if (!xs || index >= xs->length) return false;
    if (out_value) *out_value = xs->data[index];
    for (size_t i = index + 1; i < xs->length; ++i) xs->data[i - 1] = xs->data[i];
    xs->length -= 1; return true;
}

static bool agi_list_set_f64(agi_list_f64 xs, int64_t idx, double v) {
    if (!xs.data || idx < 0 || (size_t)idx >= xs.length) return false;
    xs.data[idx] = v;
    return true;
}

static bool agi_list_push_f64(agi_list_f64* xs, double v) {
    if (!xs) return false;
    if (!xs->owns_data || xs->length >= xs->capacity) {
        if (xs->length > SIZE_MAX / 2) abort();
        size_t cap = xs->length ? xs->length * 2 : 4;
        if (!agi_list_reserve_f64(xs, cap)) return false;
    }
    xs->data[xs->length++] = v;
    return true;
}

static agi_list_list_f64 agi_list_from_array_list_f64(const agi_list_f64* xs, size_t n) {
    agi_list_list_f64 out = {0};
    if (n == 0) return out;
    agi_list_f64* data = agi_nested_alloc(n);
    if (!data) return out;
    for (size_t i = 0; i < n; ++i) data[i] = xs[i];
    out.data = data;
    out.length = n;
    out.capacity = n;
    out.owns_data = true;
    return out;
}

static void agi_list_free_list_f64(agi_list_list_f64* xs) {
    if (!xs) return;
    xs->data = NULL; xs->length = 0; xs->capacity = 0; xs->owns_data = false;
}

static agi_list_f64 agi_list_get_list_f64(agi_list_list_f64 xs, int64_t idx) {
    if (!xs.data || idx < 0 || (size_t)idx >= xs.length) { fputs("AGILANG native error: array index out of bounds\n", stderr); exit(2); }
    return xs.data[idx];
}

static double agi_list_get_f64(agi_list_f64 xs, int64_t idx) {
    if (!xs.data || idx < 0 || (size_t)idx >= xs.length) { fputs("AGILANG native error: array index out of bounds\n", stderr); exit(2); }
    return xs.data[idx];
}
