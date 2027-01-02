// 给 profile_cash.py 使用的 Linux 辅助程序。Python 直接派生的进程在执行导入器之前
// 就可能继承较高的内存峰值。先启动小程序再派生导入器，可减少这部分干扰。
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

// 第一个参数是导入器路径，后续参数原样交给它。峰值写到标准错误，标准输出留给账本。
int main(int argc, char **argv) {
    if (argc < 2) return 2;
    pid_t child = fork();
    if (child < 0) return 3;
    if (!child) {
        execv(argv[1], argv + 1);
        // 只有替换进程映像失败才走到这里，避免再次刷新继承的输出缓冲。
        _exit(127);
    }
    int status;
    struct rusage usage;
    // 信号打断等待时子进程可能仍在运行，继续等待同一进程即可。
    while (wait4(child, &status, 0, &usage) < 0) {
        if (errno != EINTR) return 4;
    }
    if (!WIFEXITED(status)) return 5;
    // Linux 的 ru_maxrss 单位为 KiB。字段名与 Python 端的解析约定保持一致。
    fprintf(stderr, "cli_peak_KiB=%ld\n", usage.ru_maxrss);
    return WEXITSTATUS(status);
}
