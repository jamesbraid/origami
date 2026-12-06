/* SPDX-License-Identifier: BSD-3-Clause */
#include <aaudio/AAudio.h>
#include <inttypes.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <time.h>

#define RATE 48000
#define FRAMES (RATE * 3)
#define CHUNK 480
#define DEADLINE_NS INT64_C(10000000000)

static int64_t now_ns(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) {
        return -1;
    }
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(void)
{
    AAudioStreamBuilder *builder = NULL;
    AAudioStream *stream = NULL;
    int16_t samples[CHUNK * 2];
    int32_t written = 0;
    int result = 1;
    int64_t start = now_ns();
    aaudio_result_t rc;

    if (start < 0) {
        perror("clock_gettime");
        return 1;
    }
    rc = AAudio_createStreamBuilder(&builder);
    if (rc != AAUDIO_OK) {
        fprintf(stderr, "create builder: %s\n", AAudio_convertResultToText(rc));
        return 1;
    }
    AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setChannelCount(builder, 2);
    AAudioStreamBuilder_setSampleRate(builder, RATE);
    rc = AAudioStreamBuilder_openStream(builder, &stream);
    AAudioStreamBuilder_delete(builder);
    if (rc != AAUDIO_OK) {
        fprintf(stderr, "open stream: %s\n", AAudio_convertResultToText(rc));
        return 1;
    }
    if (AAudioStream_getSampleRate(stream) != RATE ||
        AAudioStream_getChannelCount(stream) != 2 ||
        AAudioStream_getFormat(stream) != AAUDIO_FORMAT_PCM_I16) {
        fprintf(stderr, "unexpected AAudio stream format\n");
        goto out;
    }
    rc = AAudioStream_requestStart(stream);
    if (rc != AAUDIO_OK) {
        fprintf(stderr, "start stream: %s\n", AAudio_convertResultToText(rc));
        goto out;
    }
    while (written < FRAMES) {
        int64_t now = now_ns();
        if (now < 0 || now - start >= DEADLINE_NS) {
            fprintf(stderr, "write timed out after %d frames\n", written);
            goto out;
        }
        int count = FRAMES - written < CHUNK ? FRAMES - written : CHUNK;
        for (int i = 0; i < count; i++) {
            int16_t value = (int16_t)(12000.0 * sin(2.0 * 3.141592653589793 * 440.0 * (written + i) / RATE));
            samples[2 * i] = value;
            samples[2 * i + 1] = value;
        }
        rc = AAudioStream_write(stream, samples, count, 100000000);
        if (rc < 0) {
            fprintf(stderr, "write: %s\n", AAudio_convertResultToText(rc));
            goto out;
        }
        written += rc;
    }
    for (;;) {
        int64_t read = AAudioStream_getFramesRead(stream);
        if (read < 0) {
            fprintf(stderr, "read position: %" PRId64 "\n", read);
            goto out;
        }
        if (read >= written) {
            break;
        }
        int64_t now = now_ns();
        if (now < 0 || now - start >= DEADLINE_NS) {
            fprintf(stderr, "drain timed out: wrote %d, read %" PRId64 "\n", written, AAudioStream_getFramesRead(stream));
            goto out;
        }
        const struct timespec pause = { .tv_nsec = 10000000 };
        nanosleep(&pause, NULL);
    }
    printf("AAudio 440 Hz stereo: wrote %d frames, read %" PRId64 "\n", written, AAudioStream_getFramesRead(stream));
    result = 0;
out:
    AAudioStream_requestStop(stream);
    AAudioStream_close(stream);
    return result;
}
