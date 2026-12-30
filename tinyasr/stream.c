// Streaming recognition from the existing wake microphone, no audio device here.
#include "tinyasr.h"
#include <stdio.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

int main(int argc, char **argv) {
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    int reuse = argc == 3 && !strcmp(argv[2], "--reuse");
    if ((!reuse && argc != 2) || strlen(argv[1]) >= sizeof(addr.sun_path)) return 2;
    strcpy(addr.sun_path, argv[1]);
    for (int i = 3; i < 1024; ++i) close(i);
    FILE *oom = fopen("/proc/self/oom_score_adj", "w");
    if (oom) {
        fputs("1000", oom);
        fclose(oom);
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0 || connect(fd, (struct sockaddr *)&addr, sizeof(addr))) return 3;
    char err[512];
    tinyasr_models *m = tinyasr_load_file("ru.tzf", "vad.onnx", err, sizeof(err));
    if (!m) return 4;
    tinyasr_set_threads(m, 4);
    signal(SIGPIPE, SIG_IGN);
    for (;;) {
        // A new socket isolates PCM, partials and timestamps across dialogues.
        // Do not allocate a decoder or run inference until capture resumes.
        int16_t x[320];
        if (recv(fd, x, sizeof(x), MSG_WAITALL) != sizeof(x)) break;
        tinyasr_session *s = tinyasr_session_new(m, "ru", NULL, 1, 1, err, sizeof(err));
        if (!s) return 5;
        FILE *out = fdopen(dup(fd), "w");
        if (!out) return 6;
        float y[320];
        do {
            for (size_t i = 0; i < 320; i++)
                y[i] = x[i] > 4095 ? 1.f : x[i] < -4096 ? -1.f : x[i] / 4096.f;
            const char *result = tinyasr_session_push(s, y, 320);
            if (result && strcmp(result, "[]") &&
                (fprintf(out, "%s\n", result) < 0 || fflush(out))) break;
        } while (recv(fd, x, sizeof(x), MSG_WAITALL) == sizeof(x));
        fclose(out);
        tinyasr_session_free(s);
        close(fd);
        if (!reuse) break;
        fd = socket(AF_UNIX, SOCK_STREAM, 0);
        if (fd < 0 || connect(fd, (struct sockaddr *)&addr, sizeof(addr))) break;
    }
    tinyasr_free(m);
    return 0;
}
