//! PostgreSQL CRUD, error classification and TLS against a live server.
//!
//! The fixture is a throwaway database cluster started with `initdb` and
//! `pg_ctl`, so the test proves the connector against a real libpq and a real
//! server rather than a canned transcript. The cluster needs no Docker: it
//! runs as the current user under the temp directory and is removed on drop.
//!
//! A host without PostgreSQL prints one diagnostic line and skips, which is
//! the plan's rule for a fixture that a checkout cannot provide.

mod common;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn postgres_home() -> Option<PathBuf> {
    let usable = |dir: &Path| {
        dir.join("bin/initdb.exe").is_file()
            || dir.join("bin/initdb").is_file()
            || dir.join("initdb.exe").is_file()
            || dir.join("initdb").is_file()
    };
    if let Ok(value) = std::env::var("YASHY_POSTGRES_HOME") {
        let dir = PathBuf::from(value);
        if usable(&dir) {
            return Some(dir);
        }
    }
    if let Ok(user) = std::env::var("USERPROFILE") {
        let dir = Path::new(&user).join("scoop/apps/postgresql/current");
        if usable(&dir) {
            return Some(dir);
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.join("initdb").is_file() || dir.join("initdb.exe").is_file() {
            return dir.parent().map(Path::to_path_buf);
        }
    }
    None
}

fn bin(home: &Path, name: &str) -> PathBuf {
    let direct = home.join(name);
    if direct.is_file() {
        return direct;
    }
    let in_bin = home.join("bin").join(name);
    if in_bin.is_file() {
        return in_bin;
    }
    home.join("bin").join(format!("{name}.exe"))
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a loopback listener must bind")
        .local_addr()
        .expect("the listener has an address")
        .port()
}

struct Cluster {
    home: PathBuf,
    data: PathBuf,
    port: u16,
    started: bool,
}

impl Cluster {
    fn start(root: &Path) -> Option<Cluster> {
        let home = postgres_home()?;
        let data = root.join("data");
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).expect("the data directory must be created");
        let initdb = bin(&home, "initdb");
        let init = Command::new(&initdb)
            .arg("-D")
            .arg(&data)
            .arg("-U")
            .arg("postgres")
            .arg("-A")
            .arg("trust")
            .arg("--encoding=UTF8")
            .arg("--no-locale")
            .output()
            .expect("initdb must run");
        assert!(
            init.status.success(),
            "initdb failed:\n{}",
            String::from_utf8_lossy(&init.stderr)
        );

        let port = free_port();
        let fixtures = root_of().join("packages/tls/tests/fixtures");
        // PostgreSQL refuses a private key with group/world access (POSIX
        // hosts), so the fixture pair is copied in and the key tightened.
        let cert = root.join("server.crt");
        let key = root.join("server.key");
        std::fs::copy(fixtures.join("server.crt"), &cert)
            .expect("the fixture certificate must copy");
        std::fs::copy(fixtures.join("server.key"), &key).expect("the fixture key must copy");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))
                .expect("the fixture key permissions must tighten");
        }
        let conf = format!(
            "\nport = {port}\nlisten_addresses = '127.0.0.1'\n\
             unix_socket_directories = '{}'\nssl = on\nssl_cert_file = '{}'\nssl_key_file = '{}'\n",
            root.to_string_lossy().replace('\\', "/"),
            cert.to_string_lossy().replace('\\', "/"),
            key.to_string_lossy().replace('\\', "/"),
        );
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(data.join("postgresql.conf"))
            .expect("the cluster configuration must open");
        file.write_all(conf.as_bytes())
            .expect("the cluster configuration must write");

        let log = root.join("postgres.log");
        // `pg_ctl start` leaves a `cmd` wrapper holding its own inherited
        // handles on Windows, so capturing stdout would wait for the server
        // to exit. The server's own output goes to `-l`; discard the rest.
        let start = Command::new(bin(&home, "pg_ctl"))
            .arg("-D")
            .arg(&data)
            .arg("-l")
            .arg(&log)
            .arg("-w")
            .arg("start")
            .env("PATH", prepended_path(&home))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("pg_ctl must run");
        assert!(
            start.success(),
            "pg_ctl start failed; see {}",
            log.display()
        );
        let cluster = Cluster {
            home,
            data,
            port,
            started: true,
        };
        cluster.wait_ready();
        Some(cluster)
    }

    fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let attempt = Command::new(bin(&self.home, "pg_isready"))
                .arg("-h")
                .arg("127.0.0.1")
                .arg("-p")
                .arg(self.port.to_string())
                .output();
            if let Ok(output) = attempt {
                if output.status.success() {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "the PostgreSQL fixture never became ready"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if !self.started {
            return;
        }
        let _ = Command::new(bin(&self.home, "pg_ctl"))
            .arg("-D")
            .arg(&self.data)
            .arg("-m")
            .arg("immediate")
            .arg("stop")
            .env("PATH", prepended_path(&self.home))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn prepended_path(home: &Path) -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![home.join("bin"), home.to_path_buf()];
    paths.extend(std::env::split_paths(&current));
    std::env::join_paths(paths).expect("a valid PATH")
}

fn root_of() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn postgres_crud_errors_and_tls_run_against_a_live_server() {
    let root = root_of();
    let Some(cluster) = Cluster::start(&common::work_dir("postgres")) else {
        eprintln!("skipping postgres: no initdb/pg_ctl on this host (set YASHY_POSTGRES_HOME)");
        return;
    };
    let port = cluster.port;
    let base = format!("host=127.0.0.1 port={port} user=postgres dbname=postgres");
    let conninfo = format!("{base} sslmode=disable");
    // libpq treats a backslash as an escape in a connection string, so a
    // Windows path travels with forward slashes.
    let ca = root
        .join("packages/tls/tests/fixtures/ca.crt")
        .to_string_lossy()
        .replace('\\', "/");
    let tls = format!(
        "host=localhost port={port} user=postgres dbname=postgres sslmode=verify-full sslrootcert={ca}"
    );
    // The server certificate names `localhost`, not the loopback address.
    let bad_tls = format!(
        "host=127.0.0.1 port={port} user=postgres dbname=postgres sslmode=verify-full sslrootcert={ca}"
    );

    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/postgres/src"),
    ]);
    let dir = common::work_dir("postgres-program");
    let binary = common::exe(&dir, "postgres-crud");
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/postgres/tests/crud.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .env("YASHY_POSTGRES_HOME", &cluster.home)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the PostgreSQL test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .env("YASHY_PG_CONNINFO", &conninfo)
        .env("YASHY_PG_TLS_CONNINFO", &tls)
        .env("YASHY_PG_TLS_BAD_CONNINFO", &bad_tls)
        .env("PATH", prepended_path(&cluster.home))
        .output()
        .expect("the PostgreSQL test must run");
    assert!(
        run.status.success(),
        "the PostgreSQL test exited with {:?}:\n{}\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "postgres-ok\n",
        "unexpected output"
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the PostgreSQL test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// The unused `Child` import keeps the fixture honest if the lifecycle grows
/// a detached process; today `pg_ctl` starts a daemon and returns.
#[allow(dead_code)]
fn _detached(_child: Child) {}
