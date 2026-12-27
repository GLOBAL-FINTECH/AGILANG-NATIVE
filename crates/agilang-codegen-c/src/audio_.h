/* Device handles belong to the creating thread. Four fixed slots per stream.
 * Samples are signed 16-bit PCM stored as numeric list elements. */
#ifdef _WIN32
#include <mmsystem.h>
#include <dpapi.h>
#pragma comment(lib, "winmm.lib")
#pragma comment(lib, "crypt32.lib")

typedef struct {
    int64_t id;
    HWAVEIN in;
    HWAVEOUT out;
    HANDLE ready; /* input completion event; owned until waveInClose succeeds */
    bool stopped;
    WAVEHDR buffers[4];
    unsigned cursor, prepared, channels, bytes;
    uint32_t previous;
    uint64_t wraps;
    bool queued[4];
} agi_stream;
static __declspec(thread) agi_stream agi_audio[2];

static agi_stream *agi_stream_get(int64_t id) {
    if (id > 0) for (int i=0; i<2; i++)
        if (agi_audio[i].id == id) return &agi_audio[i];
    return NULL;
}

static int64_t agi_io_audio_stop(int64_t id) {
    agi_stream *s = agi_stream_get(id);
    if (!s) return -1;
    MMRESULT rc = s->in ? waveInReset(s->in) : waveOutReset(s->out);
    if (!rc) {
        s->stopped = true;
        s->previous = 0;
        s->wraps = 0;
        s->cursor = 0;
        memset(s->queued,0,sizeof s->queued);
    }
    return rc;
}

static int64_t agi_io_audio_close(int64_t id) {
    agi_stream *s = agi_stream_get(id);
    if (!s || agi_io_audio_stop(id)) return -1;
    while (s->prepared) {
        WAVEHDR *b = &s->buffers[s->prepared-1];
        MMRESULT rc = s->in ? waveInUnprepareHeader(s->in,b,sizeof *b)
                            : waveOutUnprepareHeader(s->out,b,sizeof *b);
        if (rc) return -1;
        s->prepared--;
    }
    if (s->in ? waveInClose(s->in) : waveOutClose(s->out)) return -1;
    if (s->ready) CloseHandle(s->ready);
    for (int i=0; i<4; i++) {
        if (s->buffers[i].lpData) {
            SecureZeroMemory(s->buffers[i].lpData, s->bytes);
            free(s->buffers[i].lpData);
        }
    }
    memset(s,0,sizeof *s);
    return 0;
}

/* Called on worker exit if the owning worker did not close its streams. */
#define AGI_AUDIO_THREAD_CLEANUP 1
static bool agi_audio_cleanup_thread(void) {
    bool ok = true;
    for (int i=0; i<2; i++)
        if (agi_audio[i].id && agi_io_audio_close(agi_audio[i].id)) ok = false;
    return ok;
}

static int64_t agi_open_pcm(bool input,int64_t rate,int64_t channels,int64_t frames) {
    agi_stream *s = &agi_audio[input ? 0 : 1];
    if (s->id || rate < 8000 || rate > 192000 || channels < 1 ||
        channels > 2 || frames < 1 || frames > rate) return -1;
    int64_t id = agi_next_handle(input ? 0 : 1);
    if (id < 1) return -1;
    WAVEFORMATEX fmt = {0};
    fmt.wFormatTag = WAVE_FORMAT_PCM;
    fmt.nChannels = (WORD)channels;
    fmt.nSamplesPerSec = (DWORD)rate;
    fmt.wBitsPerSample = 16;
    fmt.nBlockAlign = (WORD)(2*channels);
    fmt.nAvgBytesPerSec = fmt.nSamplesPerSec * fmt.nBlockAlign;
    if (input) {
        s->ready = CreateEventW(NULL,FALSE,FALSE,NULL);
        if (!s->ready) return -1;
    }
    MMRESULT rc = input ? waveInOpen(&s->in,WAVE_MAPPER,&fmt,(DWORD_PTR)s->ready,0,CALLBACK_EVENT)
                        : waveOutOpen(&s->out,WAVE_MAPPER,&fmt,0,0,CALLBACK_NULL);
    if (rc) {
        if (s->ready) CloseHandle(s->ready);
        memset(s,0,sizeof *s);
        return -1;
    }
    s->channels = (unsigned)channels;
    s->bytes = (unsigned)(frames*channels*2);
    s->id = id;
    for (int i=0; i<4; i++) {
        WAVEHDR *b = &s->buffers[i];
        b->lpData = (char *)calloc(1,s->bytes);
        if (!b->lpData) goto fail;
        b->dwBufferLength = s->bytes;
        rc = input ? waveInPrepareHeader(s->in,b,sizeof *b)
                   : waveOutPrepareHeader(s->out,b,sizeof *b);
        if (rc) goto fail;
        s->prepared++;
        if (input && waveInAddBuffer(s->in,b,sizeof *b)) goto fail;
    }
    /* Discard the open notification before capture starts. Never reset the
     * event between checking WHDR_DONE and waiting: that loses notifications. */
    if (input && (!ResetEvent(s->ready) || waveInStart(s->in))) goto fail;
    return s->id;
fail:
    agi_io_audio_close(s->id);
    return -1;
}

static int64_t agi_io_audio_open_input(int64_t r,int64_t c,int64_t n) {
    return agi_open_pcm(true,r,c,n);
}
static int64_t agi_io_audio_open_output(int64_t r,int64_t c,int64_t n) {
    return agi_open_pcm(false,r,c,n);
}
static int64_t agi_io_audio_read_nonblocking(int64_t id,agi_list_f64 dst) {
    agi_stream *s = agi_stream_get(id);
    if (!s || !s->in || s->stopped || !dst.data || dst.length < s->bytes/2) return -1;
    WAVEHDR *b = &s->buffers[s->cursor];
    if (!(b->dwFlags & WHDR_DONE)) return 0;
    if (b->dwBytesRecorded > s->bytes || b->dwBytesRecorded % (2*s->channels)) return -1;
    unsigned n = b->dwBytesRecorded/2;
    for (unsigned j=0; j<n; j++) dst.data[j] = ((int16_t *)b->lpData)[j];
    b->dwBytesRecorded = 0;
    if (waveInAddBuffer(s->in,b,sizeof *b)) return -1;
    s->cursor = (s->cursor+1)%4;
    return n/s->channels;
}
/* A bounded event wait prevents legacy polling loops starving the WinMM
 * worker. A notification can be stale or spurious, so recheck the ring and
 * recompute the remaining time using the monotonic clock. */
static int64_t agi_io_audio_wait_frames(int64_t id,agi_list_f64 dst,int64_t timeout_ms) {
    if (timeout_ms < 0 || timeout_ms > 0xfffffffeLL) return -1;
    agi_stream *s = agi_stream_get(id);
    int64_t result = agi_io_audio_read_nonblocking(id,dst);
    if (result != 0 || timeout_ms == 0) return result;
    int64_t start = agi_io_monotonic_ns();
    int64_t budget = timeout_ms * 1000000LL;
    for (;;) {
        int64_t remaining = budget - (agi_io_monotonic_ns() - start);
        if (remaining <= 0) return 0;
        DWORD wait = WaitForSingleObject(s->ready,(DWORD)((remaining + 999999)/1000000));
        if (wait != WAIT_OBJECT_0 && wait != WAIT_TIMEOUT) return -1;
        result = agi_io_audio_read_nonblocking(id,dst);
        if (result != 0 || wait == WAIT_TIMEOUT) return result;
    }
}
static int64_t agi_io_audio_read_frames(int64_t id,agi_list_f64 dst) {
    return agi_io_audio_wait_frames(id,dst,1);
}
static int64_t agi_io_audio_write_frames(int64_t id,agi_list_f64 src) {
    agi_stream *s = agi_stream_get(id);
    if (!s || !s->out || src.length != s->bytes/2) return -1;
    WAVEHDR *b = &s->buffers[s->cursor];
    if (s->queued[s->cursor] && !(b->dwFlags & WHDR_DONE)) return 0;
    for (size_t j=0; j<src.length; j++) {
        double v = src.data[j];
        if (!(v>=-32768 && v<=32767)) return -1;
        ((int16_t *)b->lpData)[j] = (int16_t)v;
    }
    if (waveOutWrite(s->out,b,sizeof *b)) return -1;
    s->queued[s->cursor] = true;
    s->cursor = (s->cursor+1)%4;
    return (int64_t)(src.length/s->channels);
}
static int64_t agi_io_audio_position(int64_t id) {
    agi_stream *s = agi_stream_get(id);
    if (!s) return -1;
    MMTIME t = {0};
    t.wType = TIME_SAMPLES;
    MMRESULT rc = s->in ? waveInGetPosition(s->in,&t,sizeof t)
                        : waveOutGetPosition(s->out,&t,sizeof t);
    if (rc || t.wType != TIME_SAMPLES) return -1;
    if (t.u.sample < s->previous) s->wraps += 4294967296ULL;
    s->previous = t.u.sample;
    return (int64_t)(s->wraps + s->previous);
}
static bool agi_io_voice_storage_available(void) {return true;}
static agi_list_f64 agi_protect_bytes(const char *scope,agi_list_f64 x,bool seal) {
    size_t n = strlen(scope);
    if (!n || n > UINT32_MAX || !x.length || x.length > UINT32_MAX)
        agi_io_fail("invalid voice storage input");
    DATA_BLOB salt = {(DWORD)n,(BYTE *)scope}, data = {0}, out = {0};
    data.cbData = (DWORD)x.length;
    data.pbData = (BYTE *)malloc(x.length);
    if (!data.pbData) agi_io_fail("voice storage allocation");
    for (size_t i=0; i<x.length; i++) data.pbData[i] = agi_io_byte(x.data[i]);
    BOOL ok = seal ? CryptProtectData(&data,NULL,&salt,NULL,NULL,CRYPTPROTECT_UI_FORBIDDEN,&out)
                   : CryptUnprotectData(&data,NULL,&salt,NULL,NULL,CRYPTPROTECT_UI_FORBIDDEN,&out);
    SecureZeroMemory(data.pbData,x.length);
    free(data.pbData);
    if (!ok) agi_io_fail("voice storage protection failed");
    agi_list_f64 y = agi_io_list(out.cbData);
    for (DWORD i=0; i<out.cbData; i++) y.data[i] = out.pbData[i];
    SecureZeroMemory(out.pbData,out.cbData);
    LocalFree(out.pbData);
    return y;
}
#else
static int64_t agi_io_audio_open_input(int64_t r,int64_t c,int64_t n) {(void)r;(void)c;(void)n;return -1;}
static int64_t agi_io_audio_open_output(int64_t r,int64_t c,int64_t n) {(void)r;(void)c;(void)n;return -1;}
static int64_t agi_io_audio_read_frames(int64_t h,agi_list_f64 d) {(void)h;(void)d;return -1;}
static int64_t agi_io_audio_read_nonblocking(int64_t h,agi_list_f64 d) {(void)h;(void)d;return -1;}
static int64_t agi_io_audio_wait_frames(int64_t h,agi_list_f64 d,int64_t t) {(void)h;(void)d;(void)t;return -1;}
static int64_t agi_io_audio_write_frames(int64_t h,agi_list_f64 d) {(void)h;(void)d;return -1;}
static int64_t agi_io_audio_stop(int64_t h) {(void)h;return -1;}
static int64_t agi_io_audio_position(int64_t h) {(void)h;return -1;}
static int64_t agi_io_audio_close(int64_t h) {(void)h;return -1;}
static bool agi_io_voice_storage_available(void) {return false;}
static agi_list_f64 agi_protect_bytes(const char *scope,agi_list_f64 x,bool seal) {
    (void)scope; (void)x; (void)seal;
    agi_io_fail("Windows DPAPI unavailable");
    return agi_io_list(0);
}
#endif
static agi_list_f64 agi_io_voice_seal(const char *scope,agi_list_f64 x) {
    return agi_protect_bytes(scope,x,true);
}
static agi_list_f64 agi_io_voice_unseal(const char *scope,agi_list_f64 x) {
    return agi_protect_bytes(scope,x,false);
}
