/* Ends the program with a message. */
static void agi_fail(const char *message) {
    fprintf(stderr, "AGILANG native error: %s\n", message);
    exit(2);
}
#define agi_error_kind ""
#define agi_error_message ""
