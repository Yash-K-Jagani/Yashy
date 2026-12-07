//! MySQL/MariaDB CRUD, error classification and TLS against a live server.
//!
//! The fixture is a throwaway server started with `mariadb-install-db` and
//! `mariadbd`, so the test proves the connector against a real server and a
//! real Connector/C rather than a canned transcript. The data directory lives
//! under the temp directory and is removed on drop.
//!
//! A host without MariaDB prints one diagnostic line and skips, which is the
//! plan's rule for a fixture that a checkout cannot provide.

mod common;

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn mysql_home() -> Option<PathBuf> {
    let usable = |dir: &Path| {
        dir.join("bin/mariadbd.exe").is_file()
            || dir.join("bin/mariadbd").is_file()
            || dir.join("mariadbd.exe").is_file()
            || dir.join("mariadbd").is_file()
    };
    if let Ok(value) = std::env::var("YASHY_MARIADB_HOME") {
        let dir = PathBuf::from(value);
        if usable(&dir) {
            return Some(dir);
        }
    }
    if let Ok(user) = std::env::var("USERPROFILE") {
        for flavour in ["mariadb", "mysql"] {
            let dir = Path::new(&user).join(format!("scoop/apps/{flavour}/current"));
            if usable(&dir) {
                return Some(dir);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.join("mariadbd").is_file() || dir.join("mariadbd.exe").is_file() {
            return dir.parent().map(Path::to_path_buf);
        }
    }
    None
}

fn bin(home: &Path, name: &str) -> PathBuf {
    // Linux distros put the server binary in sbin (e.g. /usr/sbin/mariadbd).
    for relative in [
        name.to_string(),
        format!("bin/{name}"),
        format!("sbin/{name}"),
    ] {
        let direct = home.join(relative);
        if direct.is_file() {
            return direct;
        }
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

fn root_of() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn prepended_path(home: &Path) -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    // `libmariadb.dll` lives in `lib/` while the server and client tools live
    // in `bin/`, so both must be on the search path at run time.
    let mut paths = vec![home.join("lib"), home.join("bin"), home.to_path_buf()];
    paths.extend(std::env::split_paths(&current));
    std::env::join_paths(paths).expect("a valid PATH")
}

struct Server {
    home: PathBuf,
    root: PathBuf,
    port: u16,
    child: Option<Child>,
}

impl Server {
    fn start(root: &Path) -> Option<Server> {
        let home = mysql_home()?;
        let data = root.join("data");
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).expect("the data directory must be created");
        let mut install_cmd = Command::new(bin(&home, "mariadb-install-db"));
        install_cmd.arg(format!("--datadir={}", data.display()));
        // The Windows installer exe consumes --password itself; the Linux
        // script leaks it into the bootstrap server as an unknown variable,
        // so there the root password is set after first start instead.
        #[cfg(windows)]
        {
            install_cmd.arg("--password=secret").arg("--port=0");
        }
        #[cfg(not(windows))]
        {
            install_cmd.arg("--auth-root-authentication-method=normal");
        }
        let install = install_cmd
            .current_dir(root)
            .env("PATH", prepended_path(&home))
            .output()
            .expect("mariadb-install-db must run");
        assert!(
            install.status.success(),
            "mariadb-install-db failed:\n{}\n{}",
            String::from_utf8_lossy(&install.stdout),
            String::from_utf8_lossy(&install.stderr)
        );

        let port = free_port();
        let fixtures = root_of().join("packages/tls/tests/fixtures");
        let cert = fixtures.join("server.crt");
        let key = fixtures.join("server.key");
        let ca = fixtures.join("ca.crt");
        let log = root.join("server.log");
        let out = std::fs::File::create(&log).expect("the server log must open");
        let err = out.try_clone().expect("the server log must clone");
        let mut server_cmd = Command::new(bin(&home, "mariadbd"));
        server_cmd
            .arg("--no-defaults")
            .arg(format!("--datadir={}", data.display()))
            .arg(format!("--port={port}"))
            .arg("--bind-address=127.0.0.1")
            .arg("--console")
            .arg(format!("--ssl-ca={}", ca.display()))
            .arg(format!("--ssl-cert={}", cert.display()))
            .arg(format!("--ssl-key={}", key.display()));
        // A fresh socket path per fixture: the distro default
        // (/run/mysqld/mysqld.sock) may already belong to a system server.
        #[cfg(not(windows))]
        {
            server_cmd.arg(format!("--socket={}", root.join("mysql.sock").display()));
        }
        let child = server_cmd
            .env("PATH", prepended_path(&home))
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .spawn()
            .expect("mariadbd must start");
        let server = Server {
            home,
            root: root.to_path_buf(),
            port,
            child: Some(child),
        };
        #[cfg(not(windows))]
        {
            server.wait_ready("");
            server.set_root_password();
        }
        server.wait_ready("secret");
        Some(server)
    }

    #[cfg(not(windows))]
    fn set_root_password(&self) {
        // Set the password for both account names a loopback connection can
        // match (`root@localhost` via name resolution, `root@127.0.0.1` via
        // literal IPv4), since which one a client lands on depends on how
        // it spells the host.
        let sql = "CREATE USER IF NOT EXISTS 'root'@'127.0.0.1' IDENTIFIED BY 'secret'; \
                   ALTER USER 'root'@'127.0.0.1' IDENTIFIED BY 'secret'; \
                   GRANT ALL PRIVILEGES ON *.* TO 'root'@'127.0.0.1' WITH GRANT OPTION; \
                   ALTER USER 'root'@'localhost' IDENTIFIED VIA mysql_native_password USING PASSWORD('secret'); \
                   FLUSH PRIVILEGES;";
        let set = Command::new(bin(&self.home, "mariadb"))
            .arg("--host=127.0.0.1")
            .arg(format!("--port={}", self.port))
            .arg("--user=root")
            .arg(format!("--execute={sql}"))
            .env("PATH", prepended_path(&self.home))
            .output()
            .expect("the mariadb client must run");
        assert!(
            set.status.success(),
            "setting the fixture root password failed:\n{}\n{}",
            String::from_utf8_lossy(&set.stdout),
            String::from_utf8_lossy(&set.stderr)
        );
    }

    fn wait_ready(&self, password: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let mut ping = Command::new(bin(&self.home, "mariadb-admin"));
            ping.arg("--host=127.0.0.1")
                .arg(format!("--port={}", self.port))
                .arg("--user=root");
            if !password.is_empty() {
                ping.arg(format!("--password={password}"));
            }
            let attempt = ping
                .arg("ping")
                .env("PATH", prepended_path(&self.home))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if let Ok(status) = attempt {
                if status.success() {
                    return;
                }
            }
            if Instant::now() >= deadline {
                let log = self.root.join("server.log");
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                panic!("the MariaDB fixture never became ready:\n{text}");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new(bin(&self.home, "mariadb-admin"))
            .arg("--host=127.0.0.1")
            .arg(format!("--port={}", self.port))
            .arg("--user=root")
            .arg("--password=secret")
            .arg("shutdown")
            .env("PATH", prepended_path(&self.home))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn mysql_crud_error_classes_and_tls_run_against_a_live_server() {
    let root = root_of();
    let work = common::work_dir("mysql");
    let Some(server) = Server::start(&work) else {
        eprintln!("skipping mysql: no mariadbd on this host (set YASHY_MARIADB_HOME)");
        return;
    };
    let port = server.port;
    let ca = root
        .join("packages/tls/tests/fixtures/ca.crt")
        .to_string_lossy()
        .to_string();
    // `selfsigned.crt` is not the CA that signed the server certificate.
    let wrong_ca = root
        .join("packages/tls/tests/fixtures/selfsigned.crt")
        .to_string_lossy()
        .to_string();

    let paths = common::search_path(&[
        root.join("crates/yashy-stdlib/yashy"),
        root.join("packages/db/src"),
        root.join("packages/mysql/src"),
    ]);
    let dir = common::work_dir("mysql-program");
    let binary = common::exe(&dir, "mysql-crud");
    let build = Command::new(common::yashyc())
        .arg("build")
        .arg(root.join("packages/mysql/tests/crud.ya"))
        .arg("-o")
        .arg(&binary)
        .env("YASHY_PATH", &paths)
        .env("YASHY_MARIADB_HOME", &server.home)
        .current_dir(&root)
        .output()
        .expect("the compiler must run");
    assert!(
        build.status.success(),
        "building the MySQL test failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run = Command::new(&binary)
        .env("YASHY_LEAK_REPORT", "1")
        .env("YASHY_MY_HOST", "127.0.0.1")
        .env("YASHY_MY_PORT", port.to_string())
        .env("YASHY_MY_USER", "root")
        .env("YASHY_MY_PASSWORD", "secret")
        .env("YASHY_MY_DATABASE", "test")
        .env("YASHY_MY_CA", &ca)
        .env("YASHY_MY_WRONG_CA", &wrong_ca)
        .env("YASHY_MY_TLS_HOST", "localhost")
        .env("PATH", prepended_path(&server.home))
        .output()
        .expect("the MySQL test must run");
    assert!(
        run.status.success(),
        "the MySQL test exited with {:?}:\n{}\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "mysql-ok\n",
        "unexpected output"
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("yashy: leak report: 0 live allocations"),
        "the MySQL test leaked:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
