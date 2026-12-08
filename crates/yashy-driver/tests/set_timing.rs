//! The 10,000-element `Set` lookup must be a probe, not a walk.
//!
//! `Set` keeps insertion order, which used to mean `contains` scanned the
//! members. The index is now an open-addressed table, so a lookup does not
//! depend on how many keys were inserted. This test builds one 10,000-member
//! set, probes it four million times, and requires the whole run to finish
//! inside a budget that a linear scan cannot meet (it would compare roughly
//! ten billion elements) while a hashed lookup clears it by two orders of
//! magnitude.

mod common;

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Generous enough for a slow shared runner, small enough that a linear scan
/// of 10,000 keys over four million probes cannot hide inside it.
const BUDGET: Duration = Duration::from_secs(5);

#[test]
fn ten_thousand_element_lookups_are_constant_time() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stdlib = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("yashy-stdlib")
        .join("yashy");
    let dir = common::work_dir("set-timing");
    fs::write(
        dir.join("main.ya"),
        r#"import collections;

fn main() {
    let set = set_new[int]();
    let i = 0;
    while i < 10000 {
        set.insert(i);
        i = i + 1;
    }
    let found = 0;
    let probe = 0;
    while probe < 4000000 {
        if set.contains(5000) {
            found = found + 1;
        }
        probe = probe + 1;
    }
    print("${found}");
    set.free();
}
"#,
    )
    .expect("the timing program must be writable");

    let binary = dir.join(format!("set-timing{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(dir.join("main.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &stdlib)
        .env("YASHY_CACHE_DIR", dir.join("cache"))
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the set timing program failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let mut child = Command::new(&binary)
        .current_dir(&dir)
        .env("YASHY_LEAK_REPORT", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the timing program must start");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .expect("the timing program must be waitable")
        {
            break status;
        }
        if started.elapsed() > BUDGET {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "probe 10,000 keys four million times took longer than {:?}; \
                 `Set.contains` is walking the members instead of probing the index",
                BUDGET
            );
        }
    };
    let output = child
        .wait_with_output()
        .expect("the timing program's output must be readable");
    assert!(
        status.success(),
        "the timing program exited with {:?}:\n{}",
        status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "4000000",
        "every probe of an inserted key must answer true"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("0 live allocations"),
        "the set must release its members:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
