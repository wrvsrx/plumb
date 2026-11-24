use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use plumb_edit::{apply_text_edits, FormatScope};

#[derive(Debug, Parser)]
#[command(name = "plumb fmt", about = "Format plumb documents")]
struct Args {
    #[arg(long)]
    check: bool,
    /// Explicitly migrate legacy hash ownership and table markers.
    #[arg(long)]
    migrate_sections: bool,
    /// Canonicalize section/table markers without changing existing ownership.
    #[arg(long, conflicts_with = "migrate_sections")]
    canonical_markers: bool,
    paths: Vec<PathBuf>,
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let args = match Args::try_parse_from(args) {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    match format_inputs(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("plumb fmt: {error}");
            ExitCode::FAILURE
        }
    }
}

fn format_inputs(args: Args) -> Result<bool, String> {
    if args.paths.is_empty() {
        let mut source = String::new();
        io::stdin()
            .read_to_string(&mut source)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
        let (source, edits) = format_source_edits(
            source,
            "stdin",
            args.migrate_sections,
            args.canonical_markers,
        )?;
        if args.check {
            return Ok(edits.is_empty());
        }
        let formatted = apply_text_edits(source, edits)
            .map_err(|_| "cannot apply edits to stdin".to_string())?;
        print!("{formatted}");
        return Ok(true);
    }

    let mut unchanged = true;
    for path in args.paths {
        let source = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let name = path.display().to_string();
        let (source, edits) =
            format_source_edits(source, &name, args.migrate_sections, args.canonical_markers)?;
        if edits.is_empty() {
            continue;
        }
        unchanged = false;
        if args.check {
            eprintln!("would reformat {}", path.display());
        } else {
            let formatted = apply_text_edits(source, edits)
                .map_err(|_| format!("cannot apply edits to {name}"))?;
            fs::write(&path, formatted)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }
    }
    Ok(!args.check || unchanged)
}

fn format_source_edits(
    source: String,
    name: &str,
    migrate: bool,
    canonical: bool,
) -> Result<(String, Vec<plumb_edit::TextEdit>), String> {
    let parsed = plumb_syntax::parse(source);
    if canonical {
        let edits = plumb_authoring::canonicalize_structure_markers(&parsed)
            .map_err(|_| format!("{name} has syntax errors"))?;
        return Ok((parsed.source, edits));
    }
    if migrate {
        let edits = plumb_authoring::migrate_hash_sections(&parsed)
            .map_err(|_| format!("{name} has syntax errors"))?;
        return Ok((parsed.source, edits));
    }
    let edits = plumb_edit::format(&parsed, FormatScope::Document)
        .map_err(|_| format!("{name} has syntax errors"))?;
    Ok((parsed.source, edits))
}
