/* Linux child wall time in nanoseconds and maximum RSS in KiB. */
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int64_t now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t) != 0)
        return -1;
    return INT64_C(1000000000) * t.tv_sec + t.tv_nsec;
}

/* wait4 can report a larger descendant. Sample the coordinator separately
 * while it is alive. VmHWM is cumulative but the last sample can miss exit. */
static long peak_kib(pid_t pid)
{
    char path[64], line[128];
    snprintf(path, sizeof(path), "/proc/%ld/status", (long)pid);
    FILE *status = fopen(path, "r");
    if (!status)
        return 0;
    long peak = 0;
    while (fgets(line, sizeof(line), status))
        if (sscanf(line, "VmHWM: %ld kB", &peak) == 1)
            break;
    fclose(status);
    return peak;
}

int main(int argc, char **argv)
{
    int sample = argc > 1 && strcmp(argv[1], "--sample-parent") == 0;
    if (sample) {
        argv++;
        argc--;
    }
    if (argc < 3)
        return 2;
    int64_t start = now();
    if (start < 0)
        return 2;
    pid_t child = fork();
    if (child < 0)
        return 2;
    if (child == 0) {
        execv(argv[2], argv + 2);
        perror("execv");
        _exit(127);
    }
    struct rusage usage;
    int status;
    long peak = 0;
    for (;;) {
        pid_t result = wait4(child, &status, sample ? WNOHANG : 0, &usage);
        if (result == child)
            break;
        if (result < 0) {
            if (errno == EINTR)
                continue;
            return 2;
        }
        long current = peak_kib(child);
        if (current > peak)
            peak = current;
        usleep(1000);
    }
    int64_t end = now();
    if (end <= start || usage.ru_maxrss <= 0 || !WIFEXITED(status))
        return 2;
    if (WEXITSTATUS(status) != 0)
        return WEXITSTATUS(status);
    if (sample && peak <= 0)
        return 2;
    FILE *out = fopen(argv[1], "w");
    if (!out)
        return 2;
    int written = sample
        ? fprintf(out, "%" PRId64 " %ld %ld\n", end - start, usage.ru_maxrss, peak)
        : fprintf(out, "%" PRId64 " %ld\n", end - start, usage.ru_maxrss);
    return fclose(out) || written < 0 ? 2 : 0;
}
