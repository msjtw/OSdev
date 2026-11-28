/* Real process/pipe probe: adoption must precede the grandchild's release. */
typedef unsigned long word;
static long sc(word n, word x, word y, word z) {
    register word a0 __asm__("a0") = x;
    register word a1 __asm__("a1") = y;
    register word a2 __asm__("a2") = z;
    register word a3 __asm__("a3") = n == 95 ? 4 : 0;
    register word a4 __asm__("a4") = 0;
    register word a7 __asm__("a7") = n;
    __asm__ volatile("ecall" : "+r"(a0) : "r"(a1), "r"(a2),
        "r"(a3), "r"(a4), "r"(a7) : "memory");
    return (long)a0;
}
static void done(int status) {
    sc(93, status, 0, 0);
    for (;;) {}
}
static void check(int condition) { if (!condition) done(1); }
void _start(void) {
    int go[2], result[2];
    unsigned char info[128];
    char byte = 0;
    check(sc(59, (word)go, 0, 0) == 0);
    check(sc(59, (word)result, 0, 0) == 0);
    long child = sc(220, 17, 0, 0);
    check(child >= 0);
    if (child == 0) {
        long grandchild = sc(220, 17, 0, 0);
        check(grandchild >= 0);
        if (grandchild != 0) done(0);
        check(sc(63, go[0], (word)&byte, 1) == 1);
        byte = sc(173, 0, 0, 0) == 1;
        check(sc(64, result[1], (word)&byte, 1) == 1);
        done(0);
    }
    check(sc(95, 0, 0, (word)info) == 0);
    check(sc(64, go[1], (word)&byte, 1) == 1);
    check(sc(63, result[0], (word)&byte, 1) == 1);
    check(byte == 1);
    const char marker[] = "INIT_ORPHAN_OK\n";
    check(sc(64, 1, (word)marker, sizeof(marker)-1) == sizeof(marker)-1);
    done(0);
}
