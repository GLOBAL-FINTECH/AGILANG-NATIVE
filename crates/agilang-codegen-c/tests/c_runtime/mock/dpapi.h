typedef struct { DWORD cbData; BYTE *pbData; } DATA_BLOB;
#define CRYPTPROTECT_UI_FORBIDDEN 1
static BOOL CryptProtectData(DATA_BLOB *d,void *a,DATA_BLOB *b,void *c,void *e,DWORD f,DATA_BLOB *g) {
    (void)d;(void)a;(void)b;(void)c;(void)e;(void)f;(void)g;return 0;
}
#define CryptUnprotectData CryptProtectData
#define LocalFree free
