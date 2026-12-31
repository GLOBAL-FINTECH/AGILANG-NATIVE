#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>

#define _WIN32 1
#define __declspec(x) _Thread_local
typedef struct { double *data; size_t length,capacity; bool owns_data; } agi_list_f64;
static int64_t clock_ns;
static int64_t agi_io_monotonic_ns(void) { return clock_ns; }
static void agi_io_fail(const char *msg) { (void)msg; abort(); }
static unsigned char agi_io_byte(double x) { return (unsigned char)x; }
static agi_list_f64 agi_io_list(size_t n) { (void)n; return (agi_list_f64){0}; }
#include "../../src/failing.h"
#include "../../src/handle_ids.h"
#include "../../src/audio_.h"

static int events,devices,input_devices,waits,fail_stage,mode;
static DWORD last_wait;
enum { FAIL_OPEN=1, FAIL_PREPARE, FAIL_ADD, FAIL_START, FAIL_EVENT };
enum { COMPLETE=1, STALE_THEN_COMPLETE, TIMEOUT_ONLY, WAIT_ERROR };
HANDLE CreateEventW(void *a,BOOL manual,BOOL initial,void *name) {
    (void)a;(void)name; assert(!manual && !initial);
    if (fail_stage == FAIL_EVENT) return NULL;
    events++;
    return malloc(1);
}
BOOL ResetEvent(HANDLE h) { assert(h); return TRUE; }
BOOL CloseHandle(HANDLE h) { assert(h && events>0 && input_devices==0); events--; free(h); return TRUE; }
DWORD WaitForSingleObject(HANDLE h,DWORD ms) {
    assert(h && events); waits++; last_wait=ms;
    if (mode == WAIT_ERROR) return WAIT_FAILED;
    if (mode == TIMEOUT_ONLY) { clock_ns += (int64_t)ms*1000000; return WAIT_TIMEOUT; }
    if (mode == STALE_THEN_COMPLETE) { mode=COMPLETE; return WAIT_OBJECT_0; }
    WAVEHDR *b=&agi_audio[0].buffers[agi_audio[0].cursor];
    b->dwFlags |= WHDR_DONE;
    b->dwBytesRecorded=b->dwBufferLength;
    ((int16_t *)b->lpData)[0]=123;
    return WAIT_OBJECT_0;
}
MMRESULT waveInOpen(HWAVEIN *p,unsigned m,WAVEFORMATEX *f,DWORD_PTR event,DWORD_PTR i,DWORD flags) {
    (void)m;(void)f;(void)i; assert(event && flags==CALLBACK_EVENT);
    if(fail_stage==FAIL_OPEN) return 1;
    devices++; input_devices++; *p=(void *)1; return 0;
}
MMRESULT waveOutOpen(HWAVEOUT *p,unsigned m,WAVEFORMATEX *f,DWORD_PTR event,DWORD_PTR i,DWORD flags) {
    (void)m;(void)f;(void)i; assert(!event && flags==CALLBACK_NULL);
    devices++; *p=(void *)2; return 0;
}
MMRESULT waveInPrepareHeader(HWAVEIN d,WAVEHDR *b,unsigned n) {
    (void)d;(void)b;(void)n; return fail_stage==FAIL_PREPARE;
}
MMRESULT waveOutPrepareHeader(HWAVEOUT d,WAVEHDR *b,unsigned n) { return waveInPrepareHeader(d,b,n); }
MMRESULT waveInUnprepareHeader(HWAVEIN d,WAVEHDR *b,unsigned n) { (void)d;(void)b;(void)n;return 0; }
MMRESULT waveOutUnprepareHeader(HWAVEOUT d,WAVEHDR *b,unsigned n) { return waveInUnprepareHeader(d,b,n); }
MMRESULT waveInAddBuffer(HWAVEIN d,WAVEHDR *b,unsigned n) {
    (void)d;(void)n; b->dwFlags &= ~WHDR_DONE;return fail_stage==FAIL_ADD;
}
MMRESULT waveOutWrite(HWAVEOUT d,WAVEHDR *b,unsigned n) { return waveInAddBuffer(d,b,n); }
MMRESULT waveInStart(HWAVEIN d) { (void)d;return fail_stage==FAIL_START; }
MMRESULT waveInReset(HWAVEIN d) { (void)d;return 0; }
MMRESULT waveOutReset(HWAVEOUT d) { return waveInReset(d); }
MMRESULT waveInClose(HWAVEIN d) { (void)d;assert(devices>0 && input_devices>0);devices--;input_devices--;return 0; }
MMRESULT waveOutClose(HWAVEOUT d) { (void)d;assert(devices>0);devices--;return 0; }
MMRESULT waveInGetPosition(HWAVEIN d,MMTIME *t,unsigned n) { (void)d;(void)n;t->u.sample=320;return 0; }
MMRESULT waveOutGetPosition(HWAVEOUT d,MMTIME *t,unsigned n) { return waveInGetPosition(d,t,n); }
int main(void) {
    double data[320]={0};
    agi_list_f64 dst={data,320,320,false};
    for (fail_stage=FAIL_OPEN;fail_stage<=FAIL_EVENT;fail_stage++) {
        assert(agi_io_audio_open_input(16000,1,320)==-1);
        assert(!events && !devices && !agi_audio[0].id);
    }
    fail_stage=0;
    assert(agi_io_audio_open_input(0,1,320)==-1);
    for (int i=0;i<50;i++) {
        int64_t mic=agi_io_audio_open_input(16000,1,320);
        assert(mic>0 && events==1 && devices==1);
        waits=0;
        assert(!agi_io_audio_read_nonblocking(mic,dst) && waits==0);
        assert(!agi_io_audio_wait_frames(mic,dst,0) && waits==0);
        assert(agi_io_audio_wait_frames(mic,dst,-1)==-1 && waits==0);
        assert(agi_io_audio_wait_frames(mic,dst,0xffffffffLL)==-1 && waits==0);
        mode=TIMEOUT_ONLY;
        assert(!agi_io_audio_read_frames(mic,dst) && waits==1 && last_wait==1);
        mode=STALE_THEN_COMPLETE; waits=0;
        assert(agi_io_audio_wait_frames(mic,dst,20)==320 && waits==2 && data[0]==123);
        mode=COMPLETE;
        for(int n=0;n<12;n++) assert(agi_io_audio_wait_frames(mic,dst,20)==320);
        WAVEHDR *b=&agi_audio[0].buffers[agi_audio[0].cursor];
        b->dwFlags|=WHDR_DONE;b->dwBytesRecorded=640;
        waits=0;
        assert(agi_io_audio_read_frames(mic,dst)==320 && waits==0);
        mode=WAIT_ERROR;
        assert(agi_io_audio_wait_frames(mic,dst,20)==-1);
        assert(agi_io_audio_stop(mic)==0 && agi_io_audio_read_frames(mic,dst)==-1);
        assert(agi_io_audio_close(mic)==0 && !events && !devices);
    }
    int64_t speaker=agi_io_audio_open_output(16000,1,320);
    assert(speaker>0 && !events && agi_io_audio_write_frames(speaker,dst)==320);
    int64_t mic=agi_io_audio_open_input(16000,1,320);
    assert(mic>0 && devices==2 && events==1);
    mode=COMPLETE;
    assert(agi_io_audio_wait_frames(mic,dst,20)==320);
    assert(agi_io_audio_close(mic)==0 && devices==1 && !events);
    assert(agi_io_audio_close(speaker)==0 && !devices);
    puts("PASS: mock WinMM events, timeout, stale notification, fast path, failure cleanup, ring and 50 cycles");
    return 0;
}
