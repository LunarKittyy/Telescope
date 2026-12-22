// Stands in for a v4l2loopback device: LD_PRELOAD it with CAMERA_FILE=<fifo> and give the app --device <fifo>.
// The app's V4L2 calls on that fifo succeed. Each S_FMT puts a header in front of the frames that follow, so a reader knows their size.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <linux/videodev2.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int is_camera(int fd) {
    const char *path = getenv("CAMERA_FILE");
    struct stat want, got;
    return path && !stat(path, &want) && !fstat(fd, &got) && want.st_dev == got.st_dev && want.st_ino == got.st_ino;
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
