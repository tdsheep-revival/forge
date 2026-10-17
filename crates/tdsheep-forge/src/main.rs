//! The `tdsheep-forge` binary: run the command line, then exit with its code.

fn main() {
    std::process::exit(tdsheep_forge::cli::run(std::env::args()));
}
