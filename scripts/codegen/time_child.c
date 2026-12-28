/* Linux child wall time in nanoseconds and maximum RSS in KiB. */
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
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

int main(int argc, char **argv)
{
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
    while (wait4(child, &status, 0, &usage) < 0) {
        if (errno != EINTR)
            return 2;
    }
    int64_t end = now();
    if (end <= start || usage.ru_maxrss <= 0 || !WIFEXITED(status))
        return 2;
    if (WEXITSTATUS(status) != 0)
        return WEXITSTATUS(status);
    FILE *out = fopen(argv[1], "w");
    if (!out)
        return 2;
    int written = fprintf(out, "%" PRId64 " %ld\n", end - start, usage.ru_maxrss);
    return fclose(out) || written < 0 ? 2 : 0;
}
