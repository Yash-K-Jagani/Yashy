# Yashy quickstart

This page is the short path from a clean machine to a running program. The
longer, project-shaped version is [Your first CLI](tutorial/12-first-cli.md).

## 1. Install LLVM

Yashy compiles through `clang`, so it needs LLVM:

| Platform | Command |
|---|---|
| Ubuntu / Debian | `sudo apt install clang llvm` |
| Fedora / RHEL | `sudo dnf install clang llvm` |
| Arch | `sudo pacman -S clang llvm` |
| Windows | `winget install LLVM.LLVM` |
| macOS | `brew install llvm` |

macOS is a claimed platform on the downloadable-archive basis: releases ship
macOS archives (both architectures, install-tested on a clean runner), but
without a Developer ID signature they need a one-time Gatekeeper override,
described in step 2. A signed and notarised archive is not claimed.

## 2. Install Yashy

**Windows.** Download the release zip, extract it, and run:

```powershell
.\install.ps1
```

If PowerShell refuses to run a local script, use
`powershell -ExecutionPolicy Bypass -File .\install.ps1` for this one run.

**Linux.** Download the tarball, extract it, and run:

```sh
tar xzf yashy-<version>-x86_64-unknown-linux-gnu.tar.gz
cd yashy-<version>-x86_64-unknown-linux-gnu
./install.sh
```

Or use the published installer:

```sh
curl -fsSL https://github.com/Yash-K-Jagani/Yashy/releases/latest/download/install.sh | sh
```

The installers verify `SHA256SUMS`, install into a prefix, add it to `PATH`, and
run `yashyc doctor`. Use `--prefix` / `-Prefix` for a different location,
`--no-path` / `-NoPath` to manage `PATH` yourself, and `--uninstall` /
`-Uninstall` to remove the install.

**macOS.** Download the zip for your Mac (`aarch64` for Apple silicon, `x86_64`
for Intel), unpack it, and run `./install.sh`. The archive is not signed or
notarised, so Gatekeeper quarantines it: allow it under **System Settings,
Privacy & Security, Open Anyway**, or run
`xattr -dr com.apple.quarantine yashy-<version>-<target>` on the unpacked
directory.

## 3. Check it

```text
yashyc doctor
yashyc doctor --json
```

`doctor` exits non-zero if `clang` cannot run or the standard library is
missing. Its final `next:` line is the fix. The JSON form has
`schema_version: 1` and the same facts for scripts and agents.

## 4. Create and run a project

```text
yashyc init wordcount
cd wordcount
yashyc run main.ya
```

```text
Hello, Yashy!
```

`yashyc run` compiles and runs in one step. `yashyc build main.ya -o wordcount --release`
writes a native binary; `--release` defaults to `-O3`, and an explicit `-O`
wins.

## 5. Test it

```text
yashyc test
```

Every `.ya` file under `tests/` is one test program. A test passes when it exits
0 and fails when it panics or exits non-zero. There are no test attributes and
no test macros; a test is an ordinary program with a `main`.

## Next

- [Your first CLI](tutorial/12-first-cli.md): a two-module stdin filter, tests,
  and a release build.
- [The language tutorial](tutorial/00-intro.md): twenty chapters, every example
  compiled and run by the test suite.
- [`examples/`](../examples): `hello`, `wordcount`, and `json-report`, each a
  complete project.
- [`AGENTS.md`](../AGENTS.md): the repository guide for coding agents.
- [`llms.txt`](../llms.txt): canonical links for machine readers.
