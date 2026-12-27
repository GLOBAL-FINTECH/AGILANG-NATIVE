#ifndef AGI_RUNTIME_BUFFER_DEFINED
#define AGI_RUNTIME_BUFFER_DEFINED
typedef struct { uint8_t* data; size_t len; size_t capacity; } agi_runtime_buffer;
#endif
extern int64_t agi_memory_call(int64_t, int64_t, const char*, const char*, agi_runtime_buffer*);
extern void agi_buffer_free(agi_runtime_buffer*);
static int64_t agi_io_agidb_open(const char *p) {return agi_memory_call(0,0,p,"",NULL);}
static int64_t agi_io_agidb_put(int64_t h,const char *k,const char *v) {return agi_memory_call(1,h,k,v,NULL);}
static bool agi_io_agidb_found(int64_t h,const char *k) {return agi_memory_call(2,h,k,"",NULL)==0;}
static int64_t agi_io_agidb_delete(int64_t h,const char *k) {return agi_memory_call(3,h,k,"",NULL);}
static int64_t agi_io_agidb_txn_begin(int64_t h) {return agi_memory_call(4,h,"","",NULL);}
static int64_t agi_io_agidb_txn_commit(int64_t h) {return agi_memory_call(5,h,"","",NULL);}
static int64_t agi_io_agidb_txn_abort(int64_t h) {return agi_memory_call(6,h,"","",NULL);}
static int64_t agi_io_agidb_close(int64_t h) {return agi_memory_call(8,h,"","",NULL);}
static const char *agi_db_text(int op,int64_t h,const char *k) {
    agi_runtime_buffer b = {0};
    int64_t rc = agi_memory_call(op,h,k,"",&b);
    if (rc == 1) return "";
    if (rc || !b.data || !b.len || b.data[b.len-1] != 0) {
        agi_buffer_free(&b);
        agi_io_fail("AGIDB read failed");
    }
    agi_io_validate(b.data,b.len-1);
    char *s = agi_str_alloc(b.len);
    if (!s) agi_io_fail("AGIDB allocation failed");
    memcpy(s,b.data,b.len);
    agi_buffer_free(&b);
    return s;
}
static const char *agi_io_agidb_get(int64_t h,const char *k) {return agi_db_text(2,h,k);}
static const char *agi_io_agidb_scan_prefix(int64_t h,const char *k) {return agi_db_text(7,h,k);}
