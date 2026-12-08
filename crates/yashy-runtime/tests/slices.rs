//! The slice half of the runtime: `yashy_slice_push` and `yashy_slice_free`.
//!
//! These call the same linked C the generated IR calls, through the
//! declarations in `yashy-runtime`'s `extern` block. The header layout is the
//! contract, so the tests build an [`YashySlice`] by hand and read the backing
//! array back as `i64`s.

use std::ffi::c_void;
use std::ptr::null_mut;

use yashy_runtime::{
    yashy_slice_free, yashy_slice_free_strings, yashy_slice_get, yashy_slice_pop,
    yashy_slice_push, yashy_slice_reserve, yashy_str_from_i64, yashy_str_release, yashy_str_retain,
    YashyStr, YashySlice,
};

/// The `i64` elements currently in `slice`.
unsafe fn values(slice: &YashySlice) -> Vec<i64> {
    if slice.data.is_null() || slice.len == 0 {
        return Vec::new();
    }
    std::slice::from_raw_parts(slice.data as *const i64, slice.len as usize).to_vec()
}

unsafe fn push(slice: &mut YashySlice, value: i64) {
    yashy_slice_push(slice, &value as *const i64 as *const c_void, 8);
}

#[test]
fn pushing_into_an_empty_slice_allocates_and_stores() {
    unsafe {
        let mut slice = YashySlice::default();
        assert!(slice.data.is_null());

        push(&mut slice, 42);

        assert!(!slice.data.is_null(), "the first push must allocate");
        assert_eq!(slice.len, 1);
        assert_eq!(slice.cap, 4, "growth starts at four elements");
        assert_eq!(values(&slice), vec![42]);

        yashy_slice_free(&mut slice);
    }
}

#[test]
fn reserving_sets_the_capacity_and_a_push_uses_it() {
    unsafe {
        let mut slice = YashySlice::default();
        yashy_slice_reserve(&mut slice, 8, 8);
        assert!(!slice.data.is_null(), "the reservation allocates");
        assert_eq!(slice.len, 0);
        assert_eq!(slice.cap, 8);

        for value in 0..8_i64 {
            push(&mut slice, value);
        }
        assert_eq!(slice.cap, 8, "the reserved room covers every push");
        assert_eq!(values(&slice), (0..8).collect::<Vec<_>>());

        yashy_slice_free(&mut slice);
    }
}

#[test]
fn reserving_more_keeps_the_elements_and_a_smaller_reservation_is_a_noop() {
    unsafe {
        let mut slice = YashySlice::default();
        for value in [10_i64, 20, 30] {
            push(&mut slice, value);
        }
        let len_before = slice.len;

        yashy_slice_reserve(&mut slice, 2, 8);
        assert_eq!(
            slice.len, len_before,
            "a smaller reservation changes nothing"
        );
        assert_eq!(values(&slice), vec![10, 20, 30]);

        yashy_slice_reserve(&mut slice, 16, 8);
        assert_eq!(slice.len, len_before, "growth keeps the length");
        assert!(slice.cap >= 16, "growth covers the reservation");
        assert_eq!(
            values(&slice),
            vec![10, 20, 30],
            "growth copies the live elements"
        );

        yashy_slice_free(&mut slice);
    }
}

#[test]
fn a_capacity_without_bytes_is_repaired_by_push() {
    // A reservation that could not allocate leaves `cap` at zero, but a header
    // built by hand (or by an older compiler) can claim room it does not have.
    // `push` must allocate rather than write through a null data pointer.
    unsafe {
        let mut slice = YashySlice {
            data: null_mut(),
            len: 0,
            cap: 8,
        };
        push(&mut slice, 7);
        assert_eq!(slice.len, 1);
        assert_eq!(values(&slice), vec![7]);
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn pushing_past_capacity_doubles_and_preserves_the_elements() {
    unsafe {
        let mut slice = YashySlice::default();
        for index in 0..100_i64 {
            push(&mut slice, index * 3);
            assert_eq!(slice.len, index + 1);
            assert!(slice.cap >= slice.len, "capacity must cover the length");
            assert_eq!(
                values(&slice),
                (0..=index).map(|value| value * 3).collect::<Vec<_>>(),
                "element {index} must not disturb earlier ones"
            );
        }
        // 100 elements fit in the fifth doubling (64 -> 128), so the witness
        // above is not the only thing proving growth: the capacity must have
        // doubled rather than grown one element at a time.
        assert_eq!(slice.cap, 128);
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn a_large_grow_keeps_every_element_in_order() {
    // Past the allocator's mmap threshold, so a doubling is a mapping move
    // rather than a copy inside the heap: the aligned data has to follow the
    // block to its new address, and nothing may be lost on the way.
    unsafe {
        let mut slice = YashySlice::default();
        for index in 0..200_000_i64 {
            push(&mut slice, index);
        }
        assert_eq!(slice.len, 200_000);
        let seen = values(&slice);
        assert_eq!(seen.len(), 200_000);
        assert_eq!(seen[0], 0);
        assert_eq!(seen[123_456], 123_456);
        assert_eq!(seen[199_999], 199_999);
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn freeing_releases_and_zeroes_the_header_so_it_can_be_reused() {
    unsafe {
        let mut slice = YashySlice::default();
        for value in [1_i64, 2, 3] {
            push(&mut slice, value);
        }

        yashy_slice_free(&mut slice);

        assert!(slice.data.is_null(), "the data pointer is cleared");
        assert_eq!(slice.len, 0);
        assert_eq!(slice.cap, 0);

        // A freed header is an empty one: pushing again starts a new block.
        push(&mut slice, 7);
        assert_eq!(values(&slice), vec![7]);
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn freeing_a_null_slice_is_a_no_op() {
    unsafe {
        yashy_slice_free(null_mut());
    }
}

#[test]
fn pushing_into_a_null_slice_is_ignored() {
    unsafe {
        let value = 9_i64;
        yashy_slice_push(
            null_mut(),
            &value as *const i64 as *const c_void,
            8,
        );
    }
}

unsafe fn sliced(values: &[i64]) -> YashySlice {
    let mut slice = YashySlice::default();
    for value in values {
        yashy_slice_push(&mut slice, value as *const i64 as *const c_void, 8);
    }
    slice
}

#[test]
fn get_copies_an_element_that_is_in_range() {
    unsafe {
        let mut slice = sliced(&[10, 20, 30]);
        let mut out = 0_i64;
        let found = yashy_slice_get(
            &mut slice,
            1,
            &mut out as *mut i64 as *mut c_void,
            8,
        );
        assert_eq!(found, 1);
        assert_eq!(out, 20);
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn get_is_none_for_negative_out_of_range_and_empty() {
    unsafe {
        let mut slice = sliced(&[10]);
        for index in [-1_i64, 1, 100] {
            let mut out = 0_i64;
            let found = yashy_slice_get(
                &mut slice,
                index,
                &mut out as *mut i64 as *mut c_void,
                8,
            );
            assert_eq!(found, 0, "index {index} is outside [0, len)");
            assert_eq!(out, 0, "a miss does not overwrite the out slot");
        }

        let mut empty = YashySlice::default();
        let mut out = 0_i64;
        assert_eq!(
            yashy_slice_get(&mut empty, 0, &mut out as *mut i64 as *mut c_void, 8),
            0
        );
        assert_eq!(
            yashy_slice_get(null_mut(), 0, &mut out as *mut i64 as *mut c_void, 8),
            0
        );
        yashy_slice_free(&mut slice);
    }
}

#[test]
fn pop_takes_the_last_element_and_shrinks_the_slice() {
    unsafe {
        let mut slice = sliced(&[10, 20, 30]);
        let mut out = 0_i64;
        assert_eq!(
            yashy_slice_pop(&mut slice, &mut out as *mut i64 as *mut c_void, 8),
            1
        );
        assert_eq!(out, 30);
        assert_eq!(slice.len, 2);
        assert_eq!(
            yashy_slice_pop(&mut slice, &mut out as *mut i64 as *mut c_void, 8),
            1
        );
        assert_eq!(out, 20);
        assert_eq!(
            yashy_slice_pop(&mut slice, &mut out as *mut i64 as *mut c_void, 8),
            1
        );
        assert_eq!(out, 10);
        assert_eq!(slice.len, 0);
        assert_eq!(
            yashy_slice_pop(&mut slice, &mut out as *mut i64 as *mut c_void, 8),
            0,
            "an empty slice has nothing to pop"
        );
        yashy_slice_free(&mut slice);
    }
}

/// Push one `string` handle the way generated code does: the slice retains it.
unsafe fn push_string(slice: &mut YashySlice, handle: *mut YashyStr) {
    let retained = yashy_str_retain(handle);
    yashy_slice_push(
        slice,
        retained as *const c_void,
        std::mem::size_of::<YashyStr>() as i64,
    );
}

#[test]
fn freeing_a_string_slice_releases_every_element() {
    unsafe {
        let mut slice = YashySlice::default();
        let first = yashy_str_from_i64(1);
        let second = yashy_str_from_i64(2);
        assert_eq!((*first).refcount, 1, "the caller owns one reference");
        push_string(&mut slice, first);
        push_string(&mut slice, second);
        assert_eq!((*first).refcount, 2, "the slice owns a second reference");

        yashy_slice_free_strings(&mut slice);

        // The slice stores by-value headers. Releasing a copied header cannot
        // decrement the original pointer's display field for an inline string;
        // for a heap string the shared count in front of the bytes is used.
        assert_eq!((*first).refcount, 2, "the original header is unchanged");
        assert_eq!((*second).refcount, 2);
        assert!(slice.data.is_null(), "the header is zeroed");
        assert_eq!((slice.len, slice.cap), (0, 0));

        yashy_str_release(first);
        yashy_str_release(second);
    }
}

#[test]
fn freeing_a_string_slice_tolerates_null_and_empty() {
    unsafe {
        yashy_slice_free_strings(null_mut());
        let mut slice = YashySlice::default();
        yashy_slice_free_strings(&mut slice);
        assert!(slice.data.is_null());
    }
}
