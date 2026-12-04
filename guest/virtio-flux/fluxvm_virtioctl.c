// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define FLUXVM_IOC_MAGIC 0xF5
struct fluxvm_bulk_test { uint32_t length; uint8_t value; uint8_t op; uint8_t reserved[2]; uint32_t crc32; };
#define FLUXVM_IOC_BULK_TEST _IOWR(FLUXVM_IOC_MAGIC, 1, struct fluxvm_bulk_test)

static int call_json(const char *dev, const char *json) {
    int fd = open(dev, O_RDWR | O_CLOEXEC); char buf[1<<20]; ssize_t n;
    if (fd < 0) { perror(dev); return 1; }
    if (write(fd, json, strlen(json)) < 0) { perror("write"); close(fd); return 1; }
    n = read(fd, buf, sizeof(buf)-1); if (n < 0) { perror("read"); close(fd); return 1; }
    buf[n] = 0; puts(buf); close(fd); return 0;
}

static uint32_t crc32_of(const uint8_t *p, size_t n) {
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < n; i++) {
        crc ^= p[i];
        for (int b = 0; b < 8; b++) crc = (crc >> 1) ^ ((crc & 1) ? 0xedb88320u : 0);
    }
    return ~crc;
}

static int ask(int fd, const char *json, char *reply, size_t size) {
    ssize_t n;
    if (write(fd, json, strlen(json)) < 0 || (n = read(fd, reply, size - 1)) < 0) { perror("/dev/fluxvm"); return 1; }
    reply[n] = 0;
    if (!strstr(reply, "\"ok\":true")) { fprintf(stderr, "host refused: %s\n", reply); return 1; }
    return 0;
}

/* Both directions through the shared region: the host checksums what the guest wrote, the guest checks what the host wrote. */
static int shm_test(size_t length) {
    char json[256], reply[4096], want[16];
    size_t offset = 8192;
    if (length < 1 || length > (4u << 20) - offset) { fprintf(stderr, "length must be 1..%u\n", (4u << 20) - 8192); return 2; }
    int shm = open("/dev/fluxvm-shm", O_RDWR | O_CLOEXEC), ctl = open("/dev/fluxvm", O_RDWR | O_CLOEXEC);
    if (shm < 0 || ctl < 0) { perror("/dev/fluxvm-shm"); return 1; }
    uint8_t *p = mmap(NULL, 4u << 20, PROT_READ | PROT_WRITE, MAP_SHARED, shm, 0);
    if (p == MAP_FAILED) { perror("mmap"); return 1; }
    for (size_t i = 0; i < length; i++) p[offset + i] = (uint8_t)(i * 131 + 7);
    __sync_synchronize();
    snprintf(json, sizeof(json), "{\"version\":1,\"request_id\":\"shm\",\"operation\":\"shm-crc32\",\"payload\":{\"offset\":\"%zu\",\"length\":\"%zu\"}}", offset, length);
    if (ask(ctl, json, reply, sizeof(reply))) return 1;
    snprintf(want, sizeof(want), "%08x", crc32_of(p + offset, length));
    if (!strstr(reply, want)) { fprintf(stderr, "host checksum differs from %s: %s\n", want, reply); return 1; }
    snprintf(json, sizeof(json), "{\"version\":1,\"request_id\":\"shm\",\"operation\":\"shm-fill\",\"payload\":{\"offset\":\"%zu\",\"length\":\"%zu\",\"value\":\"165\"}}", offset, length);
    if (ask(ctl, json, reply, sizeof(reply))) return 1;
    __sync_synchronize();
    for (size_t i = 0; i < length; i++)
        if (p[offset + i] != 165) { fprintf(stderr, "byte %zu is %u, not the host's 165\n", i, p[offset + i]); return 1; }
    printf("shared memory verified both ways: bytes=%zu guest-write crc32=%s\n", length, want);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s ping|capabilities|stats|echo TEXT|bulk-test|bulk-zero-test|bulk-copy-test|bulk-crc-test [bytes] [value]|shm-test [bytes]\n", argv[0]);
        return 2;
    }
    if (!strcmp(argv[1], "shm-test"))
        return shm_test(argc > 2 ? strtoul(argv[2], 0, 0) : 1 << 20);
    if (!strcmp(argv[1], "ping"))
        return call_json("/dev/fluxvm", "{\"version\":1,\"request_id\":\"cli\",\"operation\":\"ping\"}");
    if (!strcmp(argv[1], "capabilities"))
        return call_json("/dev/fluxvm", "{\"version\":1,\"request_id\":\"cli\",\"operation\":\"capabilities\"}");
    if (!strcmp(argv[1], "stats"))
        return call_json("/dev/fluxvm", "{\"version\":1,\"request_id\":\"cli\",\"operation\":\"stats\"}");
    if (!strcmp(argv[1], "echo") && argc == 3) {
        char *json = malloc(strlen(argv[2]) + 160);
        if (!json) return 1;
        /* Test helper only: reject characters that would need JSON escaping. */
        if (strpbrk(argv[2], "\\\"") != NULL) { fprintf(stderr, "echo text may not contain quote/backslash\n"); free(json); return 2; }
        sprintf(json, "{\"version\":1,\"request_id\":\"cli\",\"operation\":\"echo\",\"payload\":{\"text\":\"%s\"}}", argv[2]);
        int r = call_json("/dev/fluxvm", json); free(json); return r;
    }
    static const struct { const char *name; uint8_t op; const char *what; } bulk[] = {
        { "bulk-test", 0, "fill" }, { "bulk-zero-test", 1, "zero" },
        { "bulk-copy-test", 2, "copy" }, { "bulk-crc-test", 3, "crc32" },
    };
    for (unsigned i = 0; i < sizeof(bulk) / sizeof(bulk[0]); i++) {
        if (strcmp(argv[1], bulk[i].name)) continue;
        struct fluxvm_bulk_test t = { .length = argc > 2 ? strtoul(argv[2],0,0) : 65536,
                                      .value = argc > 3 ? strtoul(argv[3],0,0) : 0x5a,
                                      .op = bulk[i].op };
        int fd = open("/dev/fluxvm-bulk", O_RDWR | O_CLOEXEC);
        if (fd < 0) { perror("/dev/fluxvm-bulk"); return 1; }
        if (ioctl(fd, FLUXVM_IOC_BULK_TEST, &t) < 0) { perror("FLUXVM_IOC_BULK_TEST"); close(fd); return 1; }
        printf("bulk %s verified: bytes=%u value=%u crc32=%08x\n", bulk[i].what, t.length, t.value, t.crc32);
        close(fd); return 0;
    }
    fprintf(stderr, "unknown command\n"); return 2;
}
