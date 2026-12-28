/* sys_memory(field): memory sizes in bytes, or -1 when the field is unknown or
 * the system does not report it. Embedded only in programs that call it.
 *   0 physical memory installed        1 physical memory available now
 *   2 this process's resident memory   3 this process's peak resident memory
 *   4 this process's private memory (committed on Windows, anonymous
 *     resident on Linux, physical footprint on macOS) */
#if defined(_WIN32)
#include <psapi.h>
#elif defined(__APPLE__)
#include <mach/mach.h>
#include <sys/sysctl.h>
#include <sys/resource.h>
#endif

#if defined(__linux__)
/* "Key:   1234 kB" from a /proc file, in bytes; -1 when absent. */
static int64_t agi_sysmem_proc_kb(const char *path, const char *key) {
    FILE *f = fopen(path, "r");
    if (!f) return -1;
    char line[256];
    size_t k = strlen(key);
    int64_t out = -1;
    while (fgets(line, sizeof line, f)) {
        if (strncmp(line, key, k) == 0 && line[k] == ':') {
            long long kb = 0;
            if (sscanf(line + k + 1, " %lld", &kb) == 1 && kb >= 0 && kb <= INT64_MAX / 1024)
                out = (int64_t)kb * 1024;
            break;
        }
    }
    fclose(f);
    return out;
}
#endif

static int64_t agi_io_sys_memory(int64_t field) {
    if (field < 0 || field > 4) return -1;
#if defined(_WIN32)
    if (field <= 1) {
        MEMORYSTATUSEX ms;
        ms.dwLength = sizeof ms;
        if (!GlobalMemoryStatusEx(&ms)) return -1;
        unsigned long long v = field == 0 ? ms.ullTotalPhys : ms.ullAvailPhys;
        return v > (unsigned long long)INT64_MAX ? INT64_MAX : (int64_t)v;
    }
    PROCESS_MEMORY_COUNTERS_EX pc;
    memset(&pc, 0, sizeof pc);
    pc.cb = sizeof pc;
    if (!K32GetProcessMemoryInfo(GetCurrentProcess(), (PROCESS_MEMORY_COUNTERS *)&pc, sizeof pc))
        return -1;
    if (field == 2) return (int64_t)pc.WorkingSetSize;
    if (field == 3) return (int64_t)pc.PeakWorkingSetSize;
    return (int64_t)pc.PrivateUsage;
#elif defined(__linux__)
    switch (field) {
    case 0: return agi_sysmem_proc_kb("/proc/meminfo", "MemTotal");
    case 1: return agi_sysmem_proc_kb("/proc/meminfo", "MemAvailable");
    case 2: return agi_sysmem_proc_kb("/proc/self/status", "VmRSS");
    case 3: return agi_sysmem_proc_kb("/proc/self/status", "VmHWM");
    default: return agi_sysmem_proc_kb("/proc/self/status", "RssAnon");
    }
#elif defined(__APPLE__)
    if (field == 0) {
        uint64_t total = 0;
        size_t len = sizeof total;
        if (sysctlbyname("hw.memsize", &total, &len, NULL, 0) != 0) return -1;
        return total > (uint64_t)INT64_MAX ? INT64_MAX : (int64_t)total;
    }
    if (field == 1) {
        vm_statistics64_data_t vm;
        mach_msg_type_number_t n = HOST_VM_INFO64_COUNT;
        vm_size_t page = 0;
        if (host_page_size(mach_host_self(), &page) != KERN_SUCCESS) return -1;
        if (host_statistics64(mach_host_self(), HOST_VM_INFO64, (host_info64_t)&vm, &n) != KERN_SUCCESS)
            return -1;
        return (int64_t)(((uint64_t)vm.free_count + vm.inactive_count + vm.purgeable_count) * page);
    }
    if (field == 3) {
        struct rusage ru;
        if (getrusage(RUSAGE_SELF, &ru) != 0) return -1;
        return (int64_t)ru.ru_maxrss; /* bytes on macOS */
    }
    task_vm_info_data_t info;
    mach_msg_type_number_t n = TASK_VM_INFO_COUNT;
    if (task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &n) != KERN_SUCCESS) return -1;
    return field == 2 ? (int64_t)info.resident_size : (int64_t)info.phys_footprint;
#else
    return -1;
#endif
}
