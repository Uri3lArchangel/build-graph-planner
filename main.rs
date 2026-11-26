use build_graph_planner::{Changes, Graph, Reason};
use std::{
    ffi::OsString,
    fs,
    io::{self, BufWriter, Write},
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str =
    "Usage: build-graph-planner MANIFEST (full | changed) [--target NAME]... [--] [PATH...]";

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let manifest = args.next().ok_or(USAGE)?;
    if manifest == "--help" {
        println!("{USAGE}");
        return Ok(());
    }
    let manifest = PathBuf::from(manifest);
    let incremental = match args.next().as_deref().and_then(|v| v.to_str()) {
        Some("full") => false,
        Some("changed") => true,
        _ => return Err(USAGE.into()),
    };
    let mut paths = Vec::new();
    let mut goals = Vec::new();
    let mut positional_only = false;
    fn utf8(raw: OsString) -> Result<String, String> {
        raw.into_string()
            .map_err(|_| "targets and change paths must be UTF-8".into())
    }
    while let Some(raw) = args.next() {
        let arg = utf8(raw)?;
        if !positional_only && arg == "--target" {
            goals.push(utf8(args.next().ok_or("--target needs a name")?)?);
        } else if !positional_only && arg == "--" {
            positional_only = true;
        } else if !positional_only && arg.starts_with('-') {
            return Err(format!(
                "unknown flag {arg:?}; use -- before paths beginning with '-'"
            ));
        } else if incremental {
            paths.push(arg);
        } else {
            return Err("change paths are only accepted in changed mode".into());
        }
    }
    let source =
        fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let graph = Graph::parse(&source).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let changes = if incremental {
        Changes::Changed(&paths)
    } else {
        Changes::Full
    };
    let plan = graph.plan(changes, &goals).map_err(|e| e.to_string())?;
    for path in plan.unmatched_inputs {
        eprintln!("untracked input: {path}");
    }
    let out = io::stdout();
    let mut out = BufWriter::new(out.lock());
    let mut write_plan = || -> io::Result<()> {
        for (i, wave) in plan.waves.iter().enumerate() {
            for step in wave {
                match &step.reason {
                    None => writeln!(out, "{}\t{}", i + 1, step.target)?,
                    Some(Reason::Input(path)) => {
                        writeln!(out, "{}\t{}\tinput:{path}", i + 1, step.target)?
                    }
                    Some(Reason::Dependency(dep)) => {
                        writeln!(out, "{}\t{}\tdependency:{dep}", i + 1, step.target)?
                    }
                }
            }
        }
        out.flush()
    };
    match write_plan() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("cannot write plan: {e}")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}
