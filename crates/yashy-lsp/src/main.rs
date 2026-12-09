//! `yashy-lsp`: the language server over stdio.
//!
//! `--dap` switches the same binary to the Debug Adapter Protocol
//! (`yashy_lsp::debug`), so an editor points its debugger at the one
//! executable it already knows.

use std::io;

fn main() -> io::Result<()> {
    let mut dap = false;
    for argument in std::env::args().skip(1) {
        if argument == "--version" {
            println!("yashy-lsp {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if argument == "--dap" {
            dap = true;
        }
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    if dap {
        return yashy_lsp::debug::serve(stdin.lock(), &mut lock);
    }
    yashy_lsp::serve(stdin.lock(), &mut lock)
}
