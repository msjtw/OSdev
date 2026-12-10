typedef unsigned long word;

static long syscall(word n, word x, word y, word z, word w, word v) {
    register word a0 __asm__("a0") = x, a1 __asm__("a1") = y;
    register word a2 __asm__("a2") = z, a3 __asm__("a3") = w;
    register word a4 __asm__("a4") = v, a7 __asm__("a7") = n;
    __asm__ volatile("ecall" : "+r"(a0) : "r"(a1), "r"(a2), "r"(a3), "r"(a4), "r"(a7) : "memory");
    return (long)a0;
}

static int metadata(void) {
    unsigned char stat[256] __attribute__((aligned(8)));
    if (syscall(291, -100, (word)"/durable", 0, 0xfff, (word)stat) != 0)
        return 1;
    const char digits[] = "0123456789abcdef";
    char text[2 * 104 + 1];
    // Link count, owner, mode, inode, size, blocks and four timestamps.
    for (int i = 16; i < 128; ++i) {
        if (i >= 56 && i < 64) continue; // result mask, not inode metadata
        int j = i < 56 ? i - 16 : i - 24;
        text[j * 2] = digits[stat[i] >> 4];
        text[1 + j * 2] = digits[stat[i] & 15];
    }
    text[sizeof(text) - 1] = '\n';
    return syscall(64, 1, (word)text, sizeof(text), 0, 0) != sizeof(text);
}

void entry(word *stack) {
    const char *action = stack[0] == 2 ? (const char *)stack[2] : "";
    int status;
    if (action[0] == 's') {
        long result = syscall(81, 0, 0, 0, 0, 0);
        status = result < 0 ? (int)-result : 0;
    } else {
        status = metadata();
    }
    syscall(93, status, 0, 0, 0, 0);
    for (;;) {}
}

__asm__(".global _start\n_start:\n mv a0, sp\n tail entry\n");
