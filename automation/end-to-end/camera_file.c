// Stands in for v4l2loopback devices: LD_PRELOAD it with CAMERA_FILE=<how the fifos' paths start> and give the app --device <fifo>.
// The app's V4L2 calls on those fifos succeed. Each S_FMT puts a header in front of the frames that follow, so a reader knows their size.
// A write is a whole picture, as with the driver: a pipe would mix those of two streams that change places.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <linux/videodev2.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static pthread_mutex_t whole[16] = {[0 ... 15] = PTHREAD_MUTEX_INITIALIZER};

// The lock of the camera this is, or NULL
static pthread_mutex_t *is_camera(int fd) {
    const char *start = getenv("CAMERA_FILE");
    char link[32], path[256];
    struct stat got;
    if (!start || fstat(fd, &got) || !S_ISFIFO(got.st_mode)) return NULL;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t length = readlink(link, path, sizeof path - 1);
    return length > 0 && !strncmp(path, start, strlen(start)) ? &whole[got.st_ino % 16] : NULL;
}

ssize_t write(int fd, const void *data, size_t size) {
    static ssize_t (*real)(int, const void *, size_t);
    if (!real) real = dlsym(RTLD_NEXT, "write");
    int before = errno;
    pthread_mutex_t *camera = is_camera(fd);
    errno = before;
    if (!camera) return real(fd, data, size);
    pthread_mutex_lock(camera);
    size_t done = 0;
    while (done < size) {
        ssize_t more = real(fd, (const char *)data + done, size - done);
        if (more > 0) done += more;
        else if (errno != EINTR) break;
    }
    pthread_mutex_unlock(camera);
    return done ? (ssize_t)done : -1;
}

int ioctl(int fd, unsigned long request, ...) {
    static int (*real)(int, unsigned long, ...);
    if (!real) real = dlsym(RTLD_NEXT, "ioctl");
    va_list rest;
    va_start(rest, request);
    void *arg = va_arg(rest, void *);
    va_end(rest);
    if (_IOC_TYPE(request) != 'V' || !is_camera(fd)) return real(fd, request, arg);
    if (request == VIDIOC_S_FMT) {
        const struct v4l2_pix_format *pix = &((struct v4l2_format *)arg)->fmt.pix;
        char header[64] = {0};
        snprintf(header, sizeof header, "TELESCOPE-CAMERA %u %u %.4s %u\n", pix->width, pix->height, (const char *)&pix->pixelformat, pix->sizeimage);
        return write(fd, header, sizeof header) == sizeof header ? 0 : -1;
    }
    if (request == VIDIOC_S_PARM) return 0;
    // No usage events, which is what drivers before 0.13 answer
    errno = ENOTTY;
    return -1;
}
