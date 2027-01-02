// Optional Linux helper for profile_cash.py. A direct child of Python can
// inherit a pre-exec RSS peak larger than the importer itself.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    pid_t child = fork();
    if (child < 0) return 3;
    if (!child) {
        execv(argv[1], argv + 1);
        _exit(127);
    }
    int status;
    struct rusage usage;
    while (wait4(child, &status, 0, &usage) < 0) {
        if (errno != EINTR) return 4;
    }
    if (!WIFEXITED(status)) return 5;
    fprintf(stderr, "cli_peak_KiB=%ld\n", usage.ru_maxrss);
    return WEXITSTATUS(status);
}
