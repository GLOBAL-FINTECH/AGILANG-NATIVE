/* Stable numeric text, using scoped immutable storage. */
static const char* agi_string_copy(const char* source) {
    if (!source) return "";
    size_t size = strlen(source) + 1;
    char* result = agi_str_alloc(size);
    if (!result) { fputs("agilang: out of memory\n", stderr); abort(); }
    memcpy(result, source, size);
    return result;
}

static const char* agi_to_string_i64(int64_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%lld", (long long)value);
    return agi_string_copy(buffer);
}

static const char* agi_to_string_u64(uint64_t value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%llu", (unsigned long long)value);
    return agi_string_copy(buffer);
}

static const char* agi_to_string_f64(double value) {
    char buffer[32];
    snprintf(buffer, sizeof(buffer), "%.17g", value);
    return agi_string_copy(buffer);
}

static const char* agi_to_string_bool(bool value) {
    return value ? "true" : "false";
}
