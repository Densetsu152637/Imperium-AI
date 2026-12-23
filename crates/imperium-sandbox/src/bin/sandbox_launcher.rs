//! The unit launcher the escape suite starts its Linux units through: the same entry point as
//! `imperium-limit` (`imperium-limits`' launcher form and the standalone form).

fn main() {
    // The Windows backend's launcher comes back to this program too.
    #[cfg(windows)]
    {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        if let Some(code) = imperium_sandbox::run_if_launcher(&args) {
            std::process::exit(code);
        }
    }
    let code = imperium_limits::cli::run(std::env::args_os().skip(1).collect(), &[]);
    std::process::exit(code);
}
