typedef unsigned long word;
static long call(word n, word x, word y, word z, word w, word v) {
    register word a0 __asm__("a0") = x, a1 __asm__("a1") = y;
    register word a2 __asm__("a2") = z, a3 __asm__("a3") = w;
    register word a4 __asm__("a4") = v, a7 __asm__("a7") = n;
    __asm__ volatile("ecall" : "+r"(a0) : "r"(a1), "r"(a2), "r"(a3), "r"(a4), "r"(a7) : "memory");
    return (long)a0;
}
#define SC(n,x,y,z) call(n,x,y,z,0,0)
#define CHECK(x) do { if (!(x)) exit_(__LINE__); } while (0)
static void exit_(int code) { SC(93, code, 0, 0); for (;;) {} }
static long open_(const char *name, word flags) { return call(56, -100, (word)name, flags, 0600, 0); }
static long write_(long fd, const void *buf, word size) { return SC(64, fd, (word)buf, size); }
static long read_(long fd, void *buf, word size) { return SC(63, fd, (word)buf, size); }
static void wait_child(void) {
    int info[32];
    CHECK(call(95, 0, 0, (word)info, 4, 0) == 0);
    CHECK(info[2] == 1 && info[5] == 0);
}
static unsigned char payload[64 * 4096];
struct vector { const void *base; word len; };
static void append_records(int child) {
    char byte = child ? 'b' : 'a';
    struct vector record[] = {{&byte, 1}, {&byte, 1}, {"\n", 1}};
    long fd = open_("/records", 0x441);
    CHECK(fd >= 0);
    for (int i = 0; i < 12; ++i)
        CHECK(SC(66, fd, (word)record, 3) == 3);
    exit_(0);
}
static void overwrite(void) {
    long fd = open_("/overwrites", 0xc2);
    CHECK(fd >= 0);
    for (word i = 0; i < 3 * 4096; ++i) payload[i] = 'A';
    CHECK(write_(fd, payload, 3 * 4096) == 3 * 4096);
    CHECK(SC(62, fd, 7, 0) == 7 && write_(fd, "Z", 1) == 1);
    CHECK(SC(62, fd, 4095, 0) == 4095 && write_(fd, "YZ", 2) == 2);
    CHECK(SC(62, fd, 0, 0) == 0 && read_(fd, payload, 3 * 4096 + 1) == 3 * 4096);
    for (word i = 0; i < 3 * 4096; ++i) {
        char expected = i == 7 || i == 4096 ? 'Z' : (i == 4095 ? 'Y' : 'A');
        CHECK(payload[i] == expected);
    }
    CHECK(SC(57, fd, 0, 0) == 0);
}

void _start(void) {
    overwrite();
    long fd = open_("/checks", 0xc2);
    CHECK(fd >= 0);
    CHECK(open_("/checks", 0xc2) == -17);
    CHECK(open_("/missing/file", 0x41) == -2);
    CHECK(open_("/checks/file", 0x41) == -20);
    CHECK(open_("/missing/", 0x41) == -2);
    CHECK(write_(fd, "abc", 3) == 3);
    CHECK(write_(fd, (void *)-1, 0) == 0);
    CHECK(SC(62, fd, 0, 1) == 3);
    long dup = SC(23, fd, 0, 0);
    CHECK(dup >= 0 && write_(dup, "d", 1) == 1);
    long child = call(220, 17, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (!child) { CHECK(write_(fd, "e", 1) == 1); exit_(0); }
    wait_child();
    CHECK(SC(62, fd, 0, 1) == 5);

    int descriptors[64];
    int count = 0;
    while (count < 64) {
        long slot = open_("/checks", 0);
        if (slot < 0) { CHECK(slot == -24); break; }
        descriptors[count++] = slot;
    }
    CHECK(open_("/checks", 0x201) == -24);
    CHECK(open_("/no-slot", 0x41) == -24);
    for (int i = 0; i < count; ++i) CHECK(SC(57, descriptors[i], 0, 0) == 0);
    CHECK(open_("/no-slot", 0) == -2);
    CHECK(SC(62, fd, 0, 2) == 5);
    long trunc = open_("/checks", 0x201);
    CHECK(trunc >= 0 && SC(62, fd, 0, 2) == 0);
    CHECK(SC(62, trunc, 4097, 0) == 4097);
    CHECK(write_(trunc, "z", 1) == 1);
    CHECK(SC(62, fd, 0, 0) == 0 && read_(fd, payload, 4098) == 4098);
    for (int i = 0; i < 4097; ++i) CHECK(payload[i] == 0);
    CHECK(payload[4097] == 'z');
    unsigned char stat[256] __attribute__((aligned(8)));
    CHECK(call(291, -100, (word)"/checks", 0, 0xfff, (word)stat) == 0);
    CHECK(*(unsigned short *)(stat + 28) == 0100600);
    CHECK(*(unsigned long long *)(stat + 40) == 4098);
    CHECK(*(unsigned long long *)(stat + 48) > 0);
    CHECK(*(unsigned long long *)(stat + 64) == *(unsigned long long *)(stat + 80));
    CHECK(*(unsigned long long *)(stat + 96) == *(unsigned long long *)(stat + 112));
    CHECK(*(unsigned long long *)(stat + 112) >= *(unsigned long long *)(stat + 80));
    for (int i = 0; i < 2; ++i) {
        child = call(220, 17, 0, 0, 0, 0);
        CHECK(child >= 0);
        if (!child) append_records(i);
    }
    wait_child(); wait_child();
    long records = open_("/records", 0);
    CHECK(records >= 0 && read_(records, payload, 73) == 72);
    int a = 0;
    for (int i = 0; i < 72; i += 3) {
        CHECK(payload[i] == payload[i+1] && payload[i+2] == '\n');
        CHECK(payload[i] == 'a' || payload[i] == 'b');
        a += payload[i] == 'a';
    }
    CHECK(a == 12);
    long fill = open_("/user-fill", 0x42);
    CHECK(fill >= 0);
    for (word i = 0; i < sizeof(payload); ++i) payload[i] = 'F';
    long short_count = write_(fill, payload, sizeof(payload));
    CHECK(short_count > 0 && (word)short_count < sizeof(payload));
    CHECK(SC(62, fill, 0, 1) == short_count && write_(fill, "!", 1) == -28);
    exit_(0);
}
