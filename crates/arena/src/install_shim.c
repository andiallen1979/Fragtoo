#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/types.h>
#include <sys/xattr.h>
#include <unistd.h>

static int (*next_chown)(const char *, uid_t, gid_t);
static int (*next_lchown)(const char *, uid_t, gid_t);
static int (*next_fchown)(int, uid_t, gid_t);
static int (*next_fchownat)(int, const char *, uid_t, gid_t, int);
static int (*next_mknod)(const char *, mode_t, dev_t);
static int (*next_mknodat)(int, const char *, mode_t, dev_t);
static int (*next_setxattr)(const char *, const char *, const void *, size_t, int);
static int (*next_lsetxattr)(const char *, const char *, const void *, size_t, int);
static int (*next_fsetxattr)(int, const char *, const void *, size_t, int);

__attribute__((constructor))
static void resolve_symbols(void) {
    next_chown = dlsym(RTLD_NEXT, "chown");
    next_lchown = dlsym(RTLD_NEXT, "lchown");
    next_fchown = dlsym(RTLD_NEXT, "fchown");
    next_fchownat = dlsym(RTLD_NEXT, "fchownat");
    next_mknod = dlsym(RTLD_NEXT, "mknod");
    next_mknodat = dlsym(RTLD_NEXT, "mknodat");
    next_setxattr = dlsym(RTLD_NEXT, "setxattr");
    next_lsetxattr = dlsym(RTLD_NEXT, "lsetxattr");
    next_fsetxattr = dlsym(RTLD_NEXT, "fsetxattr");
}

static int fd_path(int fd, char *out, size_t out_len) {
    char proc[64];
    ssize_t n;
    snprintf(proc, sizeof(proc), "/proc/self/fd/%d", fd);
    n = readlink(proc, out, out_len - 1);
    if (n < 0 || (size_t)n >= out_len - 1) return -1;
    out[n] = '\0';
    if (strstr(out, " (deleted)") != NULL) {
        errno = ENOENT;
        return -1;
    }
    return 0;
}

static int is_under_root(const char *root, const char *path) {
    size_t n = strlen(root);
    if (strncmp(root, path, n) != 0) return 0;
    return path[n] == '/' || path[n] == '\0';
}

/* Resolve a pathname's existing parent, but do not follow the final
 * component unless follow_final is true. Returns 1 when it resolves beneath
 * D, 0 when it is outside D/unresolvable, and -1 on an internal error. */
static int resolve_image_path(const char *path, int dirfd, int follow_final,
                              int require_existing, char *absolute,
                              size_t absolute_len, char *relative,
                              size_t relative_len) {
    const char *image_env = getenv("D");
    char image[PATH_MAX], candidate[PATH_MAX], base[PATH_MAX];
    char parent[PATH_MAX], full[PATH_MAX], resolved[PATH_MAX];
    char fd_base[PATH_MAX];
    char *slash, *basename;
    struct stat st;
    int n;

    if (image_env == NULL || image_env[0] != '/') return 0;
    if (realpath(image_env, image) == NULL) return 0;
    if (path == NULL || path[0] == '\0') return 0;

    if (path[0] == '/') {
        if (snprintf(candidate, sizeof(candidate), "%s", path) >= (int)sizeof(candidate)) return 0;
    } else {
        if (dirfd == AT_FDCWD) {
            if (getcwd(base, sizeof(base)) == NULL) return 0;
        } else {
            if (fd_path(dirfd, fd_base, sizeof(fd_base)) != 0) return 0;
            if (snprintf(base, sizeof(base), "%s", fd_base) >= (int)sizeof(base)) return 0;
        }
        n = snprintf(candidate, sizeof(candidate), "%s/%s", base, path);
        if (n < 0 || n >= (int)sizeof(candidate)) return 0;
    }

    /* Strip trailing slashes, preserving '/'. */
    n = (int)strlen(candidate);
    while (n > 1 && candidate[n - 1] == '/') candidate[--n] = '\0';

    slash = strrchr(candidate, '/');
    if (slash == NULL) return 0;
    basename = slash + 1;
    if (basename[0] == '\0') return 0;
    if (slash == candidate) {
        parent[0] = '/';
        parent[1] = '\0';
    } else {
        size_t parent_len = (size_t)(slash - candidate);
        if (parent_len >= sizeof(parent)) return 0;
        memcpy(parent, candidate, parent_len);
        parent[parent_len] = '\0';
    }

    if (realpath(parent, resolved) == NULL) return 0;
    if (snprintf(full, sizeof(full), "%s%s%s",
                 resolved,
                 strcmp(resolved, "/") == 0 ? "" : "/",
                 basename) >= (int)sizeof(full)) return 0;

    if (follow_final && realpath(full, absolute) != NULL) {
        /* Existing symlink targets must also remain inside D. */
    } else {
        if (snprintf(absolute, absolute_len, "%s", full) >= (int)absolute_len) return 0;
    }

    if (!is_under_root(image, absolute) || strcmp(image, absolute) == 0) {
        /* chown of D itself is still allowed, but it has no relative sidecar path. */
        if (!(strcmp(image, absolute) == 0 && require_existing)) return 0;
    }
    if (require_existing) {
        int ok = follow_final ? stat(absolute, &st) : lstat(absolute, &st);
        if (ok != 0) return 0;
    } else {
        if (!is_under_root(image, absolute) || strcmp(image, absolute) == 0) return 0;
        if (lstat(absolute, &st) == 0) {
            errno = EEXIST;
            return -1;
        }
        if (errno != ENOENT) return -1;
    }

    if (strcmp(image, absolute) == 0) {
        relative[0] = '.';
        relative[1] = '\0';
        return 1;
    }
    const char *rel = absolute + strlen(image) + 1;
    if (strlen(rel) >= relative_len) return 0;
    if (snprintf(relative, relative_len, "%s", rel) >= (int)relative_len) return 0;
    return 1;
}

static int json_quote(const char *source, char *target, size_t target_len) {
    static const char hex[] = "0123456789abcdef";
    size_t at = 0;
    if (target_len < 3) return -1;
    target[at++] = '"';
    for (const unsigned char *p = (const unsigned char *)source; *p; ++p) {
        unsigned char ch = *p;
        if (ch == '"' || ch == '\\') {
            if (at + 2 >= target_len) return -1;
            target[at++] = '\\';
            target[at++] = (char)ch;
        } else if (ch < 0x20) {
            if (at + 6 >= target_len) return -1;
            target[at++] = '\\';
            target[at++] = 'u';
            target[at++] = '0';
            target[at++] = '0';
            target[at++] = hex[ch >> 4];
            target[at++] = hex[ch & 15];
        } else {
            if (at + 1 >= target_len) return -1;
            target[at++] = (char)ch;
        }
    }
    if (at + 2 > target_len) return -1;
    target[at++] = '"';
    target[at] = '\0';
    return 0;
}

static int sidecar_fd(void) {
    const char *value = getenv("ARENA_INSTALL_SIDECAR_FD");
    char *end = NULL;
    long fd;
    if (value == NULL || value[0] == '\0') return -1;
    errno = 0;
    fd = strtol(value, &end, 10);
    if (errno != 0 || end == value || *end != '\0' || fd < 0 || fd > INT_MAX) return -1;
    return (int)fd;
}

static int emit_record(const char *json) {
    int fd = sidecar_fd();
    size_t length = strlen(json);
    size_t written = 0;
    if (fd < 0 || length > 8190) {
        errno = EBADF;
        return -1;
    }
    if (flock(fd, LOCK_EX) != 0) return -1;
    while (written < length) {
        ssize_t n = write(fd, json + written, length - written);
        if (n < 0) {
            int saved = errno;
            flock(fd, LOCK_UN);
            errno = saved;
            return -1;
        }
        written += (size_t)n;
    }
    if (write(fd, "\n", 1) != 1) {
        int saved = errno;
        flock(fd, LOCK_UN);
        errno = saved;
        return -1;
    }
    if (flock(fd, LOCK_UN) != 0) return -1;
    return 0;
}

static int emit_device(const char *path, mode_t mode, dev_t device) {
    char quoted[PATH_MAX * 2 + 8];
    char record[PATH_MAX * 2 + 256];
    if (json_quote(path, quoted, sizeof(quoted)) != 0) {
        errno = ENAMETOOLONG;
        return -1;
    }
    int n = snprintf(record, sizeof(record),
        "{\"kind\":\"device\",\"version\":1,\"path\":%s,\"mode\":%u,\"major\":%llu,\"minor\":%llu}",
        quoted, (unsigned int)mode,
        (unsigned long long)major(device),
        (unsigned long long)minor(device));
    if (n < 0 || (size_t)n >= sizeof(record)) {
        errno = ENAMETOOLONG;
        return -1;
    }
    return emit_record(record);
}

static int emit_capability(const char *path, const void *value, size_t size) {
    static const char hex[] = "0123456789abcdef";
    char quoted[PATH_MAX * 2 + 8];
    char record[PATH_MAX * 2 + 256];
    char value_hex[64];
    if ((size != 20 && size != 24) || size * 2 + 1 > sizeof(value_hex)) {
        errno = EINVAL;
        return -1;
    }
    if (json_quote(path, quoted, sizeof(quoted)) != 0) {
        errno = ENAMETOOLONG;
        return -1;
    }
    const unsigned char *bytes = value;
    for (size_t i = 0; i < size; ++i) {
        value_hex[i * 2] = hex[bytes[i] >> 4];
        value_hex[i * 2 + 1] = hex[bytes[i] & 15];
    }
    value_hex[size * 2] = '\0';
    int n = snprintf(record, sizeof(record),
        "{\"kind\":\"capability\",\"version\":1,\"path\":%s,\"value_hex\":\"%s\"}",
        quoted, value_hex);
    if (n < 0 || (size_t)n >= sizeof(record)) {
        errno = ENAMETOOLONG;
        return -1;
    }
    return emit_record(record);
}

static int capture_chown(const char *path, int dirfd, int follow_final) {
    char absolute[PATH_MAX], relative[PATH_MAX];
    return resolve_image_path(path, dirfd, follow_final, 1,
                              absolute, sizeof(absolute),
                              relative, sizeof(relative));
}

static int capture_mknod(const char *path, int dirfd, mode_t mode, dev_t device) {
    char absolute[PATH_MAX], relative[PATH_MAX];
    int inside = resolve_image_path(path, dirfd, 0, 0,
                                     absolute, sizeof(absolute),
                                     relative, sizeof(relative));
    if (inside != 1) return inside;
    mode_t mask = umask(0);
    umask(mask);
    mode &= ~mask;
    return emit_device(relative, mode, device) == 0 ? 1 : -1;
}

static int capture_xattr(const char *path, int dirfd, int follow_final,
                         const char *name, const void *value, size_t size) {
    char absolute[PATH_MAX], relative[PATH_MAX];
    if (name == NULL || strcmp(name, "security.capability") != 0) return 0;
    if (resolve_image_path(path, dirfd, follow_final, 1,
                           absolute, sizeof(absolute),
                           relative, sizeof(relative)) != 1) return 0;
    return emit_capability(relative, value, size) == 0 ? 1 : -1;
}

int chown(const char *path, uid_t owner, gid_t group) {
    int captured = capture_chown(path, AT_FDCWD, 1);
    if (captured == 1) return 0;
    if (next_chown == NULL) { errno = ENOSYS; return -1; }
    return next_chown(path, owner, group);
}

int lchown(const char *path, uid_t owner, gid_t group) {
    int captured = capture_chown(path, AT_FDCWD, 0);
    if (captured == 1) return 0;
    if (next_lchown == NULL) { errno = ENOSYS; return -1; }
    return next_lchown(path, owner, group);
}

int fchown(int fd, uid_t owner, gid_t group) {
    char path[PATH_MAX];
    int captured = -1;
    if (fd_path(fd, path, sizeof(path)) == 0) captured = capture_chown(path, AT_FDCWD, 1);
    if (captured == 1) return 0;
    if (next_fchown == NULL) { errno = ENOSYS; return -1; }
    return next_fchown(fd, owner, group);
}

int fchownat(int dirfd, const char *path, uid_t owner, gid_t group, int flags) {
    char fd_target[PATH_MAX];
    const char *target = path;
    int follow_final = (flags & AT_SYMLINK_NOFOLLOW) == 0;
    if ((flags & AT_EMPTY_PATH) && path != NULL && path[0] == '\0') {
        if (fd_path(dirfd, fd_target, sizeof(fd_target)) == 0) target = fd_target;
    }
    int captured = capture_chown(target, dirfd, follow_final);
    if (captured == 1) return 0;
    if (next_fchownat == NULL) { errno = ENOSYS; return -1; }
    return next_fchownat(dirfd, path, owner, group, flags);
}

int mknod(const char *path, mode_t mode, dev_t device) {
    mode_t kind = mode & S_IFMT;
    if (kind == S_IFCHR || kind == S_IFBLK) {
        int captured = capture_mknod(path, AT_FDCWD, mode, device);
        if (captured == 1) return 0;
        if (captured == -1) return -1;
    }
    if (next_mknod == NULL) { errno = ENOSYS; return -1; }
    return next_mknod(path, mode, device);
}

int mknodat(int dirfd, const char *path, mode_t mode, dev_t device) {
    mode_t kind = mode & S_IFMT;
    if (kind == S_IFCHR || kind == S_IFBLK) {
        int captured = capture_mknod(path, dirfd, mode, device);
        if (captured == 1) return 0;
        if (captured == -1) return -1;
    }
    if (next_mknodat == NULL) { errno = ENOSYS; return -1; }
    return next_mknodat(dirfd, path, mode, device);
}

int setxattr(const char *path, const char *name, const void *value, size_t size, int flags) {
    int captured = capture_xattr(path, AT_FDCWD, 1, name, value, size);
    if (captured == 1) return 0;
    if (captured == -1) return -1;
    if (next_setxattr == NULL) { errno = ENOSYS; return -1; }
    return next_setxattr(path, name, value, size, flags);
}

int lsetxattr(const char *path, const char *name, const void *value, size_t size, int flags) {
    int captured = capture_xattr(path, AT_FDCWD, 0, name, value, size);
    if (captured == 1) return 0;
    if (captured == -1) return -1;
    if (next_lsetxattr == NULL) { errno = ENOSYS; return -1; }
    return next_lsetxattr(path, name, value, size, flags);
}

int fsetxattr(int fd, const char *name, const void *value, size_t size, int flags) {
    char path[PATH_MAX];
    int captured = 0;
    if (fd_path(fd, path, sizeof(path)) == 0) {
        captured = capture_xattr(path, AT_FDCWD, 1, name, value, size);
    }
    if (captured == 1) return 0;
    if (captured == -1) return -1;
    if (next_fsetxattr == NULL) { errno = ENOSYS; return -1; }
    return next_fsetxattr(fd, name, value, size, flags);
}
