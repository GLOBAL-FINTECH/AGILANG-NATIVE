/* Ends the program with a message. A kernel has nowhere to go: it stops. */
static void agi_fail(const char *message) {
#ifdef AGILANG_KERNEL
    (void)message;
    for (;;) __asm__ volatile("cli; hlt");
#else
    fprintf(stderr, "AGILANG native error: %s\n", message);
    exit(2);
#endif
}
#define agi_error_kind ""
#define agi_error_message ""
