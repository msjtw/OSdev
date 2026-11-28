typedef unsigned long word;
static long sc(word n, word x, word y, word z, word w) {
    register word a0 __asm__("a0") = x, a1 __asm__("a1") = y;
    register word a2 __asm__("a2") = z, a3 __asm__("a3") = w;
    register word a4 __asm__("a4") = 0, a7 __asm__("a7") = n;
    __asm__ volatile("ecall" : "+r"(a0) : "r"(a1), "r"(a2), "r"(a3), "r"(a4), "r"(a7) : "memory");
    return (long)a0;
}
static void done(int code) { sc(93, code, 0, 0, 0); for (;;) {} }
static void check(int yes) { if (!yes) done(1); }
static unsigned char bytes[4096];
void _start(void) {
    for (int child = 0; child < 2; ++child) {
        long pid = sc(220, 17, 0, 0, 0);
        check(pid >= 0);
        if (pid == 0) {
            long fd = sc(56, (word)-100, (word)"/pattern", 0, 0);
            check(fd >= 0);
            for (word pass = 0; pass < 2; ++pass) {
                check(sc(62, fd, 0, 0, 0) == 0);
                word offset = 0;
                while (offset < 65536) {
                    long n = sc(63, fd, (word)bytes, sizeof(bytes), 0);
                    check(n > 0 && (word)n <= 65536 - offset);
                    for (word j = 0; j < (word)n; ++j) {
                        word i = offset + j;
                        check(bytes[j] == ((i * 37 + i / 512) & 255));
                    }
                    offset += n;
                }
                check(sc(63, fd, (word)bytes, 1, 0) == 0);
            }
            done(0);
        }
    }
    int info[32];
    for (int i = 0; i < 2; ++i) {
        check(sc(95, 0, 0, (word)info, 4) == 0);
        check(info[2] == 1 && info[5] == 0);
    }
    const char marker[] = "BLK030_READERS_OK\n";
    check(sc(64, 1, (word)marker, sizeof(marker)-1, 0) == sizeof(marker)-1);
    done(0);
}
