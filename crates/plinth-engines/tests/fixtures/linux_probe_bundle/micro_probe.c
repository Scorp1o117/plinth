// Tiny self-compiled llama-server stand-in for the Linux GPU-probe regression.
// It links libplinth_probe_private_318.so without any RPATH/RUNPATH and answers the
// two probe questions plus --version. Every invocation records its args and the
// child's LD_LIBRARY_PATH beside the executable.
#define _GNU_SOURCE
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

extern const char *probe_device_name(void);
extern int probe_free_mib(void);

static void log_call(int argc, char **argv) {
    char exe[PATH_MAX];
    ssize_t n = readlink("/proc/self/exe", exe, sizeof(exe) - 1);
    if (n <= 0) return;
    exe[n] = '\0';
    char *slash = strrchr(exe, '/');
    if (!slash) return;
    *slash = '\0';
    char path[PATH_MAX];
    if (snprintf(path, sizeof(path), "%s/probe-calls.log", exe) >= (int)sizeof(path)) return;
    FILE *f = fopen(path, "a");
    if (!f) return;
    fprintf(f, "ARGS");
    for (int i = 1; i < argc; i++) fprintf(f, " %s", argv[i]);
    const char *ld = getenv("LD_LIBRARY_PATH");
    fprintf(f, "\nLD %s\nEND\n", ld ? ld : "<unset>");
    fclose(f);
}

int main(int argc, char **argv) {
    log_call(argc, argv);
    if (argc > 1 && strcmp(argv[1], "--version") == 0) {
        printf("version: fixture (build 397, commit 318)\n");
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "--help") == 0) {
        printf("  --list-devices          list available devices\n");
        printf("-dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading\n");
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "--list-devices") == 0) {
        const char *name = probe_device_name();
        int free_mib = probe_free_mib();
        printf("Available devices:\n");
        printf("  CUDA0: %s (16275 MiB, %d MiB free)\n", name, free_mib);
        printf("  CUDA1: %s (16275 MiB, %d MiB free)\n", name, free_mib);
        return 0;
    }
    fprintf(stderr, "unexpected arguments\n");
    return 2;
}
