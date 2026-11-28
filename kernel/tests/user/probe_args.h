/* Test-only raw ELF entry: preserve the initial stack before a C prologue. */
void probe_main(unsigned long *stack) __attribute__((noreturn));
__attribute__((naked, noreturn)) void _start(void) {
    __asm__ volatile("mv a0, sp\nj probe_main");
}
static unsigned long probe_pid(unsigned long *stack, unsigned long index) {
    if (index >= stack[0]) return 0;
    const char *p = (const char *)stack[index + 1];
    unsigned long value = 0;
    if (!*p) return 0;
    for (; *p; ++p) {
        if (*p < '0' || *p > '9' || value > (0xffffffffUL - (*p - '0')) / 10)
            return 0;
        value = value * 10 + *p - '0';
    }
    return value;
}
