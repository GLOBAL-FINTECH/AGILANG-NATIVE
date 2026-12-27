/* Minimal deterministic WinMM test double. Not a Windows SDK substitute. */
typedef uint32_t DWORD;
typedef uint16_t WORD;
typedef uintptr_t DWORD_PTR;
typedef unsigned char BYTE;
typedef int BOOL;
typedef void *HANDLE;
typedef void *HWAVEIN;
typedef void *HWAVEOUT;
typedef unsigned MMRESULT;
typedef struct {
    WORD wFormatTag,nChannels;
    DWORD nSamplesPerSec,nAvgBytesPerSec;
    WORD nBlockAlign,wBitsPerSample;
} WAVEFORMATEX;
typedef struct { char *lpData; DWORD dwBufferLength,dwBytesRecorded,dwFlags; } WAVEHDR;
typedef struct { unsigned wType; union { DWORD sample; } u; } MMTIME;
#define FALSE 0
#define TRUE 1
#define WAVE_FORMAT_PCM 1
#define WAVE_MAPPER 0
#define CALLBACK_NULL 0
#define CALLBACK_EVENT 1
#define WHDR_DONE 1
#define TIME_SAMPLES 2
#define WAIT_OBJECT_0 0
#define WAIT_TIMEOUT 258
#define WAIT_FAILED 0xffffffffu
#define SecureZeroMemory(p,n) memset(p,0,n)
HANDLE CreateEventW(void *,BOOL,BOOL,void *);
BOOL ResetEvent(HANDLE);
BOOL CloseHandle(HANDLE);
DWORD WaitForSingleObject(HANDLE,DWORD);
MMRESULT waveInOpen(HWAVEIN *,unsigned,WAVEFORMATEX *,DWORD_PTR,DWORD_PTR,DWORD);
MMRESULT waveOutOpen(HWAVEOUT *,unsigned,WAVEFORMATEX *,DWORD_PTR,DWORD_PTR,DWORD);
MMRESULT waveInPrepareHeader(HWAVEIN,WAVEHDR *,unsigned);
MMRESULT waveOutPrepareHeader(HWAVEOUT,WAVEHDR *,unsigned);
MMRESULT waveInUnprepareHeader(HWAVEIN,WAVEHDR *,unsigned);
MMRESULT waveOutUnprepareHeader(HWAVEOUT,WAVEHDR *,unsigned);
MMRESULT waveInAddBuffer(HWAVEIN,WAVEHDR *,unsigned);
MMRESULT waveOutWrite(HWAVEOUT,WAVEHDR *,unsigned);
MMRESULT waveInStart(HWAVEIN);
MMRESULT waveInReset(HWAVEIN);
MMRESULT waveOutReset(HWAVEOUT);
MMRESULT waveInClose(HWAVEIN);
MMRESULT waveOutClose(HWAVEOUT);
MMRESULT waveInGetPosition(HWAVEIN,MMTIME *,unsigned);
MMRESULT waveOutGetPosition(HWAVEOUT,MMTIME *,unsigned);
