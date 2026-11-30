/* The untracked half of the runtime's allocation interface.
 *
 * These are the only calls to libc's allocator left in the runtime. Keeping
 * them in one translation unit is the point: an audit can prove that no other
 * runtime source allocates outside the interface, and the tracked entry points
 * in the header keep their own live-block accounting for program-owned values.
 */
#include "yashy_runtime.h"

void *yashy_os_malloc(size_t size) {
    return malloc(size);
}

void *yashy_os_calloc(size_t count, size_t size) {
    return calloc(count, size);
}

void *yashy_os_realloc(void *ptr, size_t size) {
    return realloc(ptr, size);
}

void yashy_os_free(void *ptr) {
    free(ptr);
}
