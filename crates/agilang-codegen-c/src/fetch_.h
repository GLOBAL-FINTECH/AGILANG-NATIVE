/* Bulk data onto disk, implemented in the runtime ABI (fetch.rs). Both write
 * DST.part and rename it to DST only on success. */
extern int64_t agi_http_download(const char *url, const char *path);
extern int64_t agi_gz_decompress(const char *src, const char *dst);
extern int64_t agi_bz2_decompress(const char *src, const char *dst);
static int64_t agi_io_http_download(const char *url, const char *path) {
    return agi_http_download(url ? url : "", path ? path : "");
}
static int64_t agi_io_gz_decompress(const char *src, const char *dst) {
    return agi_gz_decompress(src ? src : "", dst ? dst : "");
}
static int64_t agi_io_bz2_decompress(const char *src, const char *dst) {
    return agi_bz2_decompress(src ? src : "", dst ? dst : "");
}
