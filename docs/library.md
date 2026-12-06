# C, C++ and Python callers

A Yashy library is an ordinary native library: `yashyc build` can emit a shared
object or a static archive, and `--header` writes the C declarations from the
same checked functions the backend emitted. The C ABI is the contract; there is
no generated wrapper to keep in sync.

```text
yashyc build lib.ya --emit=cdylib --header lib.h -o libdemo.so
yashyc build lib.ya --emit=staticlib --header lib.h
```

On Windows the shared object is `libdemo.dll` and the archive is
`lib<stem>.lib`. A library target needs no `main`.

## What is exported

Only a top-level `pub fn` whose parameter and result types have a C
representation is exported. The header names the rest in a comment rather than
guessing:

```c
/* Not exported (no C-compatible signature): parse, no_c_type */
```

The exported symbol is `yashy_fn_<name>`, the same symbol the backend emits.
The generated header carries `YASHY_ABI_VERSION`, an `extern "C"` guard, the
`yashy_str` layout and the ownership marker on every declaration:

- `YASHY_OWNED` — the caller owns one reference and releases it.
- `YASHY_BORROWED` — the caller must not release it.

## Strings cross by value

A `string` is a `yashy_str` struct, and both a parameter and a result are passed
by value. The struct matches the runtime layout exactly, including the inline
buffer used by short strings:

```c
typedef struct {
    int64_t refcount;
    int64_t len;
    int64_t cap;
    char *data;
    char inline_bytes[YASHY_STR_INLINE_CAP + 1];
} yashy_str;
```

A string of 23 bytes or fewer keeps its bytes in `inline_bytes`, and `cap` is
`YASHY_STR_INLINE` (`-2`); a longer string has `cap >= 0` and points `data` at
its bytes. Read a string through `yashy_str_len` and `yashy_str_byte_at`, not by
assuming `data` is always the buffer:

```c
for (long long i = 0; i < yashy_str_len(&s); i++) {
    putchar((int)yashy_str_byte_at(&s, i));
}
```

A returned string is owned; release it with `yashy_str_release_value(&s)`. A string
parameter is a borrowed header: the callee must not release the caller's
reference. A literal has `refcount == -1` and is never freed, so releasing a
returned literal is a no-op.

## A C caller

```c
#include <stdio.h>
#include "lib.h"

int main(void) {
    printf("%lld\n", (long long)yashy_fn_twice(21));
    yashy_str s = yashy_fn_greeting();
    for (long long i = 0; i < yashy_str_len(&s); i++) {
        putchar((int)yashy_str_byte_at(&s, i));
    }
    putchar('\n');
    yashy_str_release_value(&s);
    return 0;
}
```

Link the caller against the static archive with the same target the compiler
used, plus the runtime's platform libraries. The archive already contains the
runtime, so one file is enough:

```text
clang --target=x86_64-pc-windows-gnu caller.c libmathx.lib -lws2_32 -lbcrypt -o caller
clang caller.c libmathx.a -lpthread -ldl -lm -o caller
```

## A C++ caller

The header opens and closes an `extern "C"` block, so a C++ translation unit
gets the C linkage the symbols were emitted with:

```cpp
#include <iostream>
#include "lib.h"

int main() {
    std::cout << yashy_fn_twice(21) << "\n";
    yashy_str s = yashy_fn_greeting();
    for (long long i = 0; i < yashy_str_len(&s); i++) {
        std::cout << static_cast<char>(yashy_str_byte_at(&s, i));
    }
    std::cout << "\n";
    yashy_str_release_value(&s);
}
```

## Python through `ctypes`

A shared object loads like any other native library. Declare the argument and
result types; a by-value struct is a `ctypes.Structure` when you need to read
one:

```python
import ctypes

lib = ctypes.CDLL("./libdemo.so")
lib.yashy_fn_twice.restype = ctypes.c_int64
lib.yashy_fn_twice.argtypes = [ctypes.c_int64]
print(lib.yashy_fn_twice(21))
```

For a returned string, declare the `yashy_str` structure and call
`yashy_str_len`/`yashy_str_byte_at`; do not read `data` directly.

## The interop matrix

[docs/interop-matrix.md](interop-matrix.md) lists each direction, the types
that cross, who owns them, and the test that proves the row. It is generated
from those tests by `cargo test -p yashy-driver --test docs`, so a host is
never claimed on a build alone.

## Tests

`crates/yashy-driver/tests/library.rs` pins the header and the archive.
`crates/yashy-driver/tests/library_interop.rs` builds a library, links a C and a
C++ caller against it, and loads the shared object from Python with `ctypes`.
The C++ test skips on a host with no C++ driver; Python is part of the test
suite.
