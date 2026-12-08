//! The unit launcher the escape suite starts its Linux units through: the same entry point as
//! `imperium-limit` (`imperium-limits`' launcher form and the standalone form).

fn main() {
    let code = imperium_limits::cli::run(std::env::args_os().skip(1).collect(), &[]);
    std::process::exit(code);
}
