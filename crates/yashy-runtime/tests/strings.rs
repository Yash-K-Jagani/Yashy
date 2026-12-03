//! Exercises the runtime's string operations through the same declarations the
//! generated IR calls, so a signature that drifts from the header fails here
//! rather than in a linked Yashy program.
//!
//! A `string` value is a pointer to an `YashyStr` (refcount, len, cap, data) in
//! the runtime and in the IR, so a test builds one the same way the compiler
//! emits one: a header pointing at NUL-terminated bytes. Strings the runtime
//! *produces* come back owned (refcount 1) and are released here, which is what
//! makes these tests exercise the refcount and not just the bytes.

use std::ffi::{c_char, CStr, CString};

use yashy_runtime::YashyStr;

/// A `CString` and the *static* `YashyStr` that points at its bytes.
///
/// The value is `refcount -1`, exactly what a literal is, so releasing it is a
/// no-op and the tests never depend on when it goes away. The bytes are owned
/// by the `CString` and outlive any borrow of the value.
struct Static {
    /// Held only to own the bytes `value.data` points at.
    _bytes: CString,
    value: YashyStr,
}

impl Static {
    fn new(text: &str) -> Self {
        let bytes = CString::new(text).expect("test strings must not contain a NUL byte");
        let len = bytes.as_bytes().len() as i64;
        let value = YashyStr {
            refcount: -1,
            len,
            cap: len,
            data: bytes.as_ptr() as *mut c_char,
            inline_bytes: [0; 24],
        };
        // Moving `bytes` into the struct moves the `CString` handle, not the
        // heap buffer it points at, so `value.data` stays valid.
        Static {
            _bytes: bytes,
            value,
        }
    }

    fn ptr(&self) -> *const YashyStr {
        &self.value
    }
}

/// Read a runtime string back into a Rust `String`.
///
/// Every read goes through this, so a returned null is a test failure rather
/// than undefined behaviour.
unsafe fn read(string: *const YashyStr) -> String {
    assert!(!string.is_null(), "the runtime returned a null string");
    let data = (*string).bytes();
    assert!(!data.is_null(), "a string's data pointer must not be null");
    CStr::from_ptr(data)
        .to_str()
        .expect("the runtime must return valid UTF-8 for these inputs")
        .to_string()
}

#[test]
fn concat_joins_the_operands_in_order() {
    unsafe {
        let a = Static::new("Hello, ");
        let b = Static::new("Yashy!");
        let joined = yashy_runtime::yashy_str_concat(a.ptr(), b.ptr());
        assert_eq!(read(joined), "Hello, Yashy!");
        assert_eq!(yashy_runtime::yashy_str_len(joined), 13);
        assert_eq!(
            (*joined).refcount,
            1,
            "a built string comes back owned by the caller"
        );
        yashy_runtime::yashy_str_release(joined);
    }
}

#[test]
fn append_extends_an_owned_string() {
    unsafe {
        let a = Static::new("Hello");
        let b = Static::new(", Yashy");
        let owned = yashy_runtime::yashy_str_concat(a.ptr(), b.ptr());
        let suffix = Static::new("!");
        let appended = yashy_runtime::yashy_str_append(owned, suffix.ptr());
        assert_eq!(read(appended), "Hello, Yashy!");
        assert_eq!(
            (*appended).refcount,
            1,
            "the caller still owns exactly one reference"
        );
        yashy_runtime::yashy_str_release(appended);
    }
}

#[test]
fn append_into_grows_in_place_instead_of_copying_each_time() {
    // `s = s + piece` lowers to the by-value `_into` form. When that form
    // copied on every call it was quadratic: a 1 MiB hex encode took minutes.
    // A uniquely owned string must grow its buffer, so 10,000 appends allocate
    // only when the capacity doubles, not once per append.
    unsafe {
        let piece = Static::new("ab");
        let mut current: YashyStr = std::mem::zeroed();
        let before = yashy_runtime::yashy_live_allocations_now();
        for _ in 0..10_000 {
            let mut next: YashyStr = std::mem::zeroed();
            yashy_runtime::yashy_str_append_into(&mut next, &current, piece.ptr());
            current = next;
        }
        let after = yashy_runtime::yashy_live_allocations_now();
        assert_eq!(read(&current).len(), 2 * 10_000);
        assert!(
            after - before < 100,
            "append_into allocated {} strings over 10,000 appends; it must grow in place",
            after - before
        );
        yashy_runtime::yashy_str_release_value(&mut current);
    }
}

#[test]
fn append_accepts_the_same_string_twice() {
    // `s = s + s` names one string on both sides. Growing the buffer can move
    // its bytes, so the runtime must copy the second half out before it grows.
    unsafe {
        let a = Static::new("ab");
        let owned = yashy_runtime::yashy_str_concat(a.ptr(), a.ptr());
        let appended = yashy_runtime::yashy_str_append(owned, owned);
        assert_eq!(read(appended), "abababab");
        yashy_runtime::yashy_str_release(appended);
    }
}

#[test]
fn concat_leaves_its_operands_untouched() {
    // The result is a fresh string, so a program that concatenates a literal
    // with itself cannot corrupt the literal's bytes.
    unsafe {
        let a = Static::new("xy");
        let b = Static::new("z");
        let joined = yashy_runtime::yashy_str_concat(a.ptr(), b.ptr());
        assert_eq!(read(joined), "xyz");
        assert_eq!(read(a.ptr()), "xy", "the left operand changed");
        assert_eq!(read(b.ptr()), "z", "the right operand changed");
        yashy_runtime::yashy_str_release(joined);
    }
}

#[test]
fn concat_with_an_empty_string_is_a_copy() {
    unsafe {
        let empty = Static::new("");
        let text = Static::new("abc");
        let right = yashy_runtime::yashy_str_concat(text.ptr(), empty.ptr());
        let left = yashy_runtime::yashy_str_concat(empty.ptr(), text.ptr());
        assert_eq!(read(right), "abc");
        assert_eq!(read(left), "abc");
        yashy_runtime::yashy_str_release(right);
        yashy_runtime::yashy_str_release(left);
    }
}

#[test]
fn concat_treats_null_as_the_empty_string() {
    unsafe {
        let text = Static::new("abc");
        let joined = yashy_runtime::yashy_str_concat(std::ptr::null(), text.ptr());
        assert_eq!(read(joined), "abc");
        yashy_runtime::yashy_str_release(joined);
    }
}

#[test]
fn from_i64_formats_decimal_and_the_extremes() {
    unsafe {
        assert_eq!(read(yashy_runtime::yashy_str_from_i64(0)), "0");
        assert_eq!(read(yashy_runtime::yashy_str_from_i64(-42)), "-42");
        let min = read(yashy_runtime::yashy_str_from_i64(i64::MIN));
        assert_eq!(min, "-9223372036854775808");
        assert_eq!(
            read(yashy_runtime::yashy_str_from_i64(i64::MAX)),
            "9223372036854775807"
        );
    }
}

#[test]
fn from_bool_spells_true_and_false() {
    unsafe {
        assert_eq!(read(yashy_runtime::yashy_str_from_bool(1)), "true");
        assert_eq!(read(yashy_runtime::yashy_str_from_bool(0)), "false");
        // Any non-zero is true, the same reading the IR's `i1` has.
        assert_eq!(read(yashy_runtime::yashy_str_from_bool(7)), "true");
    }
}

#[test]
fn from_char_is_the_one_byte_string() {
    unsafe {
        assert_eq!(read(yashy_runtime::yashy_str_from_char(b'A')), "A");
        // A byte with no ASCII meaning is still one byte of text: the
        // conversion does not encode, escape or reject it.
        let high = yashy_runtime::yashy_str_from_char(0xFF);
        assert_eq!((*high).len, 1);
        let bytes = std::slice::from_raw_parts((*high).bytes() as *const u8, 1);
        assert_eq!(bytes, &[0xFF]);
        assert_eq!((*high).refcount, 1, "a produced string is owned by the caller");
        yashy_runtime::yashy_str_release(high);
    }
}

#[test]
fn char_from_int_keeps_the_whole_byte_range() {
    unsafe {
        assert_eq!(yashy_runtime::yashy_char_from_int(0), 0);
        assert_eq!(yashy_runtime::yashy_char_from_int(65), b'A');
        assert_eq!(yashy_runtime::yashy_char_from_int(255), 0xFF);
    }
}

#[test]
fn debug_char_quotes_and_escapes_the_byte() {
    unsafe {
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(b'A')), "'A'");
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(b'\n')), "'\\n'");
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(b'\0')), "'\\0'");
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(b'\'')), "'\\''");
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(b'\\')), "'\\\\'");
        // A byte with no printable spelling is shown as itself in hex, so the
        // debug form stays typeable as a char literal.
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(0x1b)), "'\\x1b'");
        assert_eq!(read(yashy_runtime::yashy_str_debug_char(0xFF)), "'\\xff'");
    }
}

#[test]
fn from_f64_matches_the_print_format() {
    unsafe {
        // `%.17g` is what `print_f64` writes, so the string form and the printed
        // form of the same number are the same bytes.
        assert_eq!(read(yashy_runtime::yashy_str_from_f64(0.5)), "0.5");
        assert_eq!(read(yashy_runtime::yashy_str_from_f64(1.0)), "1");
        assert_eq!(read(yashy_runtime::yashy_str_from_f64(-2.25)), "-2.25");
    }
}

#[test]
fn the_debug_form_quotes_and_escapes_the_text() {
    // The debug form is what `${s:?}` prints: a string that could be typed
    // back to get the same text. So the quotes are there, the escapes are
    // there, and a byte at or above 0x80 is left alone so that UTF-8 stays
    // readable.
    unsafe {
        let plain = Static::new("abc");
        assert_eq!(read(yashy_runtime::yashy_str_debug(plain.ptr())), "\"abc\"");

        let quoted = Static::new("a\"b");
        assert_eq!(read(yashy_runtime::yashy_str_debug(quoted.ptr())), "\"a\\\"b\"");

        let backslash = Static::new("a\\b");
        assert_eq!(
            read(yashy_runtime::yashy_str_debug(backslash.ptr())),
            "\"a\\\\b\""
        );

        let newline = Static::new("a\nb");
        assert_eq!(read(yashy_runtime::yashy_str_debug(newline.ptr())), "\"a\\nb\"");

        let tab = Static::new("a\tb");
        assert_eq!(read(yashy_runtime::yashy_str_debug(tab.ptr())), "\"a\\tb\"");

        let carriage = Static::new("a\rb");
        assert_eq!(
            read(yashy_runtime::yashy_str_debug(carriage.ptr())),
            "\"a\\rb\""
        );

        // A byte that is not printable and has no short escape becomes
        // `\xNN`, so the output is still text and still unambiguous.
        let control = Static::new("a\u{01}b");
        assert_eq!(
            read(yashy_runtime::yashy_str_debug(control.ptr())),
            "\"a\\x01b\""
        );

        // UTF-8 is copied through unchanged: escaping it would turn readable
        // text into a byte dump.
        let unicode = Static::new("a\u{00e9}b");
        assert_eq!(
            read(yashy_runtime::yashy_str_debug(unicode.ptr())),
            "\"a\u{00e9}b\""
        );

        let empty = Static::new("");
        assert_eq!(read(yashy_runtime::yashy_str_debug(empty.ptr())), "\"\"");
    }
}

#[test]
fn the_debug_form_does_not_touch_its_operand() {
    // The result is a fresh string, so the text that was debugged is still
    // readable afterwards -- which is what lets a program print a value and
    // then keep using it.
    unsafe {
        let text = Static::new("abc");
        let debugged = yashy_runtime::yashy_str_debug(text.ptr());
        assert_eq!(read(debugged), "\"abc\"");
        assert_eq!(read(text.ptr()), "abc", "the operand changed");
        assert_eq!(
            (*debugged).refcount,
            1,
            "a built string comes back owned by the caller"
        );
        yashy_runtime::yashy_str_release(debugged);
    }
}

#[test]
fn len_counts_bytes_not_characters() {
    unsafe {
        let text = Static::new("a\u{00e9}b"); // "aéb": four bytes in UTF-8
        assert_eq!(yashy_runtime::yashy_str_len(text.ptr()), 4);
        assert_eq!(yashy_runtime::yashy_str_len(std::ptr::null()), 0);
    }
}

#[test]
fn len_is_the_stored_count_not_a_scan_for_the_nul() {
    // The representation carries the length, so a string with bytes after the
    // count is measured by the count. This is what makes `string` O(1) to
    // measure and what would let a future slicing operation avoid a scan.
    let mut text = Static::new("abcdef");
    text.value.len = 3;
    let pointer = text.ptr();
    assert_eq!(
        unsafe { yashy_runtime::yashy_str_len(pointer) },
        3,
        "the stored length decides, not the NUL"
    );
}

#[test]
fn byte_at_returns_the_byte_or_zero_out_of_range() {
    unsafe {
        let text = Static::new("abc");
        assert_eq!(yashy_runtime::yashy_str_byte_at(text.ptr(), 0), b'a' as i64);
        assert_eq!(yashy_runtime::yashy_str_byte_at(text.ptr(), 2), b'c' as i64);
        // Out of range, and a negative index, both read as 0 rather than
        // trapping: the language promises a value, not a fault.
        assert_eq!(yashy_runtime::yashy_str_byte_at(text.ptr(), 3), 0);
        assert_eq!(yashy_runtime::yashy_str_byte_at(text.ptr(), 99), 0);
        assert_eq!(yashy_runtime::yashy_str_byte_at(text.ptr(), -1), 0);
    }
}

#[test]
fn eq_compares_bytes_and_null_equals_only_null() {
    unsafe {
        let abc = Static::new("abc");
        let also_abc = Static::new("abc");
        let abd = Static::new("abd");
        let ab = Static::new("ab");
        assert_eq!(yashy_runtime::yashy_str_eq(abc.ptr(), also_abc.ptr()), 1);
        assert_eq!(yashy_runtime::yashy_str_eq(abc.ptr(), abd.ptr()), 0);
        assert_eq!(yashy_runtime::yashy_str_eq(abc.ptr(), ab.ptr()), 0);
        assert_eq!(
            yashy_runtime::yashy_str_eq(std::ptr::null(), std::ptr::null()),
            1
        );
        assert_eq!(yashy_runtime::yashy_str_eq(abc.ptr(), std::ptr::null()), 0);
    }
}

#[test]
fn retain_and_release_are_no_ops_on_a_static_string() {
    // A literal has refcount -1 and no owner, so keeping or dropping a
    // reference must not change it and must never free it. This is the property
    // that lets a binding treat a literal and a built string the same way.
    unsafe {
        let text = Static::new("literal");
        let pointer = text.ptr().cast_mut();
        yashy_runtime::yashy_str_retain(pointer);
        yashy_runtime::yashy_str_release(pointer);
        yashy_runtime::yashy_str_release(pointer);
        assert_eq!(text.value.refcount, -1, "a static string is not counted");
        assert_eq!(read(text.ptr()), "literal", "and it is still alive");
    }
}

#[test]
fn retain_counts_references_and_release_frees_at_zero() {
    // The count tracks owners: a built string starts at 1, each `retain` adds
    // one, and a `release` per owner brings it back to zero, at which point the
    // storage is freed. The last release is deliberately the last touch.
    unsafe {
        let text = Static::new("abc");
        let owned = yashy_runtime::yashy_str_concat(text.ptr(), text.ptr());
        assert_eq!((*owned).refcount, 1);
        assert_eq!(
            yashy_runtime::yashy_str_retain(owned),
            owned,
            "retain returns its argument"
        );
        assert_eq!((*owned).refcount, 2);
        yashy_runtime::yashy_str_release(owned);
        assert_eq!((*owned).refcount, 1, "one owner is left");
        assert_eq!(read(owned), "abcabc", "and the bytes are still there");
        yashy_runtime::yashy_str_release(owned);
    }
}

#[test]
fn building_many_strings_allocates_and_releases_cleanly() {
    // Each result is owned, so releasing it returns the memory. A leak in the
    // allocator or a release that frees twice would show up as a crash or a
    // wrong length long before the loop finished.
    unsafe {
        let piece = Static::new("0123456789");
        let mut total: i64 = 0;
        for _ in 0..2_000 {
            let joined = yashy_runtime::yashy_str_concat(piece.ptr(), piece.ptr());
            total += yashy_runtime::yashy_str_len(joined);
            yashy_runtime::yashy_str_release(joined);
        }
        assert_eq!(total, 2_000 * 20);
    }
}

#[test]
fn concurrent_builders_never_share_bytes() {
    // Every built string is its own allocation, so builders on different
    // threads cannot overwrite one another. Sixteen threads building and
    // releasing strings in a loop is the shape that caught a shared bump
    // allocator when strings were arena-allocated; here it is a regression
    // guard on the per-string allocation staying per-string.
    let builders: Vec<std::thread::JoinHandle<()>> = (0..16)
        .map(|worker| {
            std::thread::spawn(move || {
                let left = Static::new(&format!("left-{worker}-"));
                let right = Static::new(&format!("right-{worker}"));
                let expected = format!("left-{worker}-right-{worker}");
                for _ in 0..200 {
                    let joined = unsafe {
                        yashy_runtime::yashy_str_concat(left.ptr(), right.ptr())
                    };
                    let text = unsafe { read(joined) };
                    assert_eq!(text, expected, "thread {worker} read another's bytes");
                    unsafe { yashy_runtime::yashy_str_release(joined) };
                }
            })
        })
        .collect();
    for builder in builders {
        builder.join().expect("no builder thread may panic");
    }
}

/// A short string keeps its bytes in the header: `cap` is the inline marker and
/// `bytes()` points at the `inline_bytes` field, so building it costs one
/// allocation instead of two.
#[test]
fn a_short_string_keeps_its_bytes_in_the_header() {
    unsafe {
        let text = yashy_runtime::yashy_str_from_i64(12345);
        assert!(!text.is_null());
        assert_eq!(read(text), "12345");
        assert_eq!(
            (*text).cap,
            yashy_runtime::YASHY_STR_INLINE,
            "a five-byte string must be marked inline"
        );
        assert_eq!(
            (*text).bytes(),
            (*text).inline_bytes.as_ptr(),
            "an inline string's bytes live in the header"
        );
        yashy_runtime::yashy_str_release(text);
    }
}

/// The boundary is 23 bytes: 23 fit in the header, 24 need their own block.
#[test]
fn the_inline_boundary_is_twenty_three_bytes() {
    unsafe {
        let source = Static::new(&"x".repeat(24));
        let short_text = yashy_runtime::yashy_str_slice(source.ptr(), 0, 23);
        assert_eq!((*short_text).cap, yashy_runtime::YASHY_STR_INLINE);
        assert_eq!(
            (*short_text).bytes(),
            (*short_text).inline_bytes.as_ptr()
        );
        yashy_runtime::yashy_str_release(short_text);

        let long_text = yashy_runtime::yashy_str_slice(source.ptr(), 0, 24);
        assert_ne!(
            (*long_text).cap,
            yashy_runtime::YASHY_STR_INLINE,
            "a 24-byte string needs its own buffer"
        );
        assert_eq!(read(long_text), "x".repeat(24));
        yashy_runtime::yashy_str_release(long_text);
    }
}

/// A by-value `string` is built in the caller's storage. The `_into` entry
/// point writes a short string without allocating a header, which is the last
/// allocation the pointer ABI could not remove.
#[test]
fn a_short_string_builds_in_caller_storage_without_a_header_allocation() {
    extern "C" {
        fn yashy_str_from_i64_into(out: *mut YashyStr, value: i64);
        fn yashy_str_header_allocations_here() -> i64;
        fn yashy_str_release_value(s: *mut YashyStr);
    }
    unsafe {
        let before = yashy_str_header_allocations_here();
        let mut slot = std::mem::MaybeUninit::<YashyStr>::uninit();
        let ptr = slot.as_mut_ptr();
        yashy_str_from_i64_into(ptr, 12345);
        assert_eq!(
            yashy_str_header_allocations_here(),
            before,
            "a short string must not allocate a header"
        );
        let value = &*ptr;
        assert_eq!(value.cap, yashy_runtime::YASHY_STR_INLINE);
        assert_eq!(value.bytes(), value.inline_bytes.as_ptr());
        assert_eq!(
            CStr::from_ptr(value.bytes())
                .to_str()
                .expect("valid UTF-8"),
            "12345"
        );
        yashy_str_release_value(ptr);
    }
}

/// Every fresh-string constructor has a by-value twin, and a short result from
/// one writes into the caller's slot without allocating a header. This is the
/// rule that closes the constructor exception in the by-value ABI slice:
/// formatting, normalising or padding a short string costs no allocation at
/// all.
#[test]
fn every_short_constructor_builds_in_caller_storage() {
    extern "C" {
        fn yashy_str_from_f64_into(out: *mut YashyStr, value: f64);
        fn yashy_str_from_f64_prec_into(out: *mut YashyStr, value: f64, precision: i64);
        fn yashy_str_nfc_into(out: *mut YashyStr, s: *const YashyStr);
        fn yashy_str_case_fold_into(out: *mut YashyStr, s: *const YashyStr);
        fn yashy_str_to_upper_into(out: *mut YashyStr, s: *const YashyStr);
        fn yashy_str_trim_into(out: *mut YashyStr, s: *const YashyStr);
        fn yashy_str_replace_into(
            out: *mut YashyStr,
            s: *const YashyStr,
            old: *const YashyStr,
            new_text: *const YashyStr,
        );
        fn yashy_str_repeat_into(out: *mut YashyStr, s: *const YashyStr, count: i64);
        fn yashy_str_pad_into(
            out: *mut YashyStr,
            text: *const YashyStr,
            width: i64,
            align: i64,
            fill: *const YashyStr,
        );
        fn yashy_str_grapheme_at_into(out: *mut YashyStr, s: *const YashyStr, index: i64);
        fn yashy_str_debug_into(out: *mut YashyStr, s: *const YashyStr);
        fn yashy_str_header_allocations_here() -> i64;
        fn yashy_str_release_value(s: *mut YashyStr);
    }

    unsafe fn expect_short(before: i64, ptr: *mut YashyStr, expected: &str) {
        unsafe {
            assert_eq!(
                yashy_str_header_allocations_here(),
                before,
                "a short constructor result must not allocate a header"
            );
            let value = &*ptr;
            assert_eq!(value.cap, yashy_runtime::YASHY_STR_INLINE);
            assert_eq!(
                CStr::from_ptr(value.bytes()).to_str().expect("valid UTF-8"),
                expected
            );
            yashy_str_release_value(ptr);
        }
    }

    unsafe {
        let before = yashy_str_header_allocations_here();
        let mut slot = std::mem::MaybeUninit::<YashyStr>::uninit();
        let ptr = slot.as_mut_ptr();

        yashy_str_from_f64_into(ptr, 1.5);
        expect_short(before, ptr, "1.5");

        yashy_str_from_f64_prec_into(ptr, 1.5, 2);
        expect_short(before, ptr, "1.50");

        let combining = Static::new("e\u{301}");
        yashy_str_nfc_into(ptr, combining.ptr());
        expect_short(before, ptr, "\u{e9}");

        let upper = Static::new("A");
        yashy_str_case_fold_into(ptr, upper.ptr());
        expect_short(before, ptr, "a");

        let lower = Static::new("a");
        yashy_str_to_upper_into(ptr, lower.ptr());
        expect_short(before, ptr, "A");

        let padded = Static::new(" a ");
        yashy_str_trim_into(ptr, padded.ptr());
        expect_short(before, ptr, "a");

        let text = Static::new("ab");
        let old = Static::new("a");
        let new_text = Static::new("x");
        yashy_str_replace_into(ptr, text.ptr(), old.ptr(), new_text.ptr());
        expect_short(before, ptr, "xb");

        yashy_str_repeat_into(ptr, text.ptr(), 2);
        expect_short(before, ptr, "abab");

        let body = Static::new("x");
        let fill = Static::new(" ");
        yashy_str_pad_into(ptr, body.ptr(), 3, 1, fill.ptr());
        expect_short(before, ptr, "  x");

        let abc = Static::new("abc");
        yashy_str_grapheme_at_into(ptr, abc.ptr(), 1);
        expect_short(before, ptr, "b");

        yashy_str_debug_into(ptr, lower.ptr());
        expect_short(before, ptr, "\"a\"");
    }
}

/// A long result still needs a byte buffer of its own, but never a header: the
/// caller's slot is the header, so the counter is unchanged and the buffer is
/// released with the value.
#[test]
fn a_long_constructor_result_allocates_only_its_buffer() {
    extern "C" {
        fn yashy_str_repeat_into(out: *mut YashyStr, s: *const YashyStr, count: i64);
        fn yashy_str_header_allocations_here() -> i64;
        fn yashy_str_release_value(s: *mut YashyStr);
    }
    unsafe {
        let text = Static::new("abcdefghij");
        let before = yashy_str_header_allocations_here();
        let mut slot = std::mem::MaybeUninit::<YashyStr>::uninit();
        let ptr = slot.as_mut_ptr();
        yashy_str_repeat_into(ptr, text.ptr(), 4);
        assert_eq!(
            yashy_str_header_allocations_here(),
            before,
            "the header is the caller's slot, not an allocation"
        );
        let value = &*ptr;
        assert_ne!(value.cap, yashy_runtime::YASHY_STR_INLINE);
        assert_eq!(
            CStr::from_ptr(value.bytes()).to_str().expect("valid UTF-8"),
            "abcdefghijabcdefghijabcdefghijabcdefghij"
        );
        yashy_str_release_value(ptr);
    }
}

/// A boxed map key is a pointer-API owner: retain for the table, release the
/// temporary box reference, then release the table's reference. All three
/// references must end with the box header freed.
#[test]
fn a_boxed_string_key_is_freed_when_its_last_reference_goes() {
    extern "C" {
        fn yashy_str_box(value: *const YashyStr) -> *mut YashyStr;
        fn yashy_str_retain(s: *mut YashyStr) -> *mut YashyStr;
        fn yashy_str_release(s: *mut YashyStr);
        fn yashy_str_header_allocations_here() -> i64;
    }
    unsafe {
        let text = Static::new("key");
        let before = yashy_str_header_allocations_here();
        let boxed = yashy_str_box(text.ptr());
        assert_eq!(
            yashy_str_header_allocations_here(),
            before + 1,
            "the box is a heap header"
        );
        yashy_str_retain(boxed);
        yashy_str_release(boxed);
        yashy_str_release(boxed);
        assert_eq!(
            yashy_str_header_allocations_here(),
            before,
            "the box header is freed at zero, even for a static or inline key"
        );
    }
}

/// Growing an inline string past the boundary moves the bytes into a block of
/// their own; the inline bytes cannot be reallocated in place.
#[test]
fn appending_past_the_inline_capacity_moves_the_bytes_out() {
    unsafe {
        let owned = yashy_runtime::yashy_str_from_i64(7);
        let tail = Static::new("0123456789abcdefghijklmnopqrstuvwxyz");
        let appended = yashy_runtime::yashy_str_append(owned, tail.ptr());
        assert_eq!(read(appended), "70123456789abcdefghijklmnopqrstuvwxyz");
        assert_ne!(
            (*appended).cap,
            yashy_runtime::YASHY_STR_INLINE,
            "growth must move the bytes to their own block"
        );
        yashy_runtime::yashy_str_release(appended);
    }
}
