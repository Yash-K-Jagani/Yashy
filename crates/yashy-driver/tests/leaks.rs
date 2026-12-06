//! Leak checks: a program that releases what it allocates reports zero live
//! allocations at exit.
//!
//! The checker is built into the runtime rather than borrowed from the host
//! (`valgrind` on Linux, the debug CRT on Windows), for two reasons:
//!
//! - The two surfaces the compiler inserts ownership for -- manual
//!   `alloc`/`free` and refcounted strings -- both go through the runtime's
//!   own `malloc`/`free`, so the runtime knows exactly which allocations are
//!   still live. No malloc interposer is needed.
//! - It works on every machine the compiler itself runs on, so the check is
//!   never silently skipped. The plan allowed a printed skip when no external
//!   checker was installed; a check that always runs is strictly better.
//!
//! Set `YASHY_LEAK_REPORT=1` and the process prints one line to stderr at exit
//! (including the exit a panic takes):
//!
//! ```text
//! yashy: leak report: 0 live allocations
//! ```
//!
//! Zero is the only acceptable count. The printed output is asserted too, so a
//! program that released everything by doing nothing cannot pass.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The `yashyc` binary cargo built for this test run.
fn yashyc() -> &'static str {
    common::yashyc()
}

fn programs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("programs")
}

/// A fresh, empty directory for one test, unique per test name and process.
fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yashy-leaks-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the test work directory must be creatable");
    dir
}

/// Build `name.ya` and return the work directory and the executable.
fn build(name: &str) -> (PathBuf, PathBuf) {
    let dir = work_dir(name);
    let source = programs_dir().join(format!("{name}.ya"));
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        compile.status.success(),
        "compiling {name}.ya failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    (dir, exe)
}

/// The error a program that refuses to start should report, with the Device
/// Guard caveat when that is what happened.
fn start_failure(exe: &Path, error: &std::io::Error) -> String {
    // The same Device Guard caveat as `e2e.rs`: a freshly linked executable can
    // be blocked by content policy, which is an environment result rather than a
    // compiler defect.
    let policy = error.to_string().contains("blocked")
        || error.to_string().contains("Application Control")
        || error.raw_os_error() == Some(4551);
    let hint = if policy {
        "\n\nthe operating system refused to start the binary: an \
         Application Control / Device Guard policy blocked it. Rebuilding \
         produces a different binary (the linker stamps a timestamp)."
    } else {
        ""
    };
    format!(
        "the executable at {} must be runnable: {error}{hint}",
        exe.display()
    )
}

/// Run a built program with the leak report enabled, optionally feeding standard
/// input. The write end is closed before waiting, so a read-until-EOF loop ends
/// instead of blocking on a pipe nobody will write to again.
fn run_program(exe: &Path, input: Option<&str>) -> Output {
    use std::io::Write;
    use std::process::Stdio;

    common::launch_retrying(exe, |path| {
        let mut command = Command::new(path);
        command.env("YASHY_LEAK_REPORT", "1");
        if let Some(input) = input {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            child
                .stdin
                .as_mut()
                .expect("standard input was piped")
                .write_all(input.as_bytes())?;
            drop(child.stdin.take());
            child.wait_with_output()
        } else {
            command.output()
        }
    })
    .unwrap_or_else(|error| panic!("{}", start_failure(exe, &error)))
}

/// Build `name.ya` and run it with the leak report enabled.
fn build_and_run(name: &str) -> Output {
    let (_dir, exe) = build(name);
    run_program(&exe, None)
}

/// Run a built program with the leak report enabled and `args` as its user
/// arguments.
fn run_program_with_args(exe: &Path, args: &[&str]) -> Output {
    common::launch_retrying(exe, |path| {
        Command::new(path)
            .env("YASHY_LEAK_REPORT", "1")
            .args(args)
            .output()
    })
    .unwrap_or_else(|error| panic!("{}", start_failure(exe, &error)))
}

/// Build `name.ya` and run it with `input` on standard input and the leak report
/// enabled.
fn build_and_run_with_input(name: &str, input: &str) -> Output {
    let (_dir, exe) = build(name);
    run_program(&exe, Some(input))
}

/// Assert the program exited zero and reported no live allocations.
fn assert_no_leaks(name: &str, output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{name} exited with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    assert!(
        stderr.contains("yashy: leak report: 0 live allocations"),
        "{name} must report zero live allocations; a missing line means the \
         runtime never armed the report, and a nonzero count is a leak:\n{stderr}"
    );
}

#[test]
fn async_frames_return_every_allocation() {
    // Every task frame is a `yashy_alloc` block the frame's owner frees on
    // completion or drop; a completed task frees its children's frames after
    // reading their results. Zero live allocations is the proof.
    let output = build_and_run("async_basic");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "85\n", "the async answer stays 85:\n{stdout}");
    assert_no_leaks("async_basic", &output);
}

#[test]
fn a_manual_buffer_returns_every_allocation() {
    // `buffer.ya` allocates 1024 `i64`s, fills and sums them through pointer
    // indexing, and releases the block with `defer`. The sum proves the memory
    // was really written and read; the report proves the block came back.
    let output = build_and_run("buffer");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "1047552\n",
        "2 * (0 + ... + 1023) is 1023 * 1024:\n{stdout}"
    );
    assert_no_leaks("buffer", &output);
}

#[test]
fn built_strings_return_every_reference() {
    // `builder.ya` rebinds an accumulator 100 times and builds 100 fresh
    // strings, each of which the loop body's scope releases. The lengths prove
    // the values are right; the report proves the references came back. Before
    // the scope-exit release, this count grew with the loop.
    let output = build_and_run("builder");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "100\n7\n",
        "a 100-byte accumulator and the last `item 99`:\n{stdout}"
    );
    assert_no_leaks("builder", &output);
}

#[test]
fn a_slice_returns_its_backing_array() {
    // `slices.ya` starts with a two-element literal and pushes twice. The
    // second push grows the array from two elements to four: the runtime
    // allocates the larger block, copies, and frees the first one. `free_slice`
    // then releases the surviving block, so the reported live count is zero
    // only if both blocks came back exactly once.
    let output = build_and_run("slices");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "slices freed\n");
    assert_no_leaks("slices", &output);
}

#[test]
fn slice_operations_return_every_backing_array() {
    // `slices_ops.ya` grows `growing` from one element to four inside the loop
    // (three reallocations, each freeing the block it replaced), pops elements
    // without allocating, and frees all three slices. A non-zero count here
    // means a grow or a `free_slice` missed a block.
    let output = build_and_run("slices_ops");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "4\n10\n40\n-1\n-1\n100\n1\n0\n4\n40\n30\n2\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("slices_ops", &output);
}

#[test]
fn a_map_releases_every_key_it_retained() {
    // `maps_heap.ya` builds two hundred string keys, inserts each one, and lets
    // the binding go at the end of its iteration. The table's own reference is
    // what keeps each key alive, and `map_free` must drop exactly those two
    // hundred. A non-zero count means a key was retained and never released, or
    // retained twice on an overwrite.
    let output = build_and_run("maps_heap");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "150\n200\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("maps_heap", &output);
}

#[test]
fn a_closure_releases_its_environment() {
    // `closures.ya` makes two closures: one captures a number, the other a
    // string. The environment is a block of its own, and the string in it is a
    // reference the environment owns. Both have to come back, or the report
    // counts them.
    let output = build_and_run("closures");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "15\nhello\n22\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("closures", &output);
}

#[test]
fn the_higher_order_methods_release_what_they_build() {
    // `higher_order.ya` maps, filters and folds, and frees the arrays it
    // built. The mapped `[]string` holds three strings the runtime built, so
    // the report proves the new array's elements came back with it.
    let output = build_and_run("higher_order");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "2\n4\n6\n3\n6\n1\n2\n3\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("higher_order", &output);
}

#[test]
fn a_struct_releases_the_strings_its_fields_hold() {
    // `struct_ownership.ya` builds a struct with a string field, copies it,
    // and lets both go. The struct owns a reference to the string, and so
    // does the copy: two references, two releases, and the string's own
    // reference is the one the struct literal took over.
    let output = build_and_run("struct_ownership");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "same\ndifferent\n3\nyashy\n2\nyashy\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("struct_ownership", &output);
}

#[test]
fn a_result_of_structs_keeps_every_string_alive() {
    // `struct_strings.ya` returns a struct of strings inside a `Result`,
    // unwraps it with `?`, forwards it by copying it out of a binding, and
    // nests it inside another struct. Every handoff must retain the string
    // fields; the bindings then release their own, so the count is zero.
    let output = build_and_run("struct_strings");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "GET /x HTTP/1.1\nGET /x HTTP/1.1\nGET /x HTTP/1.1\nstruct-ok 1\n",
        "the program prints its witnesses before exiting:\n{stdout}"
    );
    assert_no_leaks("struct_strings", &output);
}

#[test]
fn a_failing_question_mark_releases_every_enclosing_scope() {
    // `try_scope_release.ya` binds a struct of strings and then propagates a
    // failure with `?`. The early exit leaves the block, so the binding's
    // string must be released on the way out; a bare `ret` leaked it.
    let output = build_and_run("try_scope_release");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "-7\n", "the failure code is printed:\n{stdout}");
    assert_no_leaks("try_scope_release", &output);
}

#[test]
fn a_failing_question_mark_releases_an_aggregate_payload() {
    // `try_payload_release.ya` propagates an `Option[string]` through `?`,
    // then returns the inner string. The early exit used to retain a second
    // reference to it that nothing released, one per call.
    let output = build_and_run("try_payload_release");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "ab\nab\n",
        "both reads must return the payload:\n{stdout}"
    );
    assert_no_leaks("try_payload_release", &output);
}

#[test]
fn an_if_let_early_return_releases_the_subject() {
    // `if_let_early_return.ya` returns from inside `if let`, skipping the
    // merge point where the subject used to be released.
    let output = build_and_run("if_let_early_return");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "hi!\nhi!\n",
        "both reads must return the payload:\n{stdout}"
    );
    assert_no_leaks("if_let_early_return", &output);
}

#[test]
fn a_string_slice_releases_every_element() {
    // `string_slices_heap.ya` pushes one hundred freshly built strings. The
    // slice owns a reference to each, so `free_slice` must release all hundred
    // and the backing array: anything less shows up as a live allocation.
    let output = build_and_run("string_slices_heap");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "190\n",
        "the sum of the decimal lengths of 0..99:\n{stdout}"
    );
    assert_no_leaks("string_slices_heap", &output);
}

#[test]
fn both_container_programs_leak_nothing() {
    // The two M6 showcase programs, with the report armed. `json_count` builds a
    // `[]string` of lines and a `map[string]i64` of keys; `wc` loops over lines
    // and counts. Both must release the slice, the map (including the key
    // references the map retained), and every intermediate string.
    let json = build_and_run_with_input(
        "json_count",
        "{\"name\": \"yashyc\"}\n{\"age\": 3}\n{\"name\": \"again\"}\n",
    );
    assert_eq!(
        String::from_utf8_lossy(&json.stdout),
        "3\n2\n",
        "three keys seen, two distinct"
    );
    assert_no_leaks("json_count", &json);

    let wc = build_and_run_with_input("wc", "hello world\nsecond line\n");
    assert_eq!(
        String::from_utf8_lossy(&wc.stdout),
        "2 4 24\n",
        "two lines, four words, twenty-four bytes"
    );
    assert_no_leaks("wc", &wc);
}

#[test]
fn arguments_and_the_working_directory_are_released() {
    // `args.ya` fills a `[]string` from the process vector and frees it; the
    // report proves both the backing array and the per-argument strings came
    // back. `cwd.ya` binds one owned string and lets scope exit release it.
    let (_dir, exe) = build("args");
    let arguments = run_program_with_args(&exe, &["one", "two"]);
    assert_eq!(
        String::from_utf8_lossy(&arguments.stdout),
        "2\none\ntwo\n",
        "the arguments must be readable before they are freed"
    );
    assert_no_leaks("args", &arguments);

    let (_dir, exe) = build("cwd");
    let cwd = run_program(&exe, None);
    assert!(
        String::from_utf8_lossy(&cwd.stdout).starts_with("cwd ok\n"),
        "the working directory must be readable:\n{}",
        String::from_utf8_lossy(&cwd.stdout)
    );
    assert_no_leaks("cwd", &cwd);
}

#[test]
fn a_return_from_a_nested_block_releases_the_enclosing_scope() {
    // `early_return.ya` declares two strings before an `if` and returns one of
    // them from inside it. The block that returns is not the function body, so
    // the body's other binding has to be released on the way out as well. Before
    // the return-path fix, each early return leaked the binding it did not
    // return, and the count grew with the number of calls.
    let output = build_and_run("early_return");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "[a]\n[b]<none>\n<none>\n",
        "each early-return path must produce the right value:\n{stdout}"
    );
    assert_no_leaks("early_return", &output);
}

#[test]
fn byte_buffers_release_the_allocation_and_the_slice() {
    // `bytes.ya` allocates a four-byte buffer through `alloc_bytes`, frees it,
    // builds a 1 MiB `[]char`, writes and reads it, and frees the slice. The
    // runtime's `read_bytes` allocates the slice's backing array, so the report
    // proves both the explicit buffer and the returned slice came back.
    let (dir, exe) = build("bytes");
    let path = dir.join("payload.bin");
    let output = run_program_with_args(&exe, &[path.to_str().expect("the temp path is UTF-8")]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "abcd\nsaved\n1048576\n0\nmissing\n",
        "the program prints its witnesses before exiting"
    );
    assert_no_leaks("bytes", &output);
}

#[test]
fn a_break_or_continue_from_a_nested_block_releases_the_loop_body() {
    // `loop_exit.ya` builds a string at the top of a loop body, then leaves the
    // body from inside an `if`. The `if` block is not the loop body, so the
    // body's binding has to be released before the jump. Before the loop-exit
    // fix, `continue` and `break` each leaked one binding per exit.
    let output = build_and_run("loop_exit");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout, "xy\nxy\ndone\n",
        "both normal iterations must print and both exits must stop the loop:\n{stdout}"
    );
    assert_no_leaks("loop_exit", &output);
}

#[test]
fn a_string_assigned_into_a_field_outlives_its_local() {
    // `field_assign_ownership.ya` assigns a local heap string into a struct
    // field and returns the struct inside a Result. Before the store
    // retained the value, the field aliased the local: the local's
    // scope-exit release freed the buffer, the caller read freed memory
    // (garbled first field, heap corruption at teardown). The exact
    // stdout proves both fields survived the return.
    let output = build_and_run("field_assign_ownership");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let block = "0123abcd".repeat(16);
    assert_eq!(
        stdout,
        format!("first={block}\nsecond={block}\ncount=7\n"),
        "both assigned strings must survive the return:\n{stdout}"
    );
    assert_no_leaks("field_assign_ownership", &output);
}
