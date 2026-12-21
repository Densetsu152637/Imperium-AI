//! `lookup-packs`: builds the reference lookup packs and checks their lock file.
//!
//! ```text
//! lookup-packs pin <file>...
//! lookup-packs check-lock [<lock>]
//! lookup-packs list <lock> [--pack <name>]...
//! lookup-packs build <pack> --lock <lock> --input-dir <dir> --out <dir> --builder-commit <sha>
//! lookup-packs probe <pack.db> <query>
//! lookup-packs changes <pack>
//! ```

use std::path::Path;
use std::process::ExitCode;

use imperium_lookup_packs::lock::Lock;
use imperium_lookup_packs::{Error, Result, artifact, build, changes, probe};

const USAGE: &str = "usage:
  lookup-packs pin <file>...                 print the SHA-256 and size of each file
  lookup-packs check-lock [<lock>]           validate packs/lookup.lock
  lookup-packs list <lock> [--pack <name>]   print each upstream artifact: pack, file, URL, size
  lookup-packs build <pack> --lock <lock> --input-dir <dir> --out <dir> --builder-commit <sha>
  lookup-packs probe <pack.db> <query>       print the passage ids a query returns
  lookup-packs changes <pack>                print what a share-alike pack changes from its upstream";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> Error {
    Error::new(USAGE)
}

/// The value after the first `name` flag.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).map(String::as_str)
}

/// The values after every `name` flag.
fn flags<'a>(args: &'a [String], name: &str) -> Vec<&'a str> {
    args.windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
        .collect()
}

fn need<'a>(args: &'a [String], name: &str) -> Result<&'a str> {
    flag(args, name).ok_or_else(|| Error::new(format!("{name} is required\n{USAGE}")))
}

fn run(args: &[String]) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        return Err(usage());
    };
    match command.as_str() {
        "pin" => {
            if rest.is_empty() {
                return Err(usage());
            }
            for file in rest {
                let (sha256, size) = artifact::pin(Path::new(file))?;
                println!("{sha256}  {size}  {file}");
            }
            Ok(())
        }
        "check-lock" => {
            let path = rest.first().map_or("packs/lookup.lock", String::as_str);
            let lock = Lock::load(Path::new(path))?;
            println!("{path}: {} pack(s) ok", lock.pack.len());
            Ok(())
        }
        "list" => {
            let path = rest.first().ok_or_else(usage)?;
            let lock = Lock::load(Path::new(path))?;
            let wanted = flags(rest, "--pack");
            for name in &wanted {
                if lock.pack(name).is_none() {
                    return Err(Error::new(format!("the lock has no pack {name:?}")));
                }
            }
            for pack in &lock.pack {
                if !wanted.is_empty() && !wanted.contains(&pack.name.as_str()) {
                    continue;
                }
                for upstream in &pack.upstream {
                    println!(
                        "{}\t{}\t{}\t{}",
                        pack.name, upstream.name, upstream.url, upstream.size
                    );
                }
            }
            Ok(())
        }
        "build" => {
            let name = rest.first().ok_or_else(usage)?;
            let lock = Lock::load(Path::new(need(rest, "--lock")?))?;
            let entry = lock
                .pack(name)
                .ok_or_else(|| Error::new(format!("the lock has no pack {name:?}")))?;
            let built = build(
                entry,
                Path::new(need(rest, "--input-dir")?),
                Path::new(need(rest, "--out")?),
                need(rest, "--builder-commit")?,
            )?;
            println!(
                "{}",
                serde_json::json!({
                    "pack": built.name,
                    "version": built.version,
                    "path": built.path,
                    "sha256": built.sha256,
                    "bytes": built.bytes,
                    "rows": built.rows,
                    "licence_file": built.licence_path,
                    "licence_sha256": built.licence_sha256,
                })
            );
            Ok(())
        }
        "probe" => {
            let (pack, query) = match rest {
                [pack, query] => (pack, query),
                _ => return Err(usage()),
            };
            let result = probe(Path::new(pack), query)?;
            for passage in &result.passages {
                println!("{}", passage.id);
            }
            Ok(())
        }
        "changes" => {
            let name = rest.first().ok_or_else(usage)?;
            let text = changes(name).ok_or_else(|| {
                Error::new(format!("the pack {name:?} is not a share-alike pack"))
            })?;
            println!("{text}");
            Ok(())
        }
        _ => Err(usage()),
    }
}
