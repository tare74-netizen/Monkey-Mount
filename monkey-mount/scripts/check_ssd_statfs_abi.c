/*
 * Verify the exact statfs prefix consumed by the Rust CONTROL runtime.
 * Compile against the PS5 payload SDK, never the Linux host headers.
 */
#include <sys/param.h>
#include <sys/mount.h>
#include <stddef.h>
#include <stdint.h>

_Static_assert(sizeof(void *) == 8, "Unexpected pointer ABI");

_Static_assert(sizeof(struct statfs) <= 4096,
               "statfs exceeds Rust buffer");

_Static_assert(_Alignof(struct statfs) <= 16,
               "statfs exceeds Rust alignment");

_Static_assert(offsetof(struct statfs, f_bsize) == 16,
               "Unexpected f_bsize offset");

_Static_assert(offsetof(struct statfs, f_blocks) == 32,
               "Unexpected f_blocks offset");

_Static_assert(offsetof(struct statfs, f_bavail) == 48,
               "Unexpected f_bavail offset");

_Static_assert(sizeof(((struct statfs *)0)->f_bsize) == 8,
               "Unexpected f_bsize width");

_Static_assert(sizeof(((struct statfs *)0)->f_blocks) == 8,
               "Unexpected f_blocks width");

_Static_assert(sizeof(((struct statfs *)0)->f_bavail) == 8,
               "Unexpected f_bavail width");

typedef __typeof__(((struct statfs *)0)->f_bavail) available_type;

_Static_assert((available_type)-1 < 0,
               "f_bavail must be signed");

static int (*const checked_fstatfs_signature)(
    int, struct statfs *
) = fstatfs;
