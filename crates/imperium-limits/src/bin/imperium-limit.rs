//! `imperium-limit --memory 4G -- COMMAND ARGS...`: runs a command in a cap unit and returns its
//! exit code (the form the repository's check scripts use; `imperium-core limit` is the same).

fn main() {
    let code = imperium_limits::cli::run(std::env::args_os().skip(1).collect(), &[]);
    std::process::exit(code);
}
