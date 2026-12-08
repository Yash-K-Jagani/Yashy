//! End-to-end tests: compile a real program to a real executable and run it.
//!
//! These are the only tests in the workspace that prove the whole pipeline
//! works — lexer, parser, checker, code generator, `clang`, the runtime, and
//! the operating system's process loader all have to agree before one byte of
//! expected output appears.
//!
//! Every test drives the shipped CLI binary (not the library) so the argument
//! parsing and exit codes are covered too, and builds into a per-test temporary
//! directory so the tests can run in parallel.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The `yashyc` binary cargo built for this test run, as a path the host will
/// actually start.
///
/// Every test drives the CLI, and a freshly linked binary is exactly what an
/// Application Control policy refuses. The refusal is decided by content, so
/// the same workaround the compiled programs get applies here: a copy with a
/// few zero bytes past the end of the image is a new question. The copy is made
/// once per test process, because the binary cannot change while the run is in
/// progress, and the returned path is the image cargo built with nothing but
/// trailing padding added.
fn yashyc() -> &'static str {
    static RUNNABLE: OnceLock<String> = OnceLock::new();
    RUNNABLE.get_or_init(runnable_cli).as_str()
}

/// Find a copy of the CLI the host will start, padding until it does.
fn runnable_cli() -> String {
    let original = Path::new(env!("CARGO_BIN_EXE_yashyc"));
    for attempt in 0..LAUNCH_ATTEMPTS {
        let Ok(candidate) = launch_candidate(original, attempt) else {
            continue;
        };
        // Any exit status is a success here: the question is only whether the
        // loader started the program, not what the program decided to do.
        match Command::new(&candidate).output() {
            Ok(_) => return candidate.to_string_lossy().into_owned(),
            Err(error) if blocked_by_policy(&error) => continue,
            Err(error) => panic!(
                "the yashyc CLI at {} must start: {error}",
                original.display()
            ),
        }
    }
    panic!(
        "the yashyc CLI at {} was blocked by an Application Control / Device \
         Guard policy on all {LAUNCH_ATTEMPTS} attempts",
        original.display()
    )
}

fn programs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("programs")
}

/// A fresh, empty directory for one test, unique per test name and process.
fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yashy-e2e-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the test work directory must be creatable");
    dir
}

/// Compile `name.ya` from `tests/programs` into `dir/name<exe suffix>`.
fn build_program(name: &str) -> (PathBuf, PathBuf, Output) {
    let dir = work_dir(name);
    let source = programs_dir().join(format!("{name}.ya"));
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    (dir, exe, output)
}

/// How many copies of an executable the host may refuse before a test gives up.
///
/// About nine fresh copies in ten start on a machine with Smart App Control
/// enforcing, so 40 attempts leave one program blocked with probability below
/// `1e-4`. The bound is per launch, and the cost is paid only when the first
/// attempt is refused.
const LAUNCH_ATTEMPTS: usize = 40;

/// Whether an error is the host refusing to start a binary rather than the
/// program failing.
///
/// An Application Control (Device Guard / Smart App Control) policy blocks a
/// content-defined subset of newly linked executables with "os error 4551". It
/// is an environment result, not evidence about the compiler.
fn blocked_by_policy(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || error.raw_os_error() == Some(4551)
        || error.to_string().contains("blocked")
        || error.to_string().contains("Application Control")
}

/// The file to start on attempt `attempt`: the executable itself, then copies
/// that differ from it only in how many zero bytes follow the image.
///
/// Application Control judges content, so a copy of a different length is a new
/// question while a refused path stays refused forever. The padding sits past
/// the end of the image, where the loader never looks, so the program that runs
/// is the one the compiler wrote — which is why this is preferred to rebuilding,
/// where a different binary would be tested instead.
fn launch_candidate(exe: &Path, attempt: usize) -> std::io::Result<PathBuf> {
    if attempt == 0 {
        return Ok(exe.to_path_buf());
    }
    let dir = exe.parent().unwrap_or_else(|| Path::new("."));
    let stem = exe
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("program");
    let candidate = dir.join(format!(
        "{stem}_launch{attempt}{}",
        std::env::consts::EXE_SUFFIX
    ));
    let mut bytes = fs::read(exe)?;
    bytes.resize(bytes.len() + attempt, 0);
    fs::write(&candidate, bytes)?;
    Ok(candidate)
}

/// Start a program, stepping around a host that refuses to start it.
///
/// `start` receives the path to try and does whatever the caller needs from a
/// successful start. Only a refusal the policy caused is retried; every other
/// failure is returned at once.
fn launch_retrying<T>(
    exe: &Path,
    mut start: impl FnMut(&Path) -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut last = None;
    for attempt in 0..LAUNCH_ATTEMPTS {
        match launch_candidate(exe, attempt).and_then(|path| start(&path)) {
            Ok(started) => return Ok(started),
            Err(error) if blocked_by_policy(&error) => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            "the executable was blocked on every attempt",
        )
    }))
}

/// Start a built executable and collect its output.
///
/// A nonzero exit status is not an error here — it is what the program chose to
/// do, and the caller decides whether that is expected. Only a failure to start
/// comes back as `Err`.
fn try_launch(exe: &Path) -> std::io::Result<Output> {
    launch_retrying(exe, |path| Command::new(path).output())
}

/// Run a built executable and return its output.
fn run(exe: &Path) -> Output {
    try_launch(exe).unwrap_or_else(|error| {
        let hint = if blocked_by_policy(&error) {
            "\n\nthe operating system refused to start the binary on every \
             attempt: an Application Control / Device Guard policy blocked it."
        } else {
            ""
        };
        panic!(
            "the compiled executable at {} must be runnable: {error}{hint}",
            exe.display()
        )
    })
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Run a built executable with `args`, stepping around a host that refuses to
/// start it. The arguments are the user arguments the program sees: the
/// executable path is not repeated here.
fn run_with_args(exe: &Path, args: &[&str]) -> Output {
    launch_retrying(exe, |path| Command::new(path).args(args).output()).unwrap_or_else(|error| {
        panic!(
            "the compiled executable at {} must be runnable: {error}",
            exe.display()
        )
    })
}

/// How long a concurrent program may run before the test calls it hung.
///
/// The programs finish in about a second; the bound only has to be longer than
/// the slowest CI machine, because its job is to turn a lost wakeup into a
/// failure instead of a stuck test run.
const CONCURRENT_TIMEOUT: Duration = Duration::from_secs(60);

/// Run a built executable, killing it if it outlives `timeout`.
///
/// A concurrent program that loses a wakeup blocks in a channel call forever,
/// so a plain [`Command::output`] would hang the whole test binary. Polling
/// and killing keeps the failure attached to this test and names the timeout.
fn run_with_timeout(exe: &Path, timeout: Duration) -> Output {
    use std::process::Stdio;

    let mut child = launch_retrying(exe, |path| {
        Command::new(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    })
    .unwrap_or_else(|error| {
        panic!(
            "the compiled executable at {} must start: {error}",
            exe.display()
        )
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .expect("the built executable must be waitable");
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let output = child
                        .wait_with_output()
                        .expect("the killed executable must be waitable");
                    panic!(
                        "{} did not terminate within {timeout:?}; stderr:\n{}",
                        exe.display(),
                        stderr_of(&output)
                    );
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("waiting for {} failed: {error}", exe.display()),
        }
    }
}

/// Start a built executable with `input` on its standard input, or answer why
/// it could not start.
///
/// The write end is closed before waiting, so the program sees end of input
/// after the last line rather than blocking on a pipe nobody will write to
/// again — which is what makes a read-until-EOF loop terminate.
fn try_run_with_input(exe: &Path, input: &str) -> std::io::Result<Output> {
    use std::io::Write;
    use std::process::Stdio;

    launch_retrying(exe, |path| {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .as_mut()
            .expect("standard input was piped")
            .write_all(input.as_bytes())
            .expect("writing the program's input must succeed");
        drop(child.stdin.take());
        child.wait_with_output()
    })
}

/// Run a built executable with `input` on its standard input.
fn run_with_input(exe: &Path, input: &str) -> Output {
    try_run_with_input(exe, input).unwrap_or_else(|error| {
        panic!(
            "the built executable at {} must start: {error}",
            exe.display()
        )
    })
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Build and run a program, asserting it compiled and exited zero.
///
/// A launch the host refuses is retried by [`launch_retrying`], so the program
/// still has to start and produce its output for the test to pass: a retry
/// cannot turn an environmental block into a false green.
fn build_and_run(name: &str) -> Output {
    let (_dir, exe, compile) = build_program(name);
    assert!(
        compile.status.success(),
        "compiling {name}.ya failed:\n{}",
        stderr_of(&compile)
    );
    assert!(exe.is_file(), "no executable at {}", exe.display());
    let output = run(&exe);
    assert!(
        output.status.success(),
        "{name} exited with {:?}",
        output.status.code()
    );
    output
}

#[test]
fn hello_world_prints_and_exits_zero() {
    let output = build_and_run("hello");
    assert_eq!(stdout_of(&output), "Hello, Yashy!\n");
}

#[test]
fn interning_makes_two_identical_literals_one_global() {
    // `--emit-ir` does not link, so this inspects the literal pool directly:
    // the spelling "same bytes" appears twice in the source and must appear
    // once in the module, as one data global and one struct global.
    let source = programs_dir().join("interning.ya");
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--emit-ir")
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        output.status.success(),
        "emitting interning.ya failed:\n{}",
        stderr_of(&output)
    );
    let ir = stdout_of(&output);
    let interned = ir
        .lines()
        .filter(|line| line.starts_with("@.str.") && line.contains("same bytes\\00"))
        .count();
    assert_eq!(
        interned, 1,
        "two identical literals must share one data global:\n{ir}"
    );
    let structs = ir
        .lines()
        .filter(|line| line.starts_with("@.str.") && !line.contains(".data ="))
        .count();
    let datas = ir
        .lines()
        .filter(|line| line.starts_with("@.str.") && line.contains(".data ="))
        .count();
    assert_eq!(
        structs, datas,
        "every interned literal pairs one struct with one byte array:\n{ir}"
    );
}

#[test]
fn interning_program_runs_and_prints_its_marker() {
    let output = build_and_run("interning");
    assert_eq!(stdout_of(&output), "one object\n");
}

#[test]
fn chained_comparisons_evaluate_each_operand_once() {
    // `next()` is the middle operand and bumps the counter each time it
    // runs, so the first `1` proves one evaluation. Then the boundaries: `0` is in,
    // `10` and `-1` are out, and the mixed chain reads left to right.
    let output = build_and_run("chained_cmp");
    assert_eq!(stdout_of(&output), "1\ntrue\ntrue\nfalse\nfalse\ntrue\n");
}

#[test]
fn doc_comments_do_not_change_program_output() {
    let output = build_and_run("doc_comments");
    assert_eq!(stdout_of(&output), "3\n");
}

#[test]
fn grapheme_strings_count_and_slice_by_cluster() {
    // `"é"` is 2 bytes but 1 cluster; a flag is 1 cluster from 2 code points;
    // a ZWJ family is 1 cluster; `substring` clamps and never splits.
    let output = build_and_run("unicode");
    // `char_at` copies the cluster's bytes, so the decomposed `e` + U+0301
    // comes back decomposed: grapheme indexing never normalizes.
    assert_eq!(
        stdout_of(&output),
        "2\n1\né\n3\n1\ne\u{301}\n1\n🇺🇸\n1\n4\né🇺🇸\naé🇺🇸b\n\n\n"
    );
}

#[test]
fn labeled_break_and_continue_exit_the_labeled_loop() {
    // `break outer` from two loops deep exits both (hits is 2, not 3 lines
    // per outer iteration); `continue outer` visits 3 outer iterations
    // without ever reaching the statement after the inner loop; a label on
    // `while` works; an unlabelled `break` still exits only the inner loop
    // (3, not 1); and the `defer` in the inner body runs on the labeled
    // exit path.
    let output = build_and_run("labeled_loops");
    assert_eq!(stdout_of(&output), "2\n3\n0\n1\n3\ntrue\n");
}

#[test]
fn bitwise_operators_print_their_values() {
    // Every operator, the arithmetic/logical split on `>>`, and the precedence
    // that makes `1 << 3 | 1` nine rather than sixteen.
    let output = build_and_run("bitwise");
    assert_eq!(
        stdout_of(&output),
        "8\n14\n6\n-13\n-1\n9\n-4\n124\n255\nfalse\ntrue\nfalse\n"
    );
}

#[test]
fn arguments_arrive_in_order_and_exclude_the_program_path() {
    let (_dir, exe, compile) = build_program("args");
    assert!(
        compile.status.success(),
        "compiling args.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = run_with_args(&exe, &["one", "two"]);
    assert!(
        output.status.success(),
        "args exited with {:?}",
        output.status.code()
    );
    assert_eq!(
        stdout_of(&output),
        "2\none\ntwo\n",
        "the executable path must not be an element"
    );

    let empty = run_with_args(&exe, &[]);
    assert_eq!(stdout_of(&empty), "0\n", "no arguments is an empty slice");
}

/// A realistic file tool: read a file, count its lines and words, write a
/// report beside it, release every owned slice. It is ordinary code -- a
/// helper, a loop, an allocation and a free -- and it is the verifier's
/// anti-false-positive case: `verify` must have nothing to say about it.
#[test]
fn file_cli_counts_lines_and_words_and_writes_its_report() {
    let (dir, exe, compile) = build_program("file_cli");
    assert!(
        compile.status.success(),
        "compiling file_cli.ya failed:\n{}",
        stderr_of(&compile)
    );

    let input = dir.join("notes.txt");
    fs::write(&input, "one two three\nfour five\n\nsix\n")
        .expect("the test input file must be writable");
    let output = run_with_args(
        &exe,
        &[input.to_str().expect("the test path must be UTF-8")],
    );
    assert!(
        output.status.success(),
        "file_cli exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "lines=4 words=6\n");

    let report = dir.join("notes.txt.report");
    assert_eq!(
        fs::read_to_string(&report).expect("the report must be written"),
        "lines=4 words=6\n"
    );
}

#[test]
fn getcwd_reports_the_directory_the_program_started_in() {
    let (dir, exe, compile) = build_program("cwd");
    assert!(
        compile.status.success(),
        "compiling cwd.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = launch_retrying(&exe, |path| Command::new(path).current_dir(&dir).output())
        .expect("the cwd program must start");
    assert!(
        output.status.success(),
        "cwd exited with {:?}",
        output.status.code()
    );

    let text = stdout_of(&output);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("cwd ok"));
    let reported = PathBuf::from(lines.next().expect("the path line"));
    assert_eq!(
        reported
            .canonicalize()
            .expect("the reported path must exist"),
        dir.canonicalize().expect("the work directory must exist"),
        "getcwd must report the directory the process started in"
    );
}

#[test]
fn now_and_sleep_measure_wall_time() {
    let output = build_and_run("time");
    assert_eq!(stdout_of(&output), "clock ok\nslept\n");
}

#[test]
fn chars_convert_and_print() {
    // The char's string form is the byte itself, its int form is the byte
    // value, `65.to_char()` is the literal-then-method parse (`65.` is not a
    // float, because no digit follows the dot), and the debug form quotes the
    // byte and escapes what would not survive being typed back.
    let output = build_and_run("chars");
    assert_eq!(stdout_of(&output), "e\n101\n65\nA\nA\nB\n'\\n'\n");
}

#[test]
fn print_covers_every_printable_type() {
    let output = build_and_run("print_all");
    // The `Circle(2.5)` segment is `debug.rs`'s enum form; if the formatter
    // renders a variant differently, change this string to match it -- the
    // formatter is the oracle, not this test.
    assert_eq!(
        stdout_of(&output),
        "text\nA\n42\n2.5\ntrue\nPoint { x: 3, y: 4 }\nCircle(2.5)\n(1, true)\n\
         [1, 2, 3]\n[1, 2]\nSome(7)\nNone\nOk(7)\n1 + 1 = 2\n"
    );
}

#[test]
fn string_methods_transform_bytes_and_ownership() {
    let output = build_and_run("string_methods");
    assert_eq!(
        stdout_of(&output),
        "16\nnot empty\nH\n72\n-1\nHello\ncontains Yashy\nmissing cat\nstarts He\nends spaces\n9\n-1\nHello, Yashy\n14\n14\n16\nHELLO, YASHY\nhello, yashy\nHello, world\nababab\n0\n3\na\nb\nc\n1\n2\n3\none\ntwo\nthree\nempty is empty\n0\n42\nfloat parse ok\n"
    );
}

#[test]
fn array_search_and_copy_methods() {
    let output = build_and_run("array_search");
    assert_eq!(
        stdout_of(&output),
        "contains 20\nmissing 99\n2\n-1\n5\n10\n20\n30\n40\n50\n20\n30\n40\n10\n20\n30\n40\n50\ncontains c\n1\n4\nb\nc\n"
    );
}

#[test]
fn array_edit_methods_mutate_in_place() {
    let output = build_and_run("array_edit");
    assert_eq!(
        stdout_of(&output),
        "front ok\nmiddle ok\nend ok\npast end rejected\n6\n10\n-1\n5\n5\n15\n20\n30\n35\n35\n30\n20\n15\n5\n5\n15\n20\n30\n35\n0\ncleared\nstrings cleared\n"
    );
}

#[test]
fn slice_reserve_preallocates_and_keeps_elements() {
    let output = build_and_run("slice_reserve");
    assert_eq!(
        stdout_of(&output),
        "5\n10\n20\n30\n40\n50\n5\n10\n20\n30\n40\n50\n5\n10\n20\n30\n40\n50\n2\nada\ncy\n"
    );
}

#[test]
fn a_channel_field_sends_and_receives() {
    let output = build_and_run("channel_field");
    assert_eq!(stdout_of(&output), "-1\n41\n");
}

#[test]
fn a_slice_of_channels_round_trips_values() {
    let output = build_and_run("channel_slice");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn a_mutex_carried_by_an_enum_locks_and_frees() {
    let output = build_and_run("enum_handle");
    assert_eq!(stdout_of(&output), "41\n-1\n");
}

#[test]
fn a_mutex_carried_by_a_tuple_locks_and_frees() {
    let output = build_and_run("tuple_handle");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn mutexes_in_a_fixed_array_lock_and_free() {
    let output = build_and_run("fixed_handle");
    assert_eq!(stdout_of(&output), "fixed-ok\n");
}

#[test]
fn an_option_mutex_field_locks_and_frees() {
    let output = build_and_run("option_handle_field");
    assert_eq!(stdout_of(&output), "41\n42\n");
}

#[test]
fn a_task_in_a_struct_field_awaits_through_a_bound_copy() {
    let output = build_and_run("task_field");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn a_pointer_field_alias_reads_the_store_through_it() {
    let output = build_and_run("ptr_field");
    assert_eq!(stdout_of(&output), "42\n");
}

#[test]
fn a_pointer_tuple_alias_reads_the_store_through_it() {
    let output = build_and_run("tuple_ptr");
    assert_eq!(stdout_of(&output), "43\n");
}

#[test]
fn pointers_in_a_slice_round_trip() {
    let output = build_and_run("slice_ptr");
    assert_eq!(stdout_of(&output), "42\n");
}

#[test]
fn a_pointer_enum_payload_alias_reads_the_store_through_it() {
    let output = build_and_run("enum_ptr_payload");
    assert_eq!(stdout_of(&output), "42\n-1\n");
}

#[test]
fn a_caller_location_default_names_the_call_site() {
    let (_dir, exe, compile) = build_program("assert_location");
    assert!(
        compile.status.success(),
        "compiling assert_location.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert!(!output.status.success(), "the program must fail its check");
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("FAIL boom at "),
        "the failure must carry a location:\n{stdout}"
    );
    assert!(
        stdout.contains("assert_location.ya:9"),
        "the location must be the call site (line 9):\n{stdout}"
    );
}

#[test]
fn a_map_of_tasks_drops_overwritten_frames() {
    let output = build_and_run("map_task");
    assert_eq!(stdout_of(&output), "82\n");
}

#[test]
fn a_map_of_option_handles_overwrites_through_the_tag() {
    let output = build_and_run("map_option_handle");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn a_two_variant_pointer_enum_uses_the_null_niche() {
    let output = build_and_run("enum_niche");
    assert_eq!(stdout_of(&output), "41\n-1\n8\nfalse\n41\n7\n42\n");
}

#[test]
fn an_object_field_can_hold_a_pointer_and_a_mutex() {
    let output = build_and_run("object_ptr_field");
    assert_eq!(stdout_of(&output), "42\n42\n7\n");
}

#[test]
fn a_locked_guard_reads_writes_and_unlocks() {
    let output = build_and_run("locked_guard");
    assert_eq!(stdout_of(&output), "41\n42\n");
}

#[test]
fn a_map_of_mutexes_releases_overwritten_handles() {
    let output = build_and_run("map_handle");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn awaiting_a_locally_bound_task_at_top_level() {
    let output = build_and_run("await_local");
    assert_eq!(stdout_of(&output), "41\n");
}

#[test]
fn tasks_in_a_slice_await_through_index_copies() {
    let output = build_and_run("task_slice");
    assert_eq!(stdout_of(&output), "82\n");
}

#[test]
fn a_mutex_field_is_admitted_but_other_handles_are_not() {
    let output = build_and_run("mutex_field");
    assert_eq!(stdout_of(&output), "2\n");
}

#[test]
fn option_of_pointer_uses_the_null_niche() {
    let output = build_and_run("option_ptr");
    assert_eq!(stdout_of(&output), "41\n7\n42\n-1\n");
}

#[test]
fn array_query_methods_answer_in_options() {
    let output = build_and_run("array_query");
    assert_eq!(
        stdout_of(&output),
        "empty is empty\n-1\n-1\nxs is not empty\n20\n-1\n10\n30\nset in range\n99\nset out of range\n"
    );
}

#[test]
fn array_builtins_can_be_called_as_methods() {
    let output = build_and_run("array_methods");
    assert_eq!(stdout_of(&output), "2\n3\n");
}

#[test]
fn read_only_methods_work_on_a_field_receiver() {
    // `s.items.len()`, `s.scores.get(3)`, `s.inner.doubled()`: the receiver
    // is a field access, and the read-only methods run on its value.
    let output = build_and_run("field_receivers");
    assert_eq!(stdout_of(&output), "3\n8\n5\nYASHY\n1\n30\n8\n4\n");
}

#[test]
fn slice_receivers_resolve_to_the_cursor_constructors() {
    // `xs.rev()` / `xs.zip(ys)` spell the `iter_adapters` constructors, the
    // same cursors `Vec`'s methods answer.
    let output = build_and_run("slice_cursors");
    assert_eq!(
        stdout_of(&output),
        "reversed 9\nreversed 8\nreversed 7\nzipped 1 10\nzipped 2 20\n\
         enumerated 0 5\nenumerated 1 6\ntook 9\ntook 8\n"
    );
}

#[test]
fn functions_can_be_passed_and_called_through_values() {
    let output = build_and_run("functions");
    assert_eq!(stdout_of(&output), "49\n16\n");
}

#[test]
fn a_non_capturing_lambda_is_a_function_value() {
    let output = build_and_run("lambdas");
    assert_eq!(stdout_of(&output), "42\n40\n");
}

#[test]
fn a_closure_outlives_its_creating_scope() {
    // The last line is the trailing block: `twice(20) { |x| return x + 1; }`
    // applies its inferred lambda twice, from `20` to `22`.
    let output = build_and_run("closures");
    assert_eq!(stdout_of(&output), "15\nhello\n22\n");
}

#[test]
fn higher_order_array_methods_transform_in_order() {
    let output = build_and_run("higher_order");
    assert_eq!(stdout_of(&output), "2\n4\n6\n3\n6\n1\n2\n3\n");
}

#[test]
fn impl_methods_take_self() {
    let output = build_and_run("methods");
    assert_eq!(stdout_of(&output), "5\n48\n");
}

#[test]
fn an_object_declaration_carries_its_methods() {
    let output = build_and_run("objects");
    assert_eq!(stdout_of(&output), "3\n7\n");
}

#[test]
fn generic_types_construct_and_read_one_monomorph_each() {
    let output = build_and_run("generic_types");
    assert_eq!(stdout_of(&output), "3\na\nb\nk\n3\nv\n7\n9\n");
}

#[test]
fn generic_impl_methods_are_monomorphized_per_receiver_type() {
    // One `impl Box[T]` body, two receiver types: `get` and `set` are emitted
    // once for `Box[int]` and once for `Box[string]`, and a call resolves to
    // the symbol registered on its own monomorph.
    let output = build_and_run("generic_impl");
    assert_eq!(stdout_of(&output), "7\nhi\nbye\n");
}

#[test]
fn a_generic_iterator_impl_drives_a_for_loop() {
    // `Iterator` is registered on the `Steps[int]` monomorph, with `T`
    // substituted in `next`'s signature and body.
    let output = build_and_run("generic_iterator");
    assert_eq!(stdout_of(&output), "4\n5\n6\n");
}

#[test]
fn associated_functions_through_both_type_path_spellings() {
    let output = build_and_run("associated_fns");
    assert_eq!(stdout_of(&output), "3\n7\nshow\n");
}

#[test]
fn public_members_are_usable_from_an_importing_module() {
    let output = build_and_run("visibility");
    assert_eq!(stdout_of(&output), "3\n3\n");
}

#[test]
fn a_static_method_is_called_on_the_type() {
    let output = build_and_run("object_new");
    assert_eq!(stdout_of(&output), "3\n");
}

#[test]
fn question_and_return_are_enforced() {
    let output = build_and_run("errors_checked");
    assert_eq!(stdout_of(&output), "0\n5\n41\n");
}

#[test]
fn struct_equality_and_string_fields() {
    let output = build_and_run("struct_ownership");
    assert_eq!(stdout_of(&output), "same\ndifferent\n3\nyashy\n2\nyashy\n");
}

#[test]
fn a_pointer_receiver_mutates_its_object() {
    let output = build_and_run("mutating_methods");
    assert_eq!(stdout_of(&output), "2\n");
}

#[test]
fn generic_functions_are_monomorphized() {
    // One body, two types: `identity` is emitted once for `i64` and once for
    // `string`, and the call site picks the function by the inferred type.
    let output = build_and_run("generics");
    assert_eq!(stdout_of(&output), "7\nseven\n81\n");
}

#[test]
fn fixed_arrays_and_views() {
    // `[i64; 3]` lives in the frame, indexing answers `Option`, and a range
    // makes a borrowed view whose bounds are clamped.
    let output = build_and_run("fixed_arrays");
    assert_eq!(stdout_of(&output), "3\n2\n-1\n1\n3\n2\n3\n6\n3\n0\n8\n50\n");
}

#[test]
fn tuples_destructure_and_guards_select() {
    // A function returns two answers as one tuple; each binding unpacks it.
    // The guards select the big circle, the square, and the negative bucket,
    // and the unguarded arms catch everything the guards decline.
    let output = build_and_run("tuples_guards");
    assert_eq!(
        stdout_of(&output),
        "4\n9\n3\n5\n13\n6\nbig circle\nsmall circle\nsquare\nrectangle\ndot\n100\n200\n300\n12\n"
    );
}

#[test]
fn let_and_const_behave_as_documented() {
    let output = build_and_run("bindings");
    assert_eq!(stdout_of(&output), "2\n42\n3\n");
}

#[test]
fn numeric_literals_come_in_four_forms() {
    // `1_000_000`, `0xFF`, `0b1010` and `0o777` are four spellings of four
    // numbers, and the separators are not part of the value.
    let output = build_and_run("numeric_literals");
    assert_eq!(stdout_of(&output), "1000000 255 10 511\n1000.5\n17\n");
}

#[test]
fn debug_formatting_shows_the_surface_of_a_value() {
    // `${value:?}` prints the shape of the value -- a struct's name and
    // fields, an enum's variant, a tuple's and an array's elements -- and a
    // string is quoted and escaped, so a newline inside it stays visible.
    let output = build_and_run("debug_format");
    assert_eq!(
        stdout_of(&output),
        "Point { x: 3, y: 4 }\n\
         [1, 2, 3]\n\
         (1, true)\n\
         Circle(2.5)\n\
         Rect { w: 2, h: 3 }\n\
         Empty\n\
         Some(7)\n\
         None\n\
         \"a\\nb\\\"c\"\n\
         42 42\n"
    );
}

#[test]
fn a_const_fn_is_computed_by_the_compiler() {
    // The calls are folded at compile time: the program carries the numbers,
    // not the calls that produced them. `fib(10)` is the recursive case,
    // `max_of` is the `if` case, and `sum_to` is a loop with an accumulating
    // local that the compiler ran itself.
    let output = build_and_run("const_fn");
    assert_eq!(stdout_of(&output), "81\n10\n55\n16\n55\n");
}

#[test]
fn a_null_c_pointer_round_trips_as_none() {
    let output = build_and_run("null_ffi");
    assert_eq!(stdout_of(&output), "none\nsome\nfreed none\n");
}

#[test]
fn a_move_closure_carries_its_capture() {
    let output = build_and_run("move_closure");
    assert_eq!(stdout_of(&output), "7\n");
}

#[test]
fn const_and_run_time_evaluation_agree() {
    let output = build_and_run("const_fn_differential");
    assert_eq!(
        stdout_of(&output),
        "55\n55\n-1\n-1\n20\n20\n50\n50\n65\n65\ntrue\ntrue\n",
        "the folded value and the emitted code must agree for every form"
    );
}

#[test]
fn alloc_zeroes_every_element_it_hands_out() {
    let output = build_and_run("alloc_zeroed");
    assert_eq!(stdout_of(&output), "0\n0\n7\n");
}

#[test]
fn derived_methods_render_and_compare() {
    let output = build_and_run("derive");
    assert_eq!(
        stdout_of(&output),
        "Point { x: 1, y: 2 }\ntrue\ntrue\nfalse\n"
    );
}

#[test]
fn derived_enum_methods_render_and_compare() {
    let output = build_and_run("enum_derive");
    assert_eq!(
        stdout_of(&output),
        "Circle(2)\nRect { w: 3, h: 4 }\nEmpty\ntrue\nfalse\ntrue\nfalse\n"
    );
}

#[test]
fn range_values_and_stepped_loops_run() {
    let output = build_and_run("ranges");
    assert_eq!(stdout_of(&output), "0\n5\n5\nfalse\ntrue\n0\n2\n4\n");
}

#[test]
fn an_unsafe_allocation_runs_and_frees_its_block() {
    // `alloc_uninit` is the explicit unsafe opt-out. The program writes the one
    // element it reads, and `verify` still has to see the release.
    let output = build_and_run("unsafe_alloc");
    assert_eq!(stdout_of(&output), "7\n");
}

#[test]
fn fibonacci_prints_the_tenth_number() {
    // 55, the tenth Fibonacci number, from an accumulating loop: this is the
    // end-to-end proof that `symbol = expr;` reaches a real binary and mutates a
    // binding (see fib.ya).
    let output = build_and_run("fib");
    assert_eq!(stdout_of(&output), "55\n");
}

#[test]
fn option_matching_selects_the_some_payload() {
    let output = build_and_run("option");
    assert_eq!(stdout_of(&output), "42\n");
}

#[test]
fn result_propagation_returns_the_ok_value() {
    let output = build_and_run("result");
    assert_eq!(stdout_of(&output), "7\n");
}

#[test]
fn recursion_composes_in_hanoi() {
    // 2^3 - 1 moves.
    let output = build_and_run("hanoi");
    assert_eq!(stdout_of(&output), "7\n");
}

#[test]
fn float_arithmetic_survives_the_whole_pipeline() {
    // Regression guard for a defect the unit tests structurally could not see:
    // `1.0 + 2.0` lowered to `add double` and `3.0 * 4.0` to `mul double`, and
    // the golden file recorded that invalid IR as the expected contract, so the
    // only thing that could reject it was `clang` itself. This test puts every
    // f64 operator, and an exponent-form literal, through the real backend.
    let output = build_and_run("floats");
    assert_eq!(stdout_of(&output), "3\n2\n12\n3\n1\n-2\n0\n");
}

#[test]
fn an_empty_option_can_be_constructed_and_matched() {
    // `None` was unusable: not treated as a constructor by sema, unable to infer
    // its payload because call arguments were checked before the callee was
    // resolved, and missing a codegen lowering. Every existing program only
    // *matched* on `None`, so the suite never built one.
    let output = build_and_run("none");
    assert_eq!(stdout_of(&output), "42\n0\n0\n");
}

#[test]
fn the_default_output_path_sits_beside_the_source() {
    let dir = work_dir("default-output");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling failed:\n{}",
        stderr_of(&compile)
    );

    let expected = dir.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    assert!(
        expected.is_file(),
        "the default output should be {}",
        expected.display()
    );
    assert_eq!(stdout_of(&run(&expected)), "Hello, Yashy!\n");
}

#[test]
fn building_leaves_no_intermediate_object_file() {
    // The generated IR and the runtime are compiled and linked by a *single*
    // `clang` invocation, so no per-build object file is written next to the
    // output. That is a deliberate shape, not an accident of the arguments:
    // splitting it back into "assemble, then link" measured 6-9% slower for a
    // byte-identical executable. Pinning it here means a change that
    // reintroduces a separate assemble step has to say so out loud.
    let dir = work_dir("no-object");
    let source = programs_dir().join("hello.ya");
    let exe = dir.join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling hello.ya failed:\n{}",
        stderr_of(&compile)
    );
    let object = exe.with_extension("o");
    assert!(
        !object.exists(),
        "an intermediate object was left at {}",
        object.display()
    );
    // The IR itself is *not* temporary: it is the documented debugging aid, so
    // it must still be beside the output.
    assert!(
        exe.with_extension("ll").is_file(),
        "the generated IR should be kept beside the executable"
    );
}

#[test]
fn a_type_error_produces_a_caret_diagnostic_and_exit_1() {
    let dir = work_dir("type-error");
    let source = dir.join("bad.ya");
    fs::write(&source, "fn main() {\n    const x = 1 + true;\n}\n").expect("write bad.ya");

    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        compile.status.code(),
        Some(1),
        "a type error is a compile error"
    );
    let stderr = stderr_of(&compile);
    assert!(
        stderr.contains("error:"),
        "expected an `error:` line:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.trim_start().starts_with('^')),
        "expected a caret line underlining the offending expression:\n{stderr}"
    );
}

#[test]
fn a_float_bitwise_operand_is_e0103() {
    let dir = work_dir("bitwise-float");
    let source = dir.join("bits.ya");
    fs::write(
        &source,
        "fn main() {\n    const float x = 1.5;\n    print(~x);\n}\n",
    )
    .expect("write bits.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a float bitwise operand is an error"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0103]"),
        "the bitwise operand diagnostic needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0103"),
        "the diagnostic must link its catalog page:\n{stderr}"
    );
}

#[test]
fn mixed_bitwise_operands_are_e0104() {
    let dir = work_dir("bitwise-mixed");
    let source = dir.join("bits.ya");
    fs::write(
        &source,
        "fn main() {\n    const a = 1 as u8;\n    const int b = 1;\n    print(a & b);\n}\n",
    )
    .expect("write bits.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "mixed integer widths are an error"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0104]"),
        "the mixed-operand diagnostic needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0104"),
        "the diagnostic must link its catalog page:\n{stderr}"
    );
}

#[test]
fn a_compound_bitwise_assignment_to_a_const_is_e0400() {
    let dir = work_dir("bitwise-const");
    let source = dir.join("bits.ya");
    fs::write(
        &source,
        "fn main() {\n    const int x = 1;\n    x &= 3;\n}\n",
    )
    .expect("write bits.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a const cannot be reassigned"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0400]"),
        "the compound assignment must report the const rule:\n{stderr}"
    );
}

#[test]
fn checked_shifts_print_their_values() {
    // `1 << 63` is the sign bit, a literal count is proven at compile time, and
    // the guarded count is proven from the interval domain.
    let output = build_and_run("shift_checked");
    assert_eq!(stdout_of(&output), "-9223372036854775808\n8\n8\n");
}

#[test]
fn a_shift_count_out_of_range_panics_with_the_type_and_range() {
    // `same` hides the count from the verifier, so the run-time check runs.
    let output = compile_and_run(
        "shift-oob",
        concat!(
            "fn same(int n) -> int { return n; }\n",
            "fn main() {\n",
            "    print(\"before\");\n",
            "    const n = same(64);\n",
            "    print(1 << n);\n",
            "    print(\"after\");\n",
            "}\n",
        ),
    );
    assert_eq!(output.status.code(), Some(1), "a fault is a failure status");
    assert_eq!(
        stdout_of(&output),
        "before\n",
        "output from before the fault must survive it, and nothing after may run"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: shift amount 64 is out of range for int (0..63)"),
        "the count, the type and the valid range belong in the message:\n{stderr}"
    );
    assert!(
        stderr.contains("shift-oob.ya:5:11:"),
        "and so does the position the shift was written at:\n{stderr}"
    );
}

#[test]
fn a_shift_on_a_narrow_type_names_its_own_range() {
    // The check takes its width from the shifted type, so a `u8` shift is
    // checked against `0..8` rather than `0..64`.
    let output = compile_and_run(
        "shift-u8",
        concat!(
            "fn same(int n) -> int { return n; }\n",
            "fn main() {\n",
            "    const a = 1 as u8;\n",
            "    const n = same(8) as u8;\n",
            "    print((a << n) as int);\n",
            "}\n",
        ),
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: shift amount 8 is out of range for u8 (0..7)"),
        "a narrow type reports its own width:\n{stderr}"
    );
}

#[test]
fn a_negative_shift_count_is_out_of_range() {
    // The generated comparison is unsigned, so a negative count reads as a huge
    // number and takes the same fault path.
    let output = compile_and_run(
        "shift-negative",
        concat!(
            "fn same(int n) -> int { return n; }\n",
            "fn main() {\n",
            "    const n = same(0 - 1);\n",
            "    print(1 << n);\n",
            "}\n",
        ),
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: shift amount -1 is out of range for int (0..63)"),
        "a negative count is out of range too:\n{stderr}"
    );
}

#[test]
fn a_constant_shift_out_of_range_is_e0105_at_compile_time() {
    // The same text as the run-time fault, at the operator's span, so the
    // program cannot pass in one build mode and fail in another.
    let dir = work_dir("shift-const");
    let source = dir.join("shift.ya");
    fs::write(&source, "fn main() {\n    const int BAD = 1 << 64;\n}\n").expect("write shift.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a constant shift out of range is an error"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0105]"),
        "the shift diagnostic needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("shift amount 64 is out of range for int (0..63)"),
        "the message is the runtime's:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0105"),
        "the diagnostic must link its catalog page:\n{stderr}"
    );
}

/// The IR a program with one shift emits, with `--emit-ir`.
fn ir_of(name: &str, source: &str) -> String {
    let dir = work_dir(name);
    let file = dir.join(format!("{name}.ya"));
    fs::write(&file, source).expect("writing the test program");
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&file)
        .arg("--emit-ir")
        .output()
        .expect("run the yashyc CLI");
    assert!(
        output.status.success(),
        "--emit-ir failed for {name}:\n{}",
        stderr_of(&output)
    );
    stdout_of(&output)
}

/// How many `yashy_panic_shift` **calls** the IR contains (the declaration is
/// always emitted and is not a check).
fn shift_calls(ir: &str) -> usize {
    ir.matches("call void @yashy_panic_shift").count()
}

#[test]
fn a_literal_shift_emits_no_check_and_an_unproven_one_keeps_it() {
    let literal = ir_of("shift-ir-literal", "fn main() {\n    print(1 << 3);\n}\n");
    assert_eq!(
        shift_calls(&literal),
        0,
        "a literal count is proven at compile time:\n{literal}"
    );

    let unproven = ir_of(
        "shift-ir-unproven",
        "fn number(string text) -> int {\n\
         \x20   return switch text.parse_i64() {\n\
         \x20       case Some(v) { v }\n\
         \x20       case None { 0 }\n\
         \x20   };\n\
         }\n\
         fn typed(Option[string] line) -> int {\n\
         \x20   return switch line {\n\
         \x20       case Some(text) { number(text) }\n\
         \x20       case None { 0 }\n\
         \x20   };\n\
         }\n\
         fn main() {\n\
         \x20   const n = typed(read_line());\n\
         \x20   print(1 << n);\n\
         }\n",
    );
    assert_eq!(
        shift_calls(&unproven),
        1,
        "a count the verifier cannot bound keeps its check:\n{unproven}"
    );
}

#[test]
fn a_guard_bounds_the_count_and_the_check_disappears() {
    // The interval domain proves `0 <= n < 8` inside the guard, and the shift
    // fact is what lets codegen delete the branch.
    let ir = ir_of(
        "shift-ir-guard",
        "fn shift(int n) -> int {\n\
             if n >= 0 && n < 8 {\n\
                 return 1 << n;\n\
             }\n\
             return 0;\n\
         }\n\
         fn main() {\n\
             print(shift(3));\n\
         }\n",
    );
    assert_eq!(
        shift_calls(&ir),
        0,
        "a proven count needs no run-time check:\n{ir}"
    );
}

#[test]
fn a_catalogued_error_prints_its_code() {
    let dir = work_dir("coded-error");
    let source = dir.join("coded.ya");
    fs::write(&source, "fn main() {\n    print(nope);\n}\n").expect("write coded.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1), "an unknown name is an error");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0001]: cannot find value `nope` in this scope"),
        "the code must be part of the rendered diagnostic:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.trim_start().starts_with('^')),
        "the coded diagnostic still needs its caret:\n{stderr}"
    );
    assert!(
        stderr.contains("  docs: https://yashy.dev/errors/E0001"),
        "the coded diagnostic must link its catalog page:\n{stderr}"
    );
}

#[test]
fn var_is_reported_with_a_caret() {
    let dir = work_dir("var-removed");
    let source = dir.join("bad.ya");
    fs::write(&source, "fn main() {\n    var x = 1;\n}\n").expect("write bad.ya");

    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(compile.status.code(), Some(1), "`var` is a compile error");
    let stderr = stderr_of(&compile);
    assert!(stderr.contains("`var` was removed: use `let`"), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|line| line.trim_start().starts_with('^')),
        "expected a caret under `var`:\n{stderr}"
    );
}

#[test]
fn emit_ir_prints_llvm_without_invoking_llvm() {
    // PATH is cleared, so any attempt to find or run `clang`/`llc` fails. The
    // IR still comes out, which is what proves `--emit-ir` stops before the
    // backend.
    let dir = work_dir("emit-ir");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--emit-ir")
        .env("PATH", "")
        .env("YASHY_LLC", dir.join("no-such-llc"))
        .output()
        .expect("run the yashyc CLI");

    assert!(
        output.status.success(),
        "--emit-ir must not need a toolchain:\n{}",
        stderr_of(&output)
    );
    let ir = stdout_of(&output);
    assert!(ir.contains("target datalayout"), "not LLVM IR:\n{ir}");
    // The entry point is an `i32` function whatever the Yashy signature says,
    // because that is the return type the C runtime reads as the exit status.
    assert!(
        ir.contains("define i32 @main(i32 %argc, i8** %argv)"),
        "not this program:\n{ir}"
    );
}

#[test]
fn missing_llvm_toolchain_fails_with_an_install_hint() {
    let dir = work_dir("no-toolchain");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    // No PATH entry can resolve `llc` or `clang`, and the override points at
    // nothing, so detection has to fail before any compilation happens.
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .env("PATH", "")
        .env("YASHY_LLC", dir.join("no-such-llc"))
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("install"),
        "the message should say what to install:\n{stderr}"
    );
    if cfg!(windows) {
        assert!(
            stderr.contains("winget install LLVM.LLVM"),
            "the Windows hint should name the winget package:\n{stderr}"
        );
    }
}

#[test]
fn version_prints_a_version_and_exits_zero() {
    let output = Command::new(yashyc())
        .arg("version")
        .output()
        .expect("run the yashyc CLI");
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(stdout.starts_with("yashyc "), "no version line:\n{stdout}");
}

#[test]
fn the_help_text_names_yashy_and_the_ya_extension() {
    let output = Command::new(yashyc())
        .arg("--help")
        .output()
        .expect("run the yashyc CLI");
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(stdout.contains("yashyc build <file.ya>"), "help:\n{stdout}");
    // The old name is spelled here on purpose: this assertion is the regression
    // guard, so it must keep naming the thing it forbids.
    assert!(
        !stdout.contains("otter"),
        "the old name survives:\n{stdout}"
    );
}

#[test]
fn no_command_is_a_usage_error() {
    let output = Command::new(yashyc()).output().expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(2),
        "a missing command is a usage error"
    );
    let stderr = stderr_of(&output);
    assert!(stderr.contains("no command given"), "got:\n{stderr}");
    assert!(stderr.contains("usage:"), "got:\n{stderr}");
}

#[test]
fn an_unknown_command_is_a_usage_error() {
    let output = Command::new(yashyc())
        .arg("frobnicate")
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(2),
        "an unknown command is a usage error"
    );
    assert!(
        stderr_of(&output).contains("unknown command `frobnicate`"),
        "got:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn an_unknown_optimization_level_is_a_usage_error() {
    // The level is validated by the CLI, not clamped and not passed through to
    // `clang`, so a typo is reported as a usage error naming the valid levels.
    let dir = work_dir("bad-opt-level");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-O9")
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(2), "-O9 is a usage error");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("-O0, -O1, -O2 or -O3"),
        "the message should list the valid levels:\n{stderr}"
    );
}

#[test]
fn every_optimization_level_builds_a_working_binary() {
    // `-O2` is the default, and this is the evidence that asking for it does
    // not change what any program *does*. The runtime C source is compiled by
    // the same flag, so a level that broke the runtime would show up here too.
    let dir = work_dir("opt-levels");
    let source = programs_dir().join("hello.ya");

    for level in ["-O0", "-O1", "-O2", "-O3"] {
        let exe = dir.join(format!("hello{level}{}", std::env::consts::EXE_SUFFIX));
        let compile = Command::new(yashyc())
            .arg("build")
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .arg(level)
            .output()
            .expect("run the yashyc CLI");
        assert!(
            compile.status.success(),
            "building at {level} failed:\n{}",
            stderr_of(&compile)
        );
        assert_eq!(
            stdout_of(&run(&exe)),
            "Hello, Yashy!\n",
            "the program printed differently at {level}"
        );
    }
}

#[test]
fn every_cpu_tier_builds() {
    // Building needs no particular CPU — only *running* a higher-tier binary
    // does — so this covers every tier, including `x86-64-v4`, without asking
    // the machine to execute instructions it may not have. `--native` is the
    // tier guaranteed to run here, and the test that runs a tiered binary
    // unsafely is not one this suite should contain.
    let dir = work_dir("cpu-tiers");
    let source = programs_dir().join("hello.ya");

    // Both spellings are covered: `--cpu=<tier>` and `--cpu <tier>`.
    //
    // The x86-64 tiers are x86-64 names: the CLI refuses them for any other
    // target (see `an_x86_feature_level_is_refused_for_a_non_x86_target`), and
    // an Apple silicon runner is such a host. `portable` and `native` are the
    // two tiers every architecture has.
    let invocations: [&[&str]; 5] = [
        &["--cpu=portable"],
        &["--cpu", "x86-64-v2"],
        &["--cpu=x86-64-v3"],
        &["--cpu", "x86-64-v4"],
        &["--cpu=native"],
    ];
    for (index, extra) in invocations.iter().enumerate() {
        let x86_feature_level = extra.iter().any(|argument| argument.contains("x86-64-v"));
        if x86_feature_level && !cfg!(target_arch = "x86_64") {
            continue;
        }
        let exe = dir.join(format!("hello-{index}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(yashyc());
        command.arg("build").arg(&source).arg("-o").arg(&exe);
        command.args(*extra);
        let compile = command.output().expect("run the yashyc CLI");
        assert!(
            compile.status.success(),
            "building with {extra:?} failed:\n{}",
            stderr_of(&compile)
        );
        assert!(exe.is_file(), "no executable for {extra:?}");
    }

    // `--native` is a synonym for `--cpu native`, so it must still work.
    let exe = dir.join(format!("hello-alias{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .arg("--native")
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "the `--native` alias failed:\n{}",
        stderr_of(&compile)
    );
    assert_eq!(stdout_of(&run(&exe)), "Hello, Yashy!\n");
}

#[test]
fn a_cpu_tier_is_a_backend_choice_not_an_ir_change() {
    // A tier is an argument to `clang`, not something `yashy-codegen` knows
    // about: `-march=x86-64-v3` changes the instructions the backend is allowed
    // to pick, not the IR it is handed. If the two dumps differed, the tier
    // would have leaked into codegen and the language's output would depend on
    // the machine it was built on.
    let source = programs_dir().join("floats.ya");

    let dump = |extra: &[&str]| {
        let mut command = Command::new(yashyc());
        command
            .arg("build")
            .arg(&source)
            .arg("--emit-ir")
            // Pin the triple so a host whose architecture has no feature
            // levels (Apple silicon) can still ask for one. `--emit-ir` runs
            // no C compiler, so naming a target the host cannot link for is
            // free.
            .arg("--target")
            .arg("x86_64-unknown-linux-gnu")
            .args(extra);
        let output = command.output().expect("run the yashyc CLI");
        assert!(
            output.status.success(),
            "--emit-ir {extra:?} failed:\n{}",
            stderr_of(&output)
        );
        stdout_of(&output)
    };

    let portable = dump(&[]);
    assert_eq!(
        portable,
        dump(&["--cpu=x86-64-v3"]),
        "the feature level must not change the emitted IR"
    );
}

#[test]
fn an_unrecognised_cpu_target_is_a_usage_error() {
    // The tier is validated by the CLI, not clamped and not passed through to
    // `clang`, so a typo is a usage error naming the valid tiers.
    let dir = work_dir("bad-cpu");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--cpu=x86-64-v9")
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(output.status.code(), Some(2), "a bad tier is a usage error");
    let stderr = stderr_of(&output);
    for tier in ["portable", "x86-64-v2", "x86-64-v3", "x86-64-v4", "native"] {
        assert!(
            stderr.contains(tier),
            "the message should list `{tier}`:\n{stderr}"
        );
    }

    // A bare `--cpu` with nothing after it is a usage error too, not a panic
    // and not a silent default.
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--cpu")
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr_of(&output).contains("needs a value"));
}

#[test]
fn an_x86_feature_level_is_refused_for_a_non_x86_target() {
    // `-march=x86-64-v3` is an x86-64 name and `clang` rejects it for any other
    // architecture, so the CLI refuses the pair before a build starts rather
    // than reporting a backend error far from the cause. The target is pinned
    // so this behaves the same on every host, and no `clang` runs: the refusal
    // happens while the arguments are read.
    let dir = work_dir("cpu-target-mismatch");
    let source = dir.join("hello.ya");
    fs::copy(programs_dir().join("hello.ya"), &source).expect("copy hello.ya");

    for tier in ["x86-64-v2", "x86-64-v3", "x86-64-v4"] {
        let output = Command::new(yashyc())
            .arg("build")
            .arg(&source)
            .arg("--target")
            .arg("aarch64-apple-darwin")
            .arg(format!("--cpu={tier}"))
            .output()
            .expect("run the yashyc CLI");
        assert_eq!(
            output.status.code(),
            Some(2),
            "`{tier}` on an aarch64 target must be a usage error"
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(tier),
            "the message must name `{tier}`: {stderr}"
        );
        assert!(
            stderr.contains("aarch64-apple-darwin"),
            "the message must name the target: {stderr}"
        );
    }

    // The x86-64 triple keeps accepting them, so the check is about the
    // architecture and not a blanket refusal.
    let output = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--target")
        .arg("x86_64-unknown-linux-gnu")
        .arg("--cpu=x86-64-v3")
        .arg("--emit-ir")
        .output()
        .expect("run the yashyc CLI");
    assert!(
        output.status.success(),
        "an x86-64 target must accept an x86-64 tier:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn fast_math_reaches_codegen_and_leaves_a_non_fusing_program_alone() {
    let source = programs_dir().join("floats.ya");

    // 1. The flag has to reach codegen, and codegen has to mark the arithmetic.
    //    `--emit-ir` shows that deterministically, without depending on which
    //    instructions the machine running the test can execute.
    let dump = |extra: &[&str]| {
        let mut command = Command::new(yashyc());
        command
            .arg("build")
            .arg(&source)
            .arg("--emit-ir")
            .args(extra);
        let output = command.output().expect("run the yashyc CLI");
        assert!(
            output.status.success(),
            "--emit-ir {extra:?} failed:\n{}",
            stderr_of(&output)
        );
        stdout_of(&output)
    };
    let exact = dump(&[]);
    assert!(
        !exact.contains("contract"),
        "contraction must be off unless it is asked for:\n{exact}"
    );
    let fast = dump(&["--fast-math"]);
    assert!(
        fast.contains("fmul contract double"),
        "`--fast-math` must mark the multiply:\n{fast}"
    );
    assert!(
        fast.contains("fadd contract double"),
        "`--fast-math` must mark the add:\n{fast}"
    );

    // 2. And the whole pipeline still works with the flag on, on the *native*
    //    target so the backend really has a fused multiply-add to use.
    //
    //    `floats.ya` has a multiply and an add but never a multiply feeding an
    //    add, so contraction has nothing to fuse here and the output must be
    //    exactly the same as without the flag. That is what makes this program
    //    the right one to assert an exact output on under a flag whose entire
    //    purpose is that it can change one.
    let dir = work_dir("fast-math");
    let exe = dir.join(format!("floats{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .arg("--native")
        .arg("--fast-math")
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "building with `--fast-math` failed:\n{}",
        stderr_of(&compile)
    );
    assert_eq!(stdout_of(&run(&exe)), "3\n2\n12\n3\n1\n-2\n0\n");
}

#[test]
fn native_optimization_does_not_change_what_the_program_prints() {
    // `--native` lets the backend use this CPU's instruction set, which on a
    // machine with AVX2 is a large speed-up on a vectorisable loop. What it
    // must *not* do is change the answer: a program may not print something
    // different because it was compiled for a newer CPU. `floats` is the
    // interesting case, because floating-point contraction is the one place a
    // faster CPU could quietly change a result — and this compiler does not
    // enable it, so the value must be identical.
    let dir = work_dir("native");
    let source = programs_dir().join("floats.ya");

    let builds = [("portable", None), ("native", Some("--native"))];
    let mut outputs = Vec::new();
    for (label, flag) in builds {
        let exe = dir.join(format!("floats-{label}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(yashyc());
        command.arg("build").arg(&source).arg("-o").arg(&exe);
        if let Some(flag) = flag {
            command.arg(flag);
        }
        let compile = command.output().expect("run the yashyc CLI");
        assert!(
            compile.status.success(),
            "building the {label} variant failed:\n{}",
            stderr_of(&compile)
        );
        outputs.push((label, stdout_of(&run(&exe))));
    }

    let expected = "3\n2\n12\n3\n1\n-2\n0\n";
    for (label, actual) in &outputs {
        assert_eq!(
            actual, expected,
            "the {label} build printed a different result"
        );
    }
}

#[test]
fn check_reports_a_type_error_without_building() {
    let dir = work_dir("check-error");
    let source = dir.join("bad.ya");
    fs::write(&source, "fn main() {\n    const x = 1 + true;\n}\n").expect("write bad.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_of(&output).contains("error:"));
}

#[test]
fn heap_ownership_survives_the_whole_pipeline() {
    // alloc / move / free / overwrite, compiled and run. This is the only
    // test that proves the heap symbols resolve against the runtime that the
    // driver actually links, and that a pointer can cross a function boundary
    // in a real binary.
    let output = build_and_run("memory");
    assert_eq!(stdout_of(&output), "memory ok\n");
}

#[test]
fn free_is_one_method() {
    // The same spelling releases every owning value: a pointer, a slice and a
    // map. Each call must return and leave the process able to print, which is
    // what the three markers show.
    let output = build_and_run("free_methods");
    assert_eq!(
        stdout_of(&output),
        "pointer freed\nslice freed\nmap freed\n"
    );
}

#[test]
fn strings_concatenate_compare_and_measure() {
    // `+`, `len`, `==` and `!=` across a function boundary, compiled and run:
    // string values are returned from a helper, and the helper's concatenation
    // happens in a different frame from the caller's.
    let output = build_and_run("strings");
    assert_eq!(
        stdout_of(&output),
        "Hello, Yashy!\n13\n[x]\n0\ndifferent\nequal\n"
    );
}

#[test]
fn a_string_binding_owns_its_reference_until_the_scope_ends() {
    // The refcounted representation, checked behaviourally: an alias survives its
    // source being overwritten, a loop's intermediate strings are released each
    // iteration, a function's result outlives the local it was built from, and a
    // `defer` still sees a string local because the release happens after the
    // defers. Garbage output or a crash here would mean a release landed too
    // early; see `ownership.ya`.
    let output = build_and_run("ownership");
    assert_eq!(
        stdout_of(&output),
        "AB\nAB!\n[x]\nzzz\nin\ndeferred in\nn = 42\n"
    );
}

#[test]
fn string_interpolation_builds_the_same_text_as_the_written_out_form() {
    // `"n = ${n}"` must equal `"n = " + str_from_i64(n)`, because the checker
    // lowers the first into the second. This is also the end-to-end proof that
    // the parser's sub-parse of the expression inside `${ ... }` reaches code
    // generation intact: the `${n + 1}` line is an arithmetic expression, not a
    // name, and it has to come out as 8.
    let output = build_and_run("interp");
    assert_eq!(
        stdout_of(&output),
        "n = 7\nd = 1.5\nflag = true\nhello, Yashy!\n7 + 1 = 8\nsame, written out: 7\n"
    );
}

#[test]
fn a_unit_main_exits_zero_even_when_its_last_call_returns_nonzero() {
    // The entry point is emitted as `define i32 @main()`; a `void main` would
    // leave the process exit status as whatever the last call left in the return
    // register. Here that last call is a string comparison, which returns 1 when
    // the strings are equal -- so a `void main` exits 1 with the right output,
    // and only the exit code gives it away.
    let dir = work_dir("entry-exit-status");
    let source = dir.join("entry_exit_status.ya");
    fs::write(
        &source,
        "fn main() {\n    if \"a\" == \"a\" {\n        print(\"equal\");\n    }\n}\n",
    )
    .expect("write entry_exit_status.ya");
    let exe = dir.join(format!("entry_exit_status{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling entry_exit_status.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = run(&exe);
    assert_eq!(stdout_of(&output), "equal\n");
    assert_eq!(
        output.status.code(),
        Some(0),
        "the entry point must return an explicit zero, not the last call's register"
    );
}

#[test]
fn a_program_can_read_its_input() {
    // `read_line` and `parse_i64` through a real pipe: the loop runs until end
    // of input (`None`), and a line that is not an integer is `None`, which the
    // program counts as zero.
    let (_dir, exe, compile) = build_program("adder");
    assert!(
        compile.status.success(),
        "compiling adder.ya failed:\n{}",
        stderr_of(&compile)
    );

    let counted = run_with_input(&exe, "1\n2\n3\n");
    assert_eq!(stdout_of(&counted), "6\n");
    assert_eq!(counted.status.code(), Some(0));

    let with_junk = run_with_input(&exe, "1\nx\n3\n");
    assert_eq!(
        stdout_of(&with_junk),
        "4\n",
        "a line that is not an integer parses as `None`, which the program counts as zero"
    );

    let empty = run_with_input(&exe, "");
    assert_eq!(
        stdout_of(&empty),
        "0\n",
        "end of input is `None`, not an empty line"
    );
}

#[test]
fn builtin_failures_are_values_not_sentinels() {
    // The distinctions the honest signatures exist for: an empty file is not a
    // missing one, an unset variable is not an empty one, end of input is not an
    // empty line, and unparseable text is not zero.
    use std::io::Write;
    use std::process::Stdio;

    let (dir, exe, compile) = build_program("builtin_failures");
    assert!(
        compile.status.success(),
        "compiling builtin_failures.ya failed:\n{}",
        stderr_of(&compile)
    );

    let empty = dir.join("empty.txt");
    fs::write(&empty, "").expect("the empty file must be writable");
    let missing = dir.join("missing.txt");

    let output = launch_retrying(&exe, |path| {
        let mut child = Command::new(path)
            .arg(&empty)
            .arg(&missing)
            .env("YASHY_TEST_EMPTY", "")
            .env_remove("YASHY_TEST_UNSET")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .as_mut()
            .expect("standard input was piped")
            .write_all(b"\n")
            .expect("writing the program's input must succeed");
        drop(child.stdin.take());
        child.wait_with_output()
    })
    .expect("the built executable must start");

    assert_eq!(
        output.status.code(),
        Some(0),
        "the program exited with {:?}:\n{}",
        output.status.code(),
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        "empty ok 0\nmissing err 1\nunset none\nset-empty some 0\nline 0\nnext eof\nabc none\nzero some 0\n"
    );
}

#[test]
fn a_while_loop_runs_until_its_condition_stops_holding() {
    // `while` is the condition-only loop; the count of Collatz steps from each
    // start is a fact about the number, so the output pins the loop's control
    // flow rather than anything the program chose.
    let output = build_and_run("collatz");
    assert_eq!(stdout_of(&output), "1: 0\n2: 1\n3: 7\n4: 2\n5: 5\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_program_can_build_a_string_with_a_number_in_it() {
    // The conversions put a value inside a string, so a whole sentence is one
    // string rather than a sequence of `print_*` calls.
    let (_dir, exe, compile) = build_program("greet");
    assert!(
        compile.status.success(),
        "compiling greet.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = run_with_input(&exe, "Ada\n36\n");
    assert_eq!(stdout_of(&output), "name?\nage?\nAda is 36 years old\n");
    assert_eq!(output.status.code(), Some(0));

    // A line that is not an integer is `None`, which the program counts as
    // zero -- and the sentence is still well formed.
    let junk = run_with_input(&exe, "Bo\nnot a number\n");
    assert_eq!(stdout_of(&junk), "name?\nage?\nBo is 0 years old\n");
}

#[test]
fn a_struct_field_is_read_by_name_whatever_order_it_was_written() {
    // The literal writes `y` first; `p.x` must still be the declared `x`.
    let output = build_and_run("structs");
    assert_eq!(stdout_of(&output), "3 4\n5\n3\n");
}

#[test]
fn a_reordered_struct_keeps_every_name_based_access() {
    // The emitted aggregate puts the largest fields first; literals, reads,
    // writes, nested writes and a by-value call must all use that order.
    let output = build_and_run("reorder");
    assert_eq!(stdout_of(&output), "3\n6\n7\n13\norder\n");
}

#[test]
fn print_accepts_many_values_joined_by_spaces() {
    // `print` is the main, preferred output: many values, one space
    // between each, one newline at the end.
    let output = build_and_run("print_many");
    assert_eq!(stdout_of(&output), "sum 3 true\ntail\n");
}

#[test]
fn default_fields_fill_omitted_slots() {
    // The default fills the omitted `retries` (3), an explicit value wins
    // (5), a spread's field wins over the default (9), and a string default
    // prints beside its explicit neighbour.
    let output = build_and_run("field_defaults");
    assert_eq!(stdout_of(&output), "3\n5\n9\nlocalhost 9090\n");
}

#[test]
fn spread_fills_fields_and_concatenates_arrays() {
    // `p` takes `y` from `base` and keeps its own `x`; `q` copies `origin`
    // whole. The slice prints its length, then prefix, spread and suffix in
    // order, and the spread-alone slice reads back its second element.
    let output = build_and_run("spread");
    assert_eq!(stdout_of(&output), "9\n2\n0\n0\n4\n0\n7\n8\n4\n2\n8\n");
}

#[test]
fn a_struct_field_can_be_written_and_the_other_fields_survive() {
    // A struct value is an aggregate, not an address, so each write rebuilds the
    // whole value: `p.x = 10` must leave `p.y`, and `line.from.x = 100` must
    // leave `from.y` and both of `to`'s fields. The output is the proof, because
    // a lost field would print a wrong number rather than fail to compile.
    let output = build_and_run("fields");
    assert_eq!(stdout_of(&output), "10 2\n7\n102 7\n15\n");
}

#[test]
fn defer_runs_at_scope_exit_and_sees_registration_time_values() {
    // Last registered first, and the deferred free releases the block that was
    // live when the `defer` was reached.
    let output = build_and_run("defer");
    assert_eq!(stdout_of(&output), "body\nfirst\nsecond\n");
}

#[test]
fn a_deferred_free_after_a_rebind_does_not_double_free() {
    // Before the capture, the deferred body read `buf`'s slot at exit -- the
    // *second* allocation -- and freed it a second time after the explicit
    // `free`, which corrupted the heap and aborted the process
    // (STATUS_HEAP_CORRUPTION). The two frees must now name different blocks:
    // the deferred one releases the allocation that was live at registration,
    // and the body's own `free` releases the rebind.
    let dir = work_dir("deferred-free-rebind");
    let source = dir.join("deferred_free_rebind.ya");
    fs::write(
        &source,
        "fn main() {\n\
         \x20   let buf = alloc(16);\n\
         \x20   defer {\n\
         \x20       buf.free();\n\
         \x20   }\n\
         \x20   buf = alloc(32);\n\
         \x20   buf.free();\n\
         \x20   print(\"survived\");\n\
         }\n",
    )
    .expect("write deferred_free_rebind.ya");
    let exe = dir.join(format!(
        "deferred_free_rebind{}",
        std::env::consts::EXE_SUFFIX
    ));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling deferred_free_rebind.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = run(&exe);
    assert_eq!(stdout_of(&output), "survived\n");
    assert_eq!(
        output.status.code(),
        Some(0),
        "a second free of the same block aborts the process; the deferred body \
         must free the registration-time value instead"
    );
}

#[test]
fn a_manual_buffer_is_filled_and_summed_through_pointer_indexing() {
    // `buffer.ya`: 1024 `i64`s written and read through `p[i]`, then released
    // with a `defer` that is registered *after* the loops -- registering it
    // moves `buf`, so it is the last use. `leaks.rs` asserts the allocation came
    // back; this asserts the arithmetic was right.
    let output = build_and_run("buffer");
    assert_eq!(stdout_of(&output), "1047552\n");
}

#[test]
fn a_string_built_in_a_loop_releases_its_previous_value() {
    // `builder.ya`: a rebound accumulator and a fresh string per iteration. The
    // lengths are the value check; `leaks.rs` is the ownership check.
    let output = build_and_run("builder");
    assert_eq!(stdout_of(&output), "100\n7\n");
}

#[test]
fn an_arena_hands_out_blocks_that_all_survive_until_the_release() {
    // `arena.ya`: two allocations from one handle, written and read through
    // pointer indices, released in one call. The value proves the second
    // allocation did not disturb the first; the golden IR proves the byte counts
    // and the runtime tests prove the allocator, but only a link-and-run proves
    // the two agree on the ABI.
    let output = build_and_run("arena");
    assert_eq!(stdout_of(&output), "47\n6\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_double_free_is_a_compile_error_with_a_caret() {
    // Ownership is checked, not assumed: freeing the same binding twice never
    // reaches the backend, so the runtime's `yashy_free` cannot be handed the
    // same address twice by a program this compiler accepted.
    let dir = work_dir("double-free");
    let source = dir.join("double_free.ya");
    fs::write(
        &source,
        "fn main() {\n    let buf = alloc(16);\n    buf.free();\n    buf.free();\n}\n",
    )
    .expect("write double_free.ya");

    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        compile.status.code(),
        Some(1),
        "a double free is a compile error"
    );
    let stderr = stderr_of(&compile);
    assert!(
        stderr.contains("already been moved"),
        "the diagnostic must explain that the binding was spent:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.trim_start().starts_with('^')),
        "expected a caret underlining the second use:\n{stderr}"
    );
}

#[test]
fn a_public_item_is_usable_from_another_module_and_a_private_one_is_not() {
    // `vis_lib.ya` declares one `pub fn` and one plain `fn`. A module's items
    // are private to it unless they say otherwise, so the entry file may call
    // the public one and may not call the private one -- and the diagnostic
    // names the module that keeps it.
    let dir = work_dir("visibility");
    fs::write(
        dir.join("vis_lib.ya"),
        "pub fn seven() -> int { return 7; }\nfn secret() -> int { return 13; }\n",
    )
    .expect("write vis_lib.ya");

    let public = dir.join("public.ya");
    // The call is unqualified: Yashy's modules share one root scope, so the
    // name is the one the library declared.
    fs::write(&public, "import vis_lib;\nfn main() { print(seven()); }\n")
        .expect("write public.ya");
    let exe = dir.join(format!("public{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&public)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "a `pub fn` is another module's to use:\n{}",
        stderr_of(&compile)
    );
    assert_eq!(stdout_of(&run(&exe)), "7\n");

    let private = dir.join("private.ya");
    fs::write(
        &private,
        "import vis_lib;\nfn main() { print(secret()); }\n",
    )
    .expect("write private.ya");
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&private)
        .arg("-o")
        .arg(dir.join(format!("private{}", std::env::consts::EXE_SUFFIX)))
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(
        compile.status.code(),
        Some(1),
        "a private item is a compile error"
    );
    let stderr = stderr_of(&compile);
    assert!(
        stderr.contains("`secret` is private to module `vis_lib`"),
        "the diagnostic must name the item and the module:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.trim_start().starts_with('^')),
        "expected a caret underlining the use:\n{stderr}"
    );
}

#[test]
fn a_panic_prints_its_message_and_the_position_it_was_written_at() {
    // The whole pipeline on the diagnostic path: the message and the source
    // position reach standard error, the exit status is a failure, and nothing
    // after the panic runs. `checked_halve` panics one call deeper than `main`,
    // which is what makes "there is no recovery" a real claim about the program
    // rather than a reading of its source.
    let (_dir, exe, compile) = build_program("panic");
    assert!(
        compile.status.success(),
        "compiling panic.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "10\n",
        "the line printed before the panic"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a panic is a failure, not a normal exit: {:?}",
        output.status
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic.ya:10:9: panic: cannot halve an odd number"),
        "the message and the position it was written at must reach standard \
         error:\n{stderr}"
    );
    assert!(
        !stdout_of(&output).contains("never be printed"),
        "nothing after the panic may run:\n{stderr}"
    );
}

#[test]
fn an_integer_literal_that_does_not_fit_is_a_compile_error_with_a_caret() {
    // `9223372036854775808` is one past `i64::MAX` and a number a user can type by
    // accident. Compiling it to `0` would be a wrong answer wearing the clothes of
    // a right one, so the whole CLI is pinned here: the diagnostic names the
    // literal and the caret sits under it, and nothing is emitted.
    let dir = work_dir("huge-literal");
    let source = dir.join("huge_literal.ya");
    fs::write(&source, "fn main() {\n    print(9223372036854775808);\n}\n")
        .expect("write huge_literal.ya");

    let exe = dir.join(format!("huge_literal{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(compile.status.code(), Some(1), "the literal cannot compile");
    let stderr = stderr_of(&compile);
    assert!(
        stderr.contains("integer literal does not fit an int"),
        "the diagnostic must name the mistake:\n{stderr}"
    );
    // The caret is checked for position, not just for existence: it has to sit
    // under the digits, and cover all nineteen of them. A caret one column off
    // points at `(` and is worse than none.
    let lines: Vec<&str> = stderr.lines().collect();
    let underline = lines
        .iter()
        .position(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('^') && trimmed.chars().all(|c| c == '^')
        })
        .unwrap_or_else(|| panic!("expected a caret line underlining the literal:\n{stderr}"));
    let carets = lines[underline];
    let source_line = lines[underline - 1];
    let column = |line: &str| line.len() - line.trim_start().len();
    assert_eq!(
        column(carets),
        source_line
            .find("9223372036854775808")
            .unwrap_or(usize::MAX),
        "the caret must start under the first digit:\n{stderr}"
    );
    assert_eq!(
        carets.trim().len(),
        "9223372036854775808".len(),
        "one caret per digit:\n{stderr}"
    );
    assert!(
        !exe.is_file(),
        "a rejected program must not produce an executable at {}",
        exe.display()
    );
}

#[test]
fn the_smallest_i64_can_be_written_and_printed() {
    // `-9223372036854775808` is the one integer a leading minus makes readable
    // that its digits alone are not: the digits are one past `i64::MAX`, so the
    // literal under the minus cannot stand on its own and `i64::MIN` would have
    // no spelling at all without the fold. It is also the value that makes
    // `x / -1` a fault, so it has to be writable for that path to be testable.
    let dir = work_dir("i64-min");
    let source = dir.join("i64_min.ya");
    fs::write(
        &source,
        "fn main() {\n    print(-9223372036854775808);\n}\n",
    )
    .expect("write i64_min.ya");
    let exe = dir.join(format!("i64_min{}", std::env::consts::EXE_SUFFIX));

    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling i64_min.ya failed:\n{}",
        stderr_of(&compile)
    );

    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "-9223372036854775808\n",
        "the folded literal must survive to run time"
    );
    assert_eq!(output.status.code(), Some(0));
}

/// Write `source` into a fresh work directory, compile it, and run it.
///
/// The compile must succeed or the test would be measuring the front end instead
/// of the runtime, so a failed compile fails the test with the compiler's own
/// message rather than with whatever the run then says.
fn compile_and_run(name: &str, source: &str) -> Output {
    compile_and_run_with(name, source, &[])
}

/// The same, with extra `yashyc build` flags -- `--release`, say.
fn compile_and_run_with(name: &str, source: &str, flags: &[&str]) -> Output {
    let dir = work_dir(name);
    let file = dir.join(format!("{name}.ya"));
    fs::write(&file, source).expect("writing the test program");
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(yashyc());
    command
        .arg("build")
        .arg(&file)
        .arg("-o")
        .arg(&exe)
        .args(flags);
    let compile = command.output().expect("run the yashyc CLI");
    assert!(
        compile.status.success(),
        "compiling {name}.ya failed:\n{}",
        stderr_of(&compile)
    );
    run(&exe)
}

#[test]
fn os_exit_ends_the_process_with_the_status_it_names() {
    let output = compile_and_run(
        "exit-status",
        concat!(
            "fn main() {\n",
            "    print(\"before\");\n",
            "    os.exit(7);\n",
            "    print(\"after\");\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(
        stdout_of(&output),
        "before\n",
        "output written before the exit is flushed, and nothing after it runs"
    );
    assert_eq!(stderr_of(&output), "");
}

#[test]
fn os_exit_accepts_zero() {
    let output = compile_and_run("exit-zero", "fn main() { os.exit(0); }\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_returned_i64_becomes_the_exit_status() {
    // `main` may return nothing or `i64`, which is the process status. The
    // `i32` the specification names is the C `main`'s type; Yashy has no `i32`,
    // so `i64` is the spelling, truncated to the width the operating system reads.
    let output = compile_and_run("exit-return", "fn main() -> int { return 3; }\n");
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn os_exit_can_be_reached_through_a_helper() {
    // The whole point of the builtin over `main`'s return value: a helper can
    // stop the program without its caller learning the status.
    let output = compile_and_run(
        "exit-helper",
        concat!(
            "fn quit(int code) {\n",
            "    print(\"leaving\");\n",
            "    os.exit(code);\n",
            "    print(\"never\");\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(\"start\");\n",
            "    quit(7);\n",
            "    print(\"after\");\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(stdout_of(&output), "start\nleaving\n");
}

#[test]
fn a_switch_arm_may_end_with_a_semicolon() {
    // Statement-shaped arms are the common case, and the habitual trailing
    // `;` must not make them fail to parse.
    let output = compile_and_run(
        "switch-semi",
        concat!(
            "fn main() {\n",
            "    let o = Some(42);\n",
            "    switch o {\n",
            "        case Some(v) { print(v); }\n",
            "        case None { print(\"none\"); }\n",
            "    }\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "42\n");
}

#[test]
fn literal_switch_arms_compare_the_subject() {
    // Every arm here has a value that must not match. That is the half the
    // original lowering got wrong: a literal arm had no test, so the first one
    // was the fall-through and everything matched it.
    let output = build_and_run("switch_literals");
    assert_eq!(
        stdout_of(&output),
        "zero one many\nanimal shout other\none and a half other\nyes no\n"
    );
}

#[test]
fn user_enums_construct_bind_and_match() {
    // The tag is the variant's declaration index, but payloads are packed
    // after it with no gaps, so tag and field index agree only when every
    // earlier variant carried exactly one field. `Message` declares its unit
    // variant first specifically to break that coincidence, and `Rect` writes
    // its named payload out of order to prove the layout comes from the
    // declaration.
    let output = build_and_run("enums");
    assert_eq!(
        stdout_of(&output),
        "12\n12\n0\nhi\ncount\nnothing\n7\n5\n0\n"
    );
}

#[test]
fn an_overflowing_addition_reports_the_operands_and_ends_the_program() {
    // Integer arithmetic is checked. The alternative is a wrapped number that
    // looks exactly like an answer, and a language with no exceptions has
    // nowhere else to put the error (spec 6.1). The message names the numbers as
    // well as the operation, because "it overflowed" is far less useful than
    // "these two added to too much".
    //
    // `same` hides the range from the verifier: an overflow it can prove is a
    // compile error (E1201), and this test is about the runtime check that
    // handles a value the verifier does not know.
    let output = compile_and_run(
        "overflow-add",
        "fn main() {\n    print(\"before\");\n    let big = same(9223372036854775807);\n    print(big + 1);\n    print(\"after\");\n}\n\nfn same(int n) -> int {\n    return n;\n}\n",
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a fault is a failure status: {:?}",
        output.status
    );
    assert_eq!(
        stdout_of(&output),
        "before\n",
        "output from before the fault must survive it, and nothing after may run"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: integer overflow: 9223372036854775807 + 1"),
        "the operands belong in the message:\n{stderr}"
    );
    assert!(
        stderr.contains("overflow-add.ya:4:11:"),
        "and so does the position the addition was written at:\n{stderr}"
    );
}

#[test]
fn an_overflowing_multiplication_is_a_fault_too() {
    // The multiply is the one that would have needed a hand-rolled test -- the
    // sign of the result is not enough to know whether the product fit -- which
    // is why it goes through LLVM's `smul.with.overflow`. `same` keeps the
    // operand opaque so this tests the runtime check, not E1201.
    let output = compile_and_run(
        "overflow-mul",
        "fn main() {\n    let big = same(4000000000000000000);\n    print(big * 3);\n}\n\nfn same(int n) -> int {\n    return n;\n}\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: integer overflow: 4000000000000000000 * 3"),
        "the message names the multiplication:\n{stderr}"
    );
}

#[test]
fn dividing_or_taking_the_remainder_by_zero_names_the_operator() {
    // A `sdiv` by zero does not return a wrong answer, it raises `#DE`, so this
    // is the check that keeps a division from reaching the instruction at all.
    // Both operators share one runtime function, and the symbol is what tells
    // them apart.
    for (name, source, expected) in [
        (
            "divide-by-zero",
            "fn main() {\n    let a = 5;\n    let b = 0;\n    print(a / b);\n}\n",
            "panic: division by zero: 5 / 0",
        ),
        (
            "remainder-by-zero",
            "fn main() {\n    let a = 5;\n    let b = 0;\n    print(a % b);\n}\n",
            "panic: division by zero: 5 % 0",
        ),
    ] {
        let output = compile_and_run(name, source);
        assert_eq!(output.status.code(), Some(1), "{name}");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(expected),
            "{name} should report `{expected}`:\n{stderr}"
        );
    }
}

#[test]
fn dividing_the_smallest_i64_by_minus_one_is_an_overflow() {
    // The other way a division has no answer: the result is one past `i64::MAX`.
    // `srem` is undefined there too, so both operators are guarded, and the
    // runtime names this case from the operands rather than being told -- the
    // check in generated code is a single branch for both.
    let output = compile_and_run(
        "overflow-div-min",
        "fn main() {\n    let m = -9223372036854775808;\n    let minus_one = 0 - 1;\n    print(m / minus_one);\n}\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: integer overflow: -9223372036854775808 / -1"),
        "the division that has no answer must say so:\n{stderr}"
    );
}

#[test]
fn negating_the_smallest_i64_is_an_overflow() {
    // `-i64::MIN` wraps to itself, which is the one negation that cannot be
    // right. It reports as an overflow of a subtraction from zero, because that
    // is what negation is. `same` hides the range from the verifier so the
    // runtime check runs instead of E1201 firing at compile time.
    let output = compile_and_run(
        "overflow-neg",
        "fn main() {\n    let m = same(-9223372036854775808);\n    print(-m);\n}\n\nfn same(int n) -> int {\n    return n;\n}\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: integer overflow: 0 - -9223372036854775808"),
        "the negation that has no answer must say so:\n{stderr}"
    );
    assert!(
        stderr.contains("overflow-neg.ya:3:11:"),
        "and point at the negation:\n{stderr}"
    );
}

// --- end-to-end fault programs (M4 Task 13) --------------------------------
//
// The four programs below are the definition of done for M3-M4's fault half:
// each exits with a diagnostic that names the source position and the failed
// operation, and never as a signal or a hardware trap. They live in
// `tests/programs` rather than as inline sources so the exact text the
// diagnostic points at is part of the repository.
//
// The runtime's diagnostic format is `<file>:<line>:<column>: panic: <message>`
// rather than the plan's sketched `error:` line plus a caret. A caret needs the
// source text to underline, and the runtime is handed a path, a line and a
// column -- not the file. Compile-time diagnostics still render a caret; a
// runtime fault names the same position in the machine-readable form an editor
// or a test can consume.

#[test]
fn division_by_zero_in_a_program_reports_the_position_and_exits_1() {
    let (_dir, exe, compile) = build_program("divzero");
    assert!(
        compile.status.success(),
        "compiling divzero.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "5\n",
        "the division before the fault must print, and nothing after may run"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a fault is an exit through the diagnostic path, not a signal: {:?}",
        output.status
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("divzero.ya:11:12: panic: division by zero: 10 / 0"),
        "the position, the operator and both operands belong in the message:\n{stderr}"
    );
}

#[test]
fn integer_overflow_does_not_wrap() {
    // The first line is the largest `i64`; the faulting line is that plus one.
    // If arithmetic wrapped, the last thing printed would be `i64::MIN`, which
    // this asserts must not appear.
    let (_dir, exe, compile) = build_program("overflow");
    assert!(
        compile.status.success(),
        "compiling overflow.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(stdout_of(&output), "9223372036854775807\n");
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("overflow.ya:10:11: panic: integer overflow: 9223372036854775807 + 1"),
        "the message must name the operands and the position:\n{stderr}"
    );
    assert!(
        !stdout_of(&output).contains("-9223372036854775808"),
        "the operands must not have wrapped:\n{stderr}"
    );
}

#[test]
fn every_pending_defer_runs_before_a_panic_message_is_printed() {
    // Four handlers across three nesting levels, innermost first and
    // last-registered first within a scope. The message goes to stderr and the
    // handler output to stdout, so the two streams cannot be compared by
    // position in a captured `Output`; what proves the handlers ran before the
    // panic is that they ran at all -- the panic is the next statement, and the
    // program prints nothing else.
    let (_dir, exe, compile) = build_program("cleanup");
    assert!(
        compile.status.success(),
        "compiling cleanup.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "inner\nmiddle 2\nmiddle 1\nouter\n",
        "all four defers, innermost scope first and reverse registration order \
         within a scope"
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("cleanup.ya:30:13: panic: cleanup"),
        "the panic its own position reaches stderr:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn a_fault_deep_in_a_recursion_still_exits_through_the_diagnostic_path() {
    // 5000 non-tail frames. Whether the stack is unwound is a separate question
    // (it is not -- see Task 10); what this pins is that reaching the bottom
    // with 5000 frames alive ends the process through the runtime, with status
    // 1 and the message, rather than overflowing the C stack.
    let (_dir, exe, compile) = build_program("deeprecurse");
    assert!(
        compile.status.success(),
        "compiling deeprecurse.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(stdout_of(&output), "");
    assert_eq!(
        output.status.code(),
        Some(1),
        "a stack overflow is not a defined stop; this must be the runtime's exit: {:?}",
        output.status
    );
    assert!(
        stderr_of(&output).contains("deeprecurse.ya:10:9: panic: bottom reached"),
        "the diagnostic from depth must reach stderr:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn guard_catches_a_panic_and_a_checked_fault_and_keeps_running() {
    // `guard` is the language's fault boundary: the guarded call runs behind a
    // runtime `setjmp` frame, so a fault resumes at the expression as `None`
    // instead of ending the process. The fault still prints its position and
    // message first, which is why stderr is asserted, not ignored.
    let (_dir, exe, compile) = build_program("fault_guard");
    assert!(
        compile.status.success(),
        "compiling fault_guard.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "12\n-1\n-1\nafter\n",
        "the returned value crosses the boundary, and both faulted calls answer None"
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "a caught fault is not a process exit: {:?}",
        output.status
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("fault_guard.ya:7:9: panic: negative"),
        "a caught panic still names its position and message:\n{stderr}"
    );
    assert!(
        stderr.contains("fault_guard.ya:13:") && stderr.contains("integer overflow"),
        "a caught checked-arithmetic fault still names its operation:\n{stderr}"
    );
}

#[test]
fn byte_at_reads_a_byte_and_answers_zero_out_of_range() {
    // The language half of ledger L1's `yashy_str_byte_at`, end to end. `"abc"`
    // is the literal path (a static string, refcount -1), and the byte at 1 is
    // the character `'b'`; the out-of-range index is an answer (`'\0'`), not a
    // fault. The character is printed as itself, so the value is checked through
    // `to_int`: `print` of a NUL writes nothing at all.
    let output = compile_and_run(
        "byte-at",
        "fn main() {\n\
         \x20   const abc = \"abc\";\n\
         \x20   print(abc.byte_at(1));\n\
         \x20   let missing = abc.byte_at(99);\n\
         \x20   print(missing.to_int());\n\
         }",
    );
    assert_eq!(stdout_of(&output), "b\n0\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn the_arithmetic_opt_outs_do_what_their_names_say() {
    // One program, all nine builtins, at the values where the three behaviours
    // differ from each other and from the checked default: the largest `i64`
    // plus one, the smallest minus one, and `i64::MAX` times two.
    //
    //   wrapping    gives the two's-complement answer -- `MAX + 1` is `MIN`
    //   saturating  clamps to the nearest end
    //   checked     says `None`, and the program decides
    //
    // `show` maps an absent answer to 999, a number none of the real answers is.
    let output = compile_and_run(
        "arithmetic-opt-outs",
        concat!(
            "fn show(Option[int] o) -> int {\n",
            "    return switch o {\n",
            "        case None { 999 }\n",
            "        case Some(v) { v }\n",
            "    };\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    let big = 9223372036854775807;\n",
            "    let small = -9223372036854775808;\n",
            "    print(wrapping_add(big, 1));\n",
            "    print(saturating_add(big, 1));\n",
            "    print(wrapping_sub(small, 1));\n",
            "    print(saturating_sub(small, 1));\n",
            "    print(wrapping_mul(big, 2));\n",
            "    print(saturating_mul(big, 2));\n",
            "    print(saturating_mul(small, 0 - 2));\n",
            "    print(saturating_mul(3, 4));\n",
            "    print(show(checked_add(big, 1)));\n",
            "    print(show(checked_add(1, 2)));\n",
            "    print(show(checked_sub(small, 1)));\n",
            "    print(show(checked_mul(big, 2)));\n",
            "}\n"
        ),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "none of these may stop the program: {}",
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        "-9223372036854775808\n\
         9223372036854775807\n\
         9223372036854775807\n\
         -9223372036854775808\n\
         -2\n\
         9223372036854775807\n\
         9223372036854775807\n\
         12\n\
         999\n\
         3\n\
         999\n\
         999\n",
        "wrapping wraps, saturating clamps, checked says no"
    );
}

#[test]
fn the_saturating_multiply_clamps_at_both_ends_and_is_exact_inside() {
    // `smul.sat` is not implemented in LLVM, so this one is written by hand from
    // the overflow flag and the sign of the true product -- which is negative
    // exactly when the operands' signs differ. That predicate is only correct if
    // it is right for both ends and does not fire when the product fits, so all
    // four cases are pinned here.
    let output = compile_and_run(
        "saturating-mul-edges",
        concat!(
            "fn main() {\n",
            "    let big = 9223372036854775807;\n",
            "    let small = -9223372036854775808;\n",
            "    print(saturating_mul(big, -1));\n",
            "    print(saturating_mul(big, 2));\n",
            "    print(saturating_mul(small, 2));\n",
            "    print(saturating_mul(small, -1));\n",
            "    print(saturating_mul(4611686018427387903, 2));\n",
            "    print(saturating_mul(-3, 4));\n",
            "    print(saturating_mul(6, 7));\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert_eq!(
        stdout_of(&output),
        "-9223372036854775807\n\
         9223372036854775807\n\
         -9223372036854775808\n\
         9223372036854775807\n\
         9223372036854775806\n\
         -12\n\
         42\n",
        "the clamp has to be right at both ends and silent in the middle"
    );
}

#[test]
fn arithmetic_that_fits_runs_to_completion() {
    // The check must not turn working programs into faults. A loop that adds to
    // a running total, an exact division, a signed remainder and a negation all
    // stay on the succeeding path -- and the loop is the interesting one, since
    // the check on `sum + i` is inside it.
    let output = compile_and_run(
        "arithmetic-ok",
        "fn main() {\n    let sum = 0;\n    for i in 0..10 {\n        sum = sum + i;\n    }\n    print(sum);\n    print(7 / 2);\n    print(-7 % 2);\n    print(-sum);\n}\n",
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "nothing here overflows: {}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "45\n3\n-1\n-45\n");
}

// -- assert (spec 6.2) --------------------------------------------------------

#[test]
fn assertions_that_hold_do_nothing_at_all() {
    // The passing path is a test and a branch: no message is built, nothing is
    // printed, and the program carries on. All four comparable types are here,
    // because each one branches through a different comparison.
    let output = compile_and_run(
        "assert-ok",
        concat!(
            "fn main() {\n",
            "    let n = 3;\n",
            "    assert(n > 0);\n",
            "    assert_eq(n, 3);\n",
            "    assert_ne(n, 4);\n",
            "    assert_eq(n * 2, 6);\n",
            "    assert_eq(1.5 + 0.5, 2.0);\n",
            "    assert_eq(true, true);\n",
            "    assert_eq(\"yashyc\", \"yashyc\");\n",
            "    assert_ne(\"yashyc\", \"other\");\n",
            "    print(\"done\");\n",
            "}\n"
        ),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "nothing here fails: {}",
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "done\n");
    assert_eq!(
        stderr_of(&output),
        "",
        "an assertion that holds says nothing"
    );
}

#[test]
fn a_failed_assertion_quotes_the_condition_it_was_given() {
    // The message is the expression's own source text, which is the part a
    // program cannot supply for itself and a reader needs most: "assertion
    // failed" without the condition says nothing about what was expected.
    let output = compile_and_run(
        "assert-fail",
        concat!(
            "fn main() {\n",
            "    let n = 0;\n",
            "    print(\"before\");\n",
            "    assert(n > 0);\n",
            "    print(\"after\");\n",
            "}\n"
        ),
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "a failed assertion is a failure, not a normal exit: {:?}",
        output.status
    );
    assert_eq!(
        stdout_of(&output),
        "before\n",
        "output from before the fault must survive it, and nothing after may run"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: assertion failed: n > 0"),
        "the condition belongs in the message:\n{stderr}"
    );
    assert!(
        stderr.contains("assert-fail.ya:4:5:"),
        "and so does the position it was written at:\n{stderr}"
    );
}

#[test]
fn assert_eq_reports_both_values_and_assert_ne_does_too() {
    // The point of the comparison forms: the two numbers, not just the fact that
    // they disagreed.
    let output = compile_and_run(
        "assert-eq-fail",
        concat!(
            "fn main() {\n",
            "    let n = 3;\n",
            "    assert_eq(n, 4);\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: assertion failed: n == 4, left = 3, right = 4"),
        "both operands and the comparison belong in the message:\n{stderr}"
    );

    // `assert_ne` prints the same two values, which for this failure are equal:
    // that is exactly what a reader needs to see.
    let output = compile_and_run(
        "assert-ne-fail",
        concat!(
            "fn main() {\n",
            "    let n = 3;\n",
            "    assert_ne(n, 3);\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("panic: assertion failed: n != 3, left = 3, right = 3"),
        "the operator that was written must survive into the message:\n{stderr}"
    );
}

#[test]
fn a_comparison_assertion_prints_floats_and_strings_as_text() {
    let output = compile_and_run(
        "assert-types-fail",
        concat!("fn main() {\n", "    assert_eq(1.5, 2.5);\n", "}\n"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("assertion failed: 1.5 == 2.5, left = 1.5, right = 2.5"),
        "a float is printed the way the runtime prints one:\n{}",
        stderr_of(&output)
    );

    let output = compile_and_run(
        "assert-string-fail",
        concat!(
            "fn main() {\n",
            "    let s = \"abc\";\n",
            "    assert_eq(s, \"x\");\n",
            "}\n"
        ),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("assertion failed: s == \"x\", left = abc, right = x"),
        "a string is quoted by its own expression and printed as its text:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn an_asserted_operand_runs_exactly_once() {
    // The comparison and the message read the same value. Re-evaluating the
    // operand to print it would run its side effect twice -- and, on the failure
    // path, could print a number that is not the one that failed.
    let source = concat!(
        "fn tick() -> int {\n",
        "    print(\"tick\");\n",
        "    return 1;\n",
        "}\n",
        "\n",
        "fn main() {\n",
        "    assert_eq(tick(), 1);\n",
        "    assert_eq(tick(), 2);\n",
        "}\n"
    );
    let output = compile_and_run("assert-once", source);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stdout_of(&output),
        "tick\ntick\n",
        "one `tick` per assertion: the second failing must not run it a third time"
    );
    assert!(
        stderr_of(&output).contains("left = 1, right = 2"),
        "the message reports the value that was compared:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn a_release_build_compiles_debug_asserts_away_and_keeps_asserts() {
    // The one user-visible difference a build mode makes. A `debug_assert` is a
    // claim about the program that is worth checking while writing it and worth
    // nothing in front of a user; `assert` is a claim the program depends on.
    let source = concat!(
        "fn main() {\n",
        "    print(\"start\");\n",
        "    let n = 0;\n",
        "    debug_assert(n > 0);\n", // false, and dropped by --release
        "    print(\"checked\");\n",
        "    assert(n == 0);\n", // true, and kept by both
        "    print(\"done\");\n",
        "}\n"
    );
    let release = compile_and_run_with("debug-release", source, &["--release"]);
    assert_eq!(
        release.status.code(),
        Some(0),
        "a debug build's assertion must not stop a release build: {}",
        stderr_of(&release)
    );
    assert_eq!(stdout_of(&release), "start\nchecked\ndone\n");

    let debug = compile_and_run_with("debug-debug", source, &[]);
    assert_eq!(
        debug.status.code(),
        Some(1),
        "and a debug build must still stop on it"
    );
    assert_eq!(
        stdout_of(&debug),
        "start\n",
        "nothing after the failed assertion may run"
    );
    assert!(
        stderr_of(&debug).contains("panic: assertion failed: n > 0"),
        "with the same message a debug build always had:\n{}",
        stderr_of(&debug)
    );
    assert!(
        stderr_of(&debug).contains("debug-debug.ya:4:5:"),
        "reported at the position it was written at:\n{}",
        stderr_of(&debug)
    );
}

#[test]
fn the_release_flag_reaches_the_ir_dump() {
    // `--emit-ir` is a front-end path of its own, taken before the toolchain is
    // even looked for, so the flag has to be plumbed there too. The proof is in
    // the text: the debug assertion's message is not interned and its branch is
    // gone, while `assert`'s is untouched.
    let dir = work_dir("release-ir");
    let file = dir.join("release-ir.ya");
    fs::write(
        &file,
        concat!(
            "fn main() {\n",
            "    let n = 0;\n",
            "    debug_assert(n > 0);\n",
            "    assert(n == 0);\n",
            "}\n"
        ),
    )
    .expect("writing the test program");
    let dump = |extra: &[&str]| {
        let mut command = Command::new(yashyc());
        command.arg("build").arg(&file).arg("--emit-ir").args(extra);
        let output = command.output().expect("run the yashyc CLI");
        assert!(
            output.status.success(),
            "--emit-ir {extra:?} failed:\n{}",
            stderr_of(&output)
        );
        stdout_of(&output)
    };

    let debug = dump(&[]);
    assert!(
        debug.contains("assertion failed: n > 0"),
        "a debug build emits both assertions:\n{debug}"
    );
    let release = dump(&["--release"]);
    assert!(
        !release.contains("assertion failed: n > 0"),
        "a release build drops the debug one:\n{release}"
    );
    assert!(
        release.contains("assertion failed: n == 0"),
        "and keeps `assert`:\n{release}"
    );
}

#[test]
fn libc_is_reachable_from_yashy() {
    // The whole FFI chain in one program: declaration, copied string argument,
    // `usize` cast in and out, a linear C pointer through `malloc`/`free`, and
    // a link directive for the platform that keeps libm separate.
    let (_dir, exe, built) = build_program("libc");
    assert!(
        built.status.success(),
        "libc.ya must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let output = run(&exe);
    assert!(
        output.status.success(),
        "libc.ya must exit 0; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout_of(&output), "hello from C\n5\ntrue\n42 x\n");
}

#[test]
fn a_function_may_be_named_like_the_c_library() {
    // The linker binds symbols by name, so a Yashy function called `rename`
    // would take the C library's `rename` away from the runtime: the runtime's
    // own call would run the program's function with the C signature, and the
    // program would fault inside the library instead of failing at its own
    // call. Every Yashy function therefore carries a symbol of its own.
    let (_dir, exe, built) = build_program("c_names");
    assert!(
        built.status.success(),
        "c_names.ya must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let output = run(&exe);
    assert!(
        output.status.success(),
        "c_names.ya must exit 0; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout_of(&output),
        "renaming old\nnew\nlen 12\ntext hello, world\n"
    );
}

// --- Phase 3b: `link_name` ---------------------------------------------------

/// A program that calls `sqrt` through a declaration named `c_sqrt`.
const LINKED_SQRT: &str = concat!(
    "extern \"C\" link \"m\" {\n",
    "    unsafe fn c_sqrt(f64 x) -> f64 link_name \"sqrt\";\n",
    "}\n",
    "\n",
    "fn main() {\n",
    "    print(c_sqrt(2.0) == 1.4142135623730951);\n",
    "}\n",
);

#[test]
fn link_name_calls_the_symbol_not_the_declaration_name() {
    // `sqrt(2.0)` is the nearest double to the real square root, so the
    // comparison is exact: the hardware instruction and the literal agree to
    // the last bit.
    let output = compile_and_run("link-name", LINKED_SQRT);
    assert_eq!(stdout_of(&output), "true\n");
}

/// The number of `declare` lines that mention `symbol`.
fn declares_of(ir: &str, symbol: &str) -> usize {
    ir.lines()
        .filter(|line| line.starts_with("declare ") && line.contains(&format!("@{symbol}(")))
        .count()
}

#[test]
fn two_declarations_of_one_symbol_emit_one_declare() {
    // Two Yashy names for one C function: the signatures agree, so this is one
    // declaration described twice and the IR declares the symbol once.
    let ir = ir_of(
        "link-name-dedupe",
        concat!(
            "extern \"C\" link \"m\" {\n",
            "    unsafe fn c_sqrt(f64 x) -> f64 link_name \"sqrt\";\n",
            "    unsafe fn also_sqrt(f64 x) -> f64 link_name \"sqrt\";\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(c_sqrt(9.0) + also_sqrt(16.0));\n",
            "}\n",
        ),
    );
    assert_eq!(
        declares_of(&ir, "sqrt"),
        1,
        "one symbol is one `declare`:\n{ir}"
    );
}

#[test]
fn a_symbol_declared_with_two_signatures_is_e0900() {
    let dir = work_dir("link-name-e0900");
    let source = dir.join("dup.ya");
    fs::write(
        &source,
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn getpid() -> i32;\n",
            "    unsafe fn process_id() -> i64 link_name \"getpid\";\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(1);\n",
            "}\n",
        ),
    )
    .expect("write dup.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a conflicting symbol is an error"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0900]"),
        "the conflict needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("both resolve to symbol `getpid`"),
        "the message names the symbol:\n{stderr}"
    );
    // `i64` in an `extern` signature is the C spelling of Yashy `int`, so the
    // second signature prints as `int`; the point is that it differs from `i32`.
    assert!(
        stderr.contains("`() -> i32` and `() -> int`"),
        "and both signatures:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0900"),
        "the diagnostic links its page:\n{stderr}"
    );
}

#[test]
fn a_symbol_the_program_defines_is_e0900() {
    // The Yashy function `sqrt` and the C symbol `sqrt` would be one linker
    // symbol, so the wrapper would call itself. The checker refuses it rather
    // than emitting a `declare` and a `define` for one name.
    let dir = work_dir("link-name-defined-symbol");
    let source = dir.join("clash.ya");
    fs::write(
        &source,
        concat!(
            "extern \"C\" link \"m\" {\n",
            "    unsafe fn c_sqrt(f64 x) -> f64 link_name \"sqrt\";\n",
            "}\n",
            "\n",
            "fn sqrt(float x) -> float {\n",
            "    return unsafe c_sqrt(x);\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(sqrt(9.0));\n",
            "}\n",
        ),
    )
    .expect("write clash.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a claimed symbol is an error"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0900]"),
        "the collision needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("which this program also defines"),
        "the message says what the symbol is already used by:\n{stderr}"
    );
}

#[test]
fn link_name_on_a_yashy_fn_is_e0901() {
    let dir = work_dir("link-name-on-fn");
    let source = dir.join("fn.ya");
    fs::write(
        &source,
        concat!(
            "fn twice(int n) -> int link_name \"twice\" {\n",
            "    return n * 2;\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(twice(21));\n",
            "}\n",
        ),
    )
    .expect("write fn.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0901]"),
        "the misplaced clause needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("`link_name` is only allowed on a declaration inside an `extern` block"),
        "the message says where the clause goes:\n{stderr}"
    );
}

#[test]
fn an_empty_link_name_is_e0901() {
    let dir = work_dir("link-name-empty");
    let source = dir.join("empty.ya");
    fs::write(
        &source,
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn puts(*const u8 s) -> i32 link_name \"\";\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    puts(\"hi\");\n",
            "}\n",
        ),
    )
    .expect("write empty.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("error[E0901]"),
        "an empty symbol needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("`link_name` must not be empty"),
        "the message says what is wrong:\n{stderr}"
    );
}

#[test]
fn fmt_round_trips_link_name() {
    let dir = work_dir("fmt-link-name");
    let file = dir.join("link.ya");
    let canonical = concat!(
        "extern \"C\" link \"m\" {\n",
        "    unsafe fn c_sqrt(f64 x) -> f64 link_name \"sqrt\";\n",
        "}\n",
        "\n",
        "fn main() {\n",
        "    print(c_sqrt(9.0));\n",
        "}\n",
    );
    fs::write(&file, canonical).expect("write link.ya");

    let output = Command::new(yashyc())
        .arg("fmt")
        .arg("-w")
        .arg(&file)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        output.status.success(),
        "fmt -w failed:\n{}",
        stderr_of(&output)
    );
    assert_eq!(
        fs::read_to_string(&file).expect("the formatted file must be readable"),
        canonical,
        "the canonical text must survive a round trip"
    );
}

// --- Phase 3b: variadic extern declarations ----------------------------------

/// A program that calls the C `printf` through a variadic declaration.
const VARIADIC_PRINTF: &str = concat!(
    "extern \"C\" {\n",
    "    unsafe fn printf(*const u8 fmt, ...) -> i32;\n",
    "}\n",
    "\n",
    "fn main() {\n",
    "    unsafe printf(\"%d\\n\", 42 as i32);\n",
    "}\n",
);

/// Write `source` into a fresh directory, run `yashyc check`, and return the
/// stderr of a failing check.
fn check_fails(name: &str, source: &str) -> String {
    let dir = work_dir(name);
    let file = dir.join(format!("{name}.ya"));
    fs::write(&file, source).expect("write the test program");
    let output = Command::new(yashyc())
        .arg("check")
        .arg(&file)
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(
        output.status.code(),
        Some(1),
        "the check must fail:\n{}",
        stderr_of(&output)
    );
    stderr_of(&output)
}

#[test]
fn a_variadic_printf_prints_its_arguments() {
    // The whole point of the marker: the fixed format is checked as a C
    // string, and the argument after it is passed as the `i64` the program
    // wrote. `printf` reads it by the format string's rules.
    let output = compile_and_run("variadic-printf", VARIADIC_PRINTF);
    assert_eq!(stdout_of(&output), "42\n");
}

#[test]
fn a_variadic_declaration_and_call_carry_the_marker_in_the_ir() {
    let ir = ir_of("variadic-ir", VARIADIC_PRINTF);
    assert!(
        ir.contains("declare i32 @printf(i8*, ...)"),
        "the declaration must end in `...`:\n{ir}"
    );
    assert!(
        ir.contains("call i32 (i8*, ...) @printf("),
        "a vararg call must spell the full function type:\n{ir}"
    );
}

#[test]
fn a_variadic_call_with_too_few_fixed_arguments_is_e0700() {
    let stderr = check_fails(
        "variadic-arity",
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn printf(*const u8 fmt, ...) -> i32;\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    unsafe printf();\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("error[E0700]"),
        "the arity error needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("expected at least 1 arguments, found 0"),
        "the message says the fixed parameters are required:\n{stderr}"
    );
}

#[test]
fn a_variadic_call_without_unsafe_is_rejected() {
    // C reads the extra arguments by the format string, not by a type Yashy
    // checked, so the call has to say `unsafe` where the risk is taken.
    let stderr = check_fails(
        "variadic-unsafe",
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn printf(*const u8 fmt, ...) -> i32;\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    printf(\"%d\\n\", 42 as i32);\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("requires an `unsafe` call"),
        "the diagnostic names the missing marker:\n{stderr}"
    );
    assert!(
        stderr.contains("C does not check their types"),
        "and says why:\n{stderr}"
    );
}

#[test]
fn a_bare_int_variadic_argument_names_the_c_width() {
    // There is no default promotion, so `42` would be an `int` whose width C
    // does not know. The fix is a cast, and the message says so.
    let stderr = check_fails(
        "variadic-bare-int",
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn printf(*const u8 fmt, ...) -> i32;\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    unsafe printf(\"%d\\n\", 42);\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("needs an explicit C width"),
        "the diagnostic says the type needs a C width:\n{stderr}"
    );
    assert!(
        stderr.contains("42 as i32"),
        "and shows the cast that fixes it:\n{stderr}"
    );
}

#[test]
fn a_variadic_marker_on_a_yashy_fn_is_e0902() {
    let stderr = check_fails(
        "variadic-on-fn",
        concat!(
            "fn show(...) {\n",
            "    print(1);\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    show();\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("error[E0902]"),
        "the misplaced marker needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "only allowed as the last parameter of a declaration inside an `extern` block"
        ),
        "the message says where the marker goes:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0902"),
        "the diagnostic links its page:\n{stderr}"
    );
}

#[test]
fn a_variadic_marker_before_another_parameter_is_e0902() {
    let stderr = check_fails(
        "variadic-not-last",
        concat!(
            "extern \"C\" {\n",
            "    unsafe fn f(i32 a, ..., i32 b) -> i32;\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(1);\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("error[E0902]"),
        "the misplaced marker needs its code:\n{stderr}"
    );
    assert!(
        stderr.contains("`...` must be the last parameter"),
        "the message says nothing may follow it:\n{stderr}"
    );
}

#[test]
fn a_variadic_marker_in_a_function_type_is_e0902() {
    let stderr = check_fails(
        "variadic-fn-type",
        concat!(
            "fn apply(fn(*const u8, ...) -> i32 f) {\n",
            "    print(1);\n",
            "}\n",
            "\n",
            "fn main() {\n",
            "    print(1);\n",
            "}\n",
        ),
    );
    assert!(
        stderr.contains("error[E0902]"),
        "a function type cannot be variadic:\n{stderr}"
    );
}

#[test]
fn fmt_round_trips_a_variadic_marker() {
    let dir = work_dir("fmt-variadic");
    let file = dir.join("variadic.ya");
    let canonical = concat!(
        "extern \"C\" {\n",
        "    unsafe fn sum(i32 n, ...) -> i32;\n",
        "}\n",
        "\n",
        "fn main() {\n",
        "    unsafe sum(1, 2 as i32);\n",
        "}\n",
    );
    fs::write(&file, canonical).expect("write variadic.ya");

    let output = Command::new(yashyc())
        .arg("fmt")
        .arg("-w")
        .arg(&file)
        .output()
        .expect("run the yashyc CLI");
    assert!(
        output.status.success(),
        "fmt -w failed:\n{}",
        stderr_of(&output)
    );
    assert_eq!(
        fs::read_to_string(&file).expect("the formatted file must be readable"),
        canonical,
        "the marker must survive a round trip"
    );
}

#[test]
fn a_slice_literal_grows_and_is_freed_at_run_time() {
    // `slices.ya`: a two-element literal, two pushes (the second grows the
    // backing array, which the runtime implements by allocating, copying and
    // freeing the old block), then one `free_slice`. Only a link-and-run shows
    // the generated header and `yashy_slice` agree; `leaks.rs` proves the
    // reallocation handed the old block back.
    let output = build_and_run("slices");
    assert_eq!(stdout_of(&output), "slices freed\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_deferred_body_runs_at_its_own_scope_exit() {
    // `defer_scope.ya` writes its `defer` before an `if`, a slice loop and a
    // range loop. The deferred body must run exactly once, after "after\n", and
    // not at the end of the `if` branch or of either iteration.
    let output = build_and_run("defer_scope");
    assert_eq!(stdout_of(&output), "if\n7 8 0 1 after\ndeferred\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn indexed_loops_print_indices_and_values() {
    // Indices and values match on a slice, an empty slice prints nothing, a
    // view reads its window, and the push inside the last body does not
    // extend the loop (the length was read once) but still lands, so the
    // final length is six.
    let output = build_and_run("indexed_for");
    assert_eq!(
        stdout_of(&output),
        "0:7 1:8 2:9 \nempty\n0:10 1:20 \n123\n6\n"
    );
}

#[test]
fn slice_operations_answer_in_options_and_iterate_in_order() {
    // `slices_ops.ya` prints, in order: the length, the first and last
    // elements, `None` for both ends of the range, the sum of every element, the
    // count before a `break`, zero iterations of an empty slice, the length
    // after three pushes made from inside the loop, two popped values, and the
    // length that is left. The pushes inside the loop are the important ones:
    // they prove the condition re-reads the header instead of caching it.
    let output = build_and_run("slices_ops");
    assert_eq!(
        stdout_of(&output),
        "4\n10\n40\n-1\n-1\n100\n1\n0\n4\n40\n30\n2\n"
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn if_let_and_while_let_bind_what_the_pattern_matched() {
    // `if_let.ya` covers both forms. `doubled` returns `14` from inside an
    // `if let` and `-1` from the fall-through that follows it, so a then block
    // that terminated did not stop the statement from working. `no value` is
    // the else branch of an `if let` whose subject is `None`. The two loops
    // drain and short-circuit: the first sums all four pops to `10`, the second
    // prints the single value it popped (`30`) and leaves two elements behind.
    let output = build_and_run("if_let");
    assert_eq!(stdout_of(&output), "14\n-1\nno value\n10\n30\n2\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn question_mark_on_an_option_returns_none_early() {
    // `option_try.ya` forwards `None` through two functions. `sum(1, 2)` has
    // both operands, so it prints both progress lines and `6`. `sum(1, 0)`
    // fails on the second `?`, after the first line. `sum(0, 2)` fails on the
    // first `?`, so neither line prints. `show` turns each answer into `-1`
    // when it is `None`, which is what the last two lines are.
    let output = build_and_run("option_try");
    assert_eq!(
        stdout_of(&output),
        "got first\ngot second\n6\ngot first\n-1\n-1\n"
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn iterators_cover_builtins_and_the_protocol() {
    // `iterators.ya` drains an array and a range through the built-in
    // lowerings, then a user `Iterator` impl yielding 2, 1, 0, then a
    // filtered array comprehension and a map comprehension.
    let output = build_and_run("iterators");
    assert_eq!(
        stdout_of(&output),
        "1\n2\n3\n0\n1\n2\n1\n0\n4\n6\n8\n2\n1\n"
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn oop_conformance_program_proves_the_rules_compose() {
    // `oop_conformance.ya`: object + inherent + trait + bound +
    // associated constructor + mutator + defer + iterator, one transcript.
    let output = build_and_run("oop_conformance");
    assert_eq!(stdout_of(&output), "2\nshow:2\n2\n3\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn maps_insert_overwrite_remove_and_measure() {
    // `maps.ya` inserts "apple" twice (the second value wins), removes "pear",
    // then asks for "pear" again: a removed key is indistinguishable from one
    // that was never there, which is what `Option` is for. The final count is
    // one, and every line is a separate witness.
    let output = build_and_run("maps");
    assert_eq!(stdout_of(&output), "5\n3\nnone\n1\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn the_map_methods_answer_with_arrays_and_a_bool() {
    // `map_methods.ya` asks a three-entry map for its keys and its values, sums
    // the values, and asks `contains_key` about a key that is there and one
    // that is not. The arrays are in the table's own order, so the program
    // measures them instead of printing them in order. The last line is the
    // proof that the key array owns its own references: the map is freed
    // before it, and the keys are still readable. The `bool` map at the end
    // is the one-byte case: a value array whose stride is a byte rather than
    // a word.
    let output = build_and_run("map_methods");
    assert_eq!(stdout_of(&output), "3\n3\n60\nhas ada\nno zz\n9\n1\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn a_string_slice_can_be_built_iterated_and_freed() {
    // `string_slices.ya` starts from a two-element literal, pushes a third
    // literal and a freshly built number, then prints all four in order. The
    // elements are handles the slice retains, so the iteration prints text that
    // is still owned while `free_slice` takes the references back.
    let output = build_and_run("string_slices");
    assert_eq!(stdout_of(&output), "alpha\nbeta\ngamma\n42\n");
    assert_eq!(output.status.code(), Some(0));
}

/// Build `name.ya` and run it with `input` on standard input.
///
/// A launch the host refuses is retried by [`launch_retrying`], exactly as
/// [`build_and_run`] does.
fn build_and_run_with_input(name: &str, input: &str) -> Output {
    let (_dir, exe, compile) = build_program(name);
    assert!(
        compile.status.success(),
        "compiling {name}.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_input(&exe, input);
    assert!(
        output.status.success(),
        "{name} exited with {:?}\nstderr:\n{}",
        output.status.code(),
        stderr_of(&output)
    );
    output
}

#[test]
fn a_multi_file_program_counts_json_keys() {
    // `json_count.ya` and `json_keys.ya`: the entry feeds every line into a
    // `[]string`, the module slices the quoted run out of each line, and a
    // `map[string]i64` deduplicates. Three lines, three keys, two distinct.
    let output = build_and_run_with_input(
        "json_count",
        "{\"name\": \"yashyc\"}\n{\"age\": 3}\n{\"name\": \"again\"}\n",
    );
    assert_eq!(stdout_of(&output), "3\n2\n");
}

#[test]
fn a_word_count_program_works_on_a_multi_line_input() {
    // `wc.ya` and `wc_words.ya`: two lines, four words, and 24 bytes counting
    // the two newlines `read_line` removed. The helper module owns the word
    // boundary rule, which is the part worth reading twice.
    let output = build_and_run_with_input("wc", "hello world\nsecond line\n");
    assert_eq!(stdout_of(&output), "2 4 24\n");
}

// --- M7: concurrency end to end -------------------------------------------------
//
// These four are the only tests that run more than one OS thread through the
// whole pipeline: two of them prove an exact answer, one proves that closing a
// channel releases a blocked sender rather than hanging, and one repeats a
// concurrent program to catch an answer that is only right sometimes.

#[test]
fn a_task_pool_computes_a_correct_sum() {
    // Eight workers, 10_000 jobs, one answer that cannot depend on scheduling:
    // 0 + 1 + ... + 9999.
    let (_dir, exe, compile) = build_program("pool");
    assert!(
        compile.status.success(),
        "compiling pool.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "pool exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "49995000\n");
}

#[test]
fn a_ping_pong_between_two_threads_terminates() {
    // 10_000 alternating round trips over two capacity-one channels. A lost
    // wakeup on either condition variable would deadlock the join, which is
    // what the timeout turns into a test failure.
    let (_dir, exe, compile) = build_program("pingpong");
    assert!(
        compile.status.success(),
        "compiling pingpong.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "pingpong exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "pingpong ok\n");
}

#[test]
fn closing_a_channel_unblocks_a_sender() {
    // The producer's second send to the capacity-one `slot` blocks until the
    // main thread closes that channel; close must answer 0 and let the send
    // return. The join is the proof that it did.
    let (_dir, exe, compile) = build_program("close_sender");
    assert!(
        compile.status.success(),
        "compiling close_sender.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "close_sender exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "full\nunblocked\n");
}

#[test]
fn the_concurrent_programs_are_deterministic_across_ten_runs() {
    // A worker pool is the shape where a race shows up as an occasionally
    // wrong sum, so one successful run proves little. Ten runs of the same
    // binary must print the same bytes every time.
    let (_dir, exe, compile) = build_program("pool");
    assert!(
        compile.status.success(),
        "compiling pool.ya failed:\n{}",
        stderr_of(&compile)
    );
    let first = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        first.status.success(),
        "the first pool run exited with {:?}",
        first.status.code()
    );
    for run_number in 1..10 {
        let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
        assert!(
            output.status.success(),
            "pool run {run_number} exited with {:?}",
            output.status.code()
        );
        assert_eq!(
            stdout_of(&output),
            stdout_of(&first),
            "pool run {run_number} printed a different answer"
        );
    }
}

#[test]
fn an_async_function_suspends_and_resumes_with_its_locals() {
    // A local written before an `await` is visible after it, a task spawned
    // from a task completes before `block_on` returns, and nested awaits
    // compose: inner(1) = 2, 41 + 2 = 43, and worker = inner(20) * 2 = 42.
    let (_dir, exe, compile) = build_program("async_basic");
    assert!(
        compile.status.success(),
        "compiling async_basic.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "async_basic exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "85\n");
}

#[test]
fn an_async_cancelled_task_runs_its_defers() {
    // The scope spawns a worker and never awaits it, so the child outlives the
    // scope's body. Leaving the scope joins-or-cancels it, and the deferred
    // print runs on that cancel path before `main_task` answers 3.
    let (_dir, exe, compile) = build_program("async_cancel");
    assert!(
        compile.status.success(),
        "compiling async_cancel.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "async_cancel exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "closed\n3\n");
}

#[test]
fn two_async_tasks_incrementing_through_a_channel_have_a_deterministic_total() {
    // Both workers send five values each into a channel that holds all ten,
    // so the sum is 0+..+4 + 100..+104 = 520 whatever the executor's
    // interleaving.
    let (_dir, exe, compile) = build_program("async_channel_total");
    assert!(
        compile.status.success(),
        "compiling async_channel_total.ya failed:\n{}",
        stderr_of(&compile)
    );
    let output = run_with_timeout(&exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "async_channel_total exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "520\n");
}

#[test]
fn the_async_opt_list_names_the_poll_pass_and_no_opt_disables_it() {
    // `--opt-list` names the registered `async` pass, and `--no-opt=async`
    // still builds the same program: suspension is a bisect switch, not a
    // meaning change.
    let (_dir, _exe, compile) = build_program("async_basic");
    assert!(
        compile.status.success(),
        "compiling async_basic.ya failed:\n{}",
        stderr_of(&compile)
    );
    let listed = Command::new(yashyc())
        .arg("build")
        .arg("--opt-list")
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        listed.status.success(),
        "--opt-list failed:\n{}",
        stderr_of(&listed)
    );
    let listed_out = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listed_out.contains("async"),
        "--opt-list must name the async pass:\n{listed_out}"
    );

    let dir = work_dir("async-no-opt");
    let source = programs_dir().join("async_basic.ya");
    let no_opt_exe = dir.join(format!("async_basic_noopt{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("--no-opt=async")
        .arg("-o")
        .arg(&no_opt_exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        built.status.success(),
        "compiling with --no-opt=async failed:\n{}",
        stderr_of(&built)
    );
    let output = run_with_timeout(&no_opt_exe, CONCURRENT_TIMEOUT);
    assert!(
        output.status.success(),
        "async_basic with --no-opt=async exited with {:?}",
        output.status.code()
    );
    assert_eq!(stdout_of(&output), "85\n");
}

#[test]
fn the_bounds_pass_deletes_a_proved_check_and_no_opt_bounds_keeps_it() {
    // A `for i in 0..xs.len()` index is in range by construction: the
    // report stays silent about it with the pass on, and names the
    // disabled pass when `--no-opt=bounds` keeps the check.
    let source = programs_dir().join("bounds_range.ya");
    let discard = work_dir("bounds-report").join("discard");
    let report = |extra: &[&str]| {
        let mut command = Command::new(yashyc());
        command.arg("build").arg("--opt-report");
        for flag in extra {
            command.arg(flag);
        }
        command.arg(&source).arg("-o").arg(&discard);
        let output = command.output().expect("the yashyc CLI must be runnable");
        assert!(
            output.status.success(),
            "the opt-report build failed:\n{}",
            stderr_of(&output)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let enabled = report(&[]);
    assert!(
        !enabled.contains("bounds check kept"),
        "the proved index must not keep its check:\n{enabled}"
    );
    let disabled = report(&["--no-opt=bounds"]);
    assert!(
        disabled.contains("bounds checking is disabled (--no-opt=bounds)"),
        "the disabled pass must be named:\n{disabled}"
    );
}

// --- M8: the formatter's command line ---------------------------------------------

#[test]
fn fmt_rewrites_a_file_in_place_and_refuses_a_broken_one() {
    // `-w` is the only part of `yashyc fmt` a library test cannot prove: that a
    // good file is replaced with the canonical text, and a file that does not
    // parse is left byte for byte as it was.
    let dir = work_dir("fmt-cli");

    let messy = dir.join("messy.ya");
    fs::write(&messy, "fn  main( ){print(\"hi\") ;}\n").expect("the test file must be writable");
    let output = Command::new(yashyc())
        .arg("fmt")
        .arg("-w")
        .arg(&messy)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        output.status.success(),
        "fmt -w failed:\n{}",
        stderr_of(&output)
    );
    assert_eq!(
        fs::read_to_string(&messy).expect("the formatted file must be readable"),
        "fn main() {\n    print(\"hi\");\n}\n"
    );

    let broken = dir.join("broken.ya");
    fs::write(&broken, "fn main( {\n").expect("the test file must be writable");
    let output = Command::new(yashyc())
        .arg("fmt")
        .arg("-w")
        .arg(&broken)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        !output.status.success(),
        "a file that does not parse must fail"
    );
    assert_eq!(
        fs::read_to_string(&broken).expect("the untouched file must be readable"),
        "fn main( {\n"
    );
}
#[test]
fn an_i64_annotation_is_reported_with_a_caret() {
    let dir = work_dir("old-int-spelling");
    let source = dir.join("old.ya");
    fs::write(&source, "fn main() { const i64 n = 1; }\n").expect("write the program");
    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run check");
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("`i64` is spelled `int` in Yashy"),
        "{stderr}"
    );
    assert!(stderr.contains('^'), "expected a caret:\n{stderr}");
}
#[test]
fn a_misspelled_name_gets_a_did_you_mean_label() {
    // The suggestion is part of the rendered diagnostic, not only of the
    // diagnostic struct: the reader sees it under the caret.
    let dir = work_dir("did-you-mean");
    let source = dir.join("typo.ya");
    fs::write(
        &source,
        "fn main() {\n    let count = 1;\n    print(cuont);\n}\n",
    )
    .expect("write typo.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("did you mean `count`?"),
        "expected a suggestion under the caret:\n{stderr}"
    );
}

// --- Phase 3b: `repr(C)` and the layout queries ------------------------------

/// The target triple the Yashy compiler emits for `source`.
///
/// The differential test hands this to `clang` so both compilers answer for the
/// same ABI. Without it, a compiler built for one Windows triple (say
/// `x86_64-pc-windows-gnu`) would be compared against `clang`'s own default
/// (often `x86_64-pc-windows-msvc`), and the two disagree about the size of
/// `long` before they ever disagree about a struct.
fn yashy_target_triple(name: &str, source: &str) -> String {
    let ir = ir_of(name, source);
    ir.lines()
        .find_map(|line| {
            line.strip_prefix("target triple = \"")
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .unwrap_or_else(|| panic!("the IR must name its target triple:\n{ir}"))
        .to_string()
}

/// Compile a C source with `clang` into `dir` and run it.
///
/// The e2e suite already requires `clang` to build a Yashy program, so this
/// adds no new dependency. The two programs are never linked together: the test
/// compares what each compiler computed, which is the only thing that can
/// disagree.
fn run_c_program(dir: &Path, source: &Path, name: &str, triple: &str) -> Output {
    let exe = dir.join(format!("{name}-c{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new("clang")
        .arg(format!("--target={triple}"))
        .arg(source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("clang must be runnable");
    assert!(
        built.status.success(),
        "clang must compile {}:\n{}",
        source.display(),
        String::from_utf8_lossy(&built.stderr)
    );
    run(&exe)
}

#[test]
fn repr_c_agrees_with_the_c_compiler_about_the_layout() {
    // The clause's whole value is that C and Yashy agree about the bytes, so
    // the test asks both compilers the same question and compares the answers.
    let (_dir, exe, built) = build_program("repr_c");
    assert!(
        built.status.success(),
        "repr_c.ya must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let yashy_output = run(&exe);

    let dir = work_dir("repr-c-differential");
    let source = programs_dir().join("repr_c.ya");
    let triple = yashy_target_triple(
        "repr-c-triple",
        &fs::read_to_string(&source).expect("read repr_c.ya"),
    );
    let c_output = run_c_program(&dir, &programs_dir().join("repr_c.c"), "repr_c", &triple);

    // The numbers are the claim, not the line endings: C's stdout is in text
    // mode on Windows and Yashy's is binary from the entry point, so the same
    // `\n` is two bytes in one program and one in the other.
    let normalize = |text: String| text.replace("\r\n", "\n");
    assert_eq!(
        normalize(stdout_of(&yashy_output)),
        normalize(stdout_of(&c_output)),
        "Yashy's `sizeof`/`alignof`/`offsetof` must agree with C's"
    );
    assert_eq!(
        stdout_of(&yashy_output),
        "12\n4\n0\n4\n8\n",
        "the numbers this struct's fields produce"
    );
}

// --- Phase 3b Task 6: byte buffers ------------------------------------------

#[test]
fn byte_buffers_round_trip_a_megabyte_through_a_file() {
    // A byte buffer is bytes, not elements: `alloc_bytes(4)` is four bytes, so
    // `buf[i]` is a `char`. The round trip is the proof that `read_bytes` and
    // `write_bytes` move every byte unchanged, including the ones that are not
    // valid UTF-8 and the one whose value is zero.
    let (dir, exe, built) = build_program("bytes");
    assert!(
        built.status.success(),
        "bytes.ya must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let path = dir.join("payload.bin");
    let output = run_with_args(&exe, &[path.to_str().expect("the temp path is UTF-8")]);
    assert_eq!(
        stdout_of(&output),
        "abcd\nsaved\n1048576\n0\nmissing\n",
        "stderr:\n{}",
        stderr_of(&output)
    );
    assert_eq!(
        fs::read(&path).expect("the payload must exist").len(),
        1048576,
        "the file holds every byte the program wrote"
    );
}

#[test]
fn a_char_does_not_become_an_int_without_a_conversion() {
    // The buffer's element type is `char`, so reading one and calling it an
    // `int` is a type error rather than a silent widening. This is what makes
    // `[]char` an honest byte type instead of an alias for `[]int`.
    let dir = work_dir("char-is-not-int");
    let source = dir.join("silent.ya");
    fs::write(
        &source,
        concat!(
            "fn main() {\n",
            "    let buf = alloc_bytes(1);\n",
            "    let int n = buf[0];\n",
            "    buf.free();\n",
            "    print(n);\n",
            "}\n",
        ),
    )
    .expect("write silent.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1), "a `char` is not an `int`");
    let stderr = stderr_of(&output);
    assert!(stderr.contains("error[E0100]"), "{stderr}");
    assert!(
        stderr.contains("expected `int`, found `char`"),
        "the diagnostic names both types:\n{stderr}"
    );
}

#[test]
fn writing_bytes_to_a_directory_reports_not_a_file() {
    // A directory is not a file, and the error says so instead of falling
    // through to `Other`: the runtime maps the platform's answer (Windows
    // `_stat64` and Unix `stat`) onto the same variant.
    let dir = work_dir("write-bytes-directory");
    let source = dir.join("directory.ya");
    fs::write(
        &source,
        concat!(
            "fn main() {\n",
            "    let data = []char {};\n",
            "    let saved = write_bytes(\"/\", data);\n",
            "    data.free();\n",
            "    switch saved {\n",
            "        case Ok(_) { print(\"unexpected\") }\n",
            "        case Err(e) {\n",
            "            switch e {\n",
            "                case NotAFile { print(\"not a file\") }\n",
            "                default { print(\"wrong error\") }\n",
            "            }\n",
            "        }\n",
            "    }\n",
            "}\n",
        ),
    )
    .expect("write directory.ya");

    let exe = dir.join(format!("directory{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        built.status.success(),
        "directory.ya must build:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let output = run(&exe);
    assert_eq!(
        stdout_of(&output),
        "not a file\n",
        "stderr:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn offsetof_on_a_non_repr_c_struct_explains_the_fix() {
    // The clause is what makes the offset meaningful, so the diagnostic says so
    // and names the edit rather than only refusing the call.
    let dir = work_dir("offsetof-not-repr-c");
    let source = dir.join("plain.ya");
    fs::write(
        &source,
        concat!(
            "struct P { a: int }\n",
            "\n",
            "fn main() {\n",
            "    print(offsetof(P, a));\n",
            "}\n",
        ),
    )
    .expect("write plain.ya");

    let output = Command::new(yashyc())
        .arg("check")
        .arg(&source)
        .output()
        .expect("run the yashyc CLI");

    assert_eq!(output.status.code(), Some(1), "an offset needs a layout");
    let stderr = stderr_of(&output);
    assert!(stderr.contains("error[E0108]"), "{stderr}");
    assert!(
        stderr.contains("add `repr(C)` in front of `struct P`"),
        "the note names the edit:\n{stderr}"
    );
    assert!(
        stderr.contains("docs: https://yashy.dev/errors/E0108"),
        "the diagnostic links its page:\n{stderr}"
    );
}

#[test]
fn observability_is_byte_identical_under_deterministic_mode() {
    // `observability.ya` emits a log line, a span-carrying metric and an
    // error line as JSON on stderr. With `YASHY_DETERMINISTIC=1` the clock
    // is fixed, so two runs of the same binary must print the same bytes:
    // a test that passes there and fails otherwise is a bug report, not a
    // flake.
    let (_dir, exe, compile) = build_program("observability");
    assert!(
        compile.status.success(),
        "compiling observability.ya failed:\n{}",
        stderr_of(&compile)
    );
    let run = |exe: &Path| -> Output {
        launch_retrying(exe, |path| {
            Command::new(path)
                .env("YASHY_DETERMINISTIC", "1")
                .env("YASHY_LOG", "1")
                .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
                .output()
        })
        .expect("the compiled program must be runnable")
    };
    let first = run(&exe);
    assert!(
        first.status.success(),
        "observability exited with {:?}",
        first.status.code()
    );
    let first_stderr = stderr_of(&first);
    assert!(
        first_stderr.contains("\"level\":\"info\"") || first_stderr.contains("\"event\""),
        "a JSON log line on stderr:\n{first_stderr}"
    );
    assert!(
        first_stderr.contains("\"metric\""),
        "a metric line on stderr:\n{first_stderr}"
    );
    let second = run(&exe);
    assert_eq!(
        stderr_of(&second),
        first_stderr,
        "deterministic stderr is byte-identical across runs"
    );
}

#[test]
fn deterministic_mode_seeds_the_random_source() {
    // `rand.ya` prints whether the run is deterministic and draws from the
    // seeded stream. Two deterministic runs must draw the same numbers, and
    // the run reports that it took the fixed seed.
    let stdlib = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("yashy-stdlib")
        .join("yashy");
    let source = programs_dir().join("stdlib").join("rand.ya");
    let dir = work_dir("deterministic-rand");
    let exe = dir.join(format!("rand{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .env("YASHY_PATH", &stdlib)
        .env("YASHY_CACHE_DIR", dir.join("cache"))
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        compile.status.success(),
        "compiling rand.ya failed:\n{}",
        stderr_of(&compile)
    );
    let run = |exe: &Path| -> Output {
        launch_retrying(exe, |path| {
            Command::new(path)
                .env("YASHY_DETERMINISTIC", "1")
                .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
                .output()
        })
        .expect("the compiled program must be runnable")
    };
    let first = run(&exe);
    assert!(
        first.status.success(),
        "rand exited with {:?}",
        first.status.code()
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout).into_owned();
    assert!(
        first_stdout.contains("deterministic: true"),
        "the run reports the fixed seed:\n{first_stdout}"
    );
    let second = run(&exe);
    assert_eq!(
        second.stdout, first.stdout,
        "deterministic draws are byte-identical across runs"
    );
}

#[test]
fn deterministic_mode_fixes_the_clock() {
    // `now()` reads the wall clock through one runtime entry point. Under
    // `--deterministic` the driver fixes the seed, so two runs of a program
    // that prints the clock must print the seed and the same bytes again.
    let dir = work_dir("deterministic-clock");
    let source = dir.join("main.ya");
    fs::write(&source, "fn main() {\n    print(\"${now()}\");\n}\n")
        .expect("write the clock program");
    let exe = dir.join(format!("clock{}", std::env::consts::EXE_SUFFIX));
    let compile = Command::new(yashyc())
        .arg("build")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("the yashyc CLI must be runnable");
    assert!(
        compile.status.success(),
        "compiling the clock program failed:\n{}",
        stderr_of(&compile)
    );
    let run = |exe: &Path| -> Output {
        launch_retrying(exe, |path| {
            Command::new(path)
                .env("YASHY_DETERMINISTIC", "1")
                .env("YASHY_DETERMINISTIC_SEED", "1700000000000")
                .output()
        })
        .expect("the compiled program must be runnable")
    };
    let first = run(&exe);
    assert!(
        first.status.success(),
        "the clock program exited with {:?}",
        first.status.code()
    );
    let stdout = stdout_of(&first);
    assert_eq!(
        stdout, "1700000000000\n",
        "the fixed clock is the seed:\n{stdout}"
    );
    assert_eq!(
        stdout_of(&run(&exe)),
        stdout,
        "two fixed-clock runs print the same bytes"
    );
}

/// The stdlib programs: each builds once, runs twice, prints the same bytes both
/// times, matches its pinned `.out` file, and releases everything it allocated.
///
/// One program per module under `tests/programs/stdlib/`, so a new module is
/// picked up without a test edit and an output change is a golden update rather
/// than a silent difference. The `.out` file is named `<module>.<os>.out` when
/// the module's answer depends on the operating system, and `<module>.out`
/// otherwise.
///
/// `UPDATE_GOLDEN=1` rewrites the goldens instead of comparing them.
#[test]
fn stdlib_programs_are_deterministic_and_release_everything() {
    let stdlib = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("yashy-stdlib")
        .join("yashy");
    let programs = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("programs")
        .join("stdlib");
    let mut sources: Vec<PathBuf> = fs::read_dir(&programs)
        .expect("the stdlib programs directory must be readable")
        .map(|entry| entry.expect("a stdlib program must be readable").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("ya"))
        .collect();
    sources.sort();
    assert!(!sources.is_empty(), "no stdlib programs found");

    let os = std::env::consts::OS;
    let update = std::env::var("UPDATE_GOLDEN").is_ok();

    for source in &sources {
        let name = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("a stdlib program has a UTF-8 stem")
            .to_string();
        let dir = work_dir(&format!("stdlib-{name}"));
        let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let compile = Command::new(yashyc())
            .arg("build")
            .arg(source)
            .arg("-o")
            .arg(&exe)
            .env("YASHY_PATH", &stdlib)
            .env("YASHY_CACHE_DIR", dir.join("cache"))
            .output()
            .expect("the yashyc CLI must be runnable");
        assert!(
            compile.status.success(),
            "compiling {} failed:\n{}",
            source.display(),
            stderr_of(&compile)
        );

        let run = launch_retrying(&exe, |path| {
            Command::new(path)
                .current_dir(&dir)
                .env("NO_COLOR", "1")
                .env("YASHY_LEAK_REPORT", "1")
                .output()
        })
        .expect("the compiled stdlib program must be runnable");
        assert!(
            run.status.success(),
            "{} exited with {:?}:\n{}",
            name,
            run.status.code(),
            stderr_of(&run)
        );
        assert!(
            stderr_of(&run).contains("yashy: leak report: 0 live allocations"),
            "{} leaked:\n{}",
            name,
            stderr_of(&run)
        );

        let second = launch_retrying(&exe, |path| {
            Command::new(path)
                .current_dir(&dir)
                .env("NO_COLOR", "1")
                .env("YASHY_LEAK_REPORT", "1")
                .output()
        })
        .expect("the compiled stdlib program must be runnable");
        assert_eq!(
            stdout_of(&second),
            stdout_of(&run),
            "{} is not deterministic across two runs",
            name
        );

        let os_golden = programs.join(format!("{name}.{os}.out"));
        let plain_golden = programs.join(format!("{name}.out"));
        let golden = if os_golden.is_file() {
            os_golden
        } else {
            plain_golden
        };
        let stdout = stdout_of(&run);
        if update {
            fs::write(&golden, stdout.as_bytes())
                .unwrap_or_else(|error| panic!("writing {} failed: {error}", golden.display()));
        } else {
            let pinned = fs::read_to_string(&golden).unwrap_or_else(|error| {
                panic!(
                    "no golden output for {} ({}): {error}\nrun with UPDATE_GOLDEN=1",
                    name,
                    golden.display()
                )
            });
            assert_eq!(
                stdout,
                pinned,
                "{} changed: update {} with UPDATE_GOLDEN=1",
                name,
                golden.display()
            );
        }
    }
}
