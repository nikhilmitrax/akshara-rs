use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use akshara::{TargetLang, diff_root, emit_models, infer_shape_from_values, load_registry, parse_shape_expression, render_shape_module, validate_root};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;

#[derive(Debug, Parser)]
#[command(
    name = "akshara",
    version,
    about = "Define JSON shapes with a DSL, validate data, and run shape-aware diffs"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Validate a JSON document against a root shape.
    Validate {
        #[arg(long)]
        schema: PathBuf,
        #[arg(long)]
        shape: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// Diff two JSON documents using shape-aware semantics.
    Diff {
        #[arg(long)]
        schema: PathBuf,
        #[arg(long)]
        shape: String,
        #[arg(long)]
        left: PathBuf,
        #[arg(long)]
        right: PathBuf,
    },
    /// Emit Rust or Python model types from a root shape.
    Emit {
        #[arg(long)]
        schema: PathBuf,
        #[arg(long)]
        shape: String,
        #[arg(long, value_enum)]
        lang: EmitLang,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Generate a strict schema from sample JSON values.
    Generate {
        #[arg(long)]
        input: PathBuf,
        #[arg(long, default_value = "Root")]
        name: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum EmitLang {
    Rust,
    Python,
}

impl EmitLang {
    fn into_target(self) -> TargetLang {
        match self {
            Self::Rust => TargetLang::Rust,
            Self::Python => TargetLang::Python,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();

    match cli.command {
        Command::Validate {
            schema,
            shape,
            input,
        } => {
            let registry = load_registry(&schema)?;
            let root_shape = parse_shape_expression(&shape)
                .with_context(|| format!("failed to parse root shape expression '{shape}'"))?;
            let data = read_json_file(&input)?;
            let issues = validate_root(&registry, &root_shape, &data)?;
            if issues.is_empty() {
                println!("VALID");
                Ok(ExitCode::SUCCESS)
            } else {
                println!("INVALID ({} issues)", issues.len());
                for issue in &issues {
                    println!("- {}: {}", issue.path, issue.message);
                }
                Ok(ExitCode::from(1))
            }
        }
        Command::Diff {
            schema,
            shape,
            left,
            right,
        } => {
            let registry = load_registry(&schema)?;
            let root_shape = parse_shape_expression(&shape)
                .with_context(|| format!("failed to parse root shape expression '{shape}'"))?;
            let left_value = read_json_file(&left)?;
            let right_value = read_json_file(&right)?;
            let diffs = diff_root(&registry, &root_shape, &left_value, &right_value)?;
            if diffs.is_empty() {
                println!("NO_DIFF");
                Ok(ExitCode::SUCCESS)
            } else {
                println!("DIFF ({} differences)", diffs.len());
                for diff in &diffs {
                    println!("- {}: {}", diff.path, diff.message);
                }
                Ok(ExitCode::from(1))
            }
        }
        Command::Emit {
            schema,
            shape,
            lang,
            output,
        } => {
            let registry = load_registry(&schema)?;
            let root_shape = parse_shape_expression(&shape)
                .with_context(|| format!("failed to parse root shape expression '{shape}'"))?;
            let generated = emit_models(&registry, &root_shape, lang.into_target())?;

            if let Some(output_path) = output {
                fs::write(&output_path, generated).with_context(|| {
                    format!("failed to write output file {}", output_path.display())
                })?;
            } else {
                println!("{generated}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Generate {
            input,
            name,
            output,
        } => {
            let data = read_json_file(&input)?;
            let samples = match data {
                Value::Array(values) => values,
                other => vec![other],
            };
            let inferred = infer_shape_from_values(&samples);
            let generated = render_shape_module(&name, &inferred);

            if let Some(output_path) = output {
                fs::write(&output_path, generated).with_context(|| {
                    format!("failed to write output file {}", output_path.display())
                })?;
            } else {
                println!("{generated}");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn read_json_file(path: &PathBuf) -> Result<Value> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read JSON file {}", path.display()))?;
    let value = serde_json::from_str(&content)
        .with_context(|| format!("failed to parse JSON file {}", path.display()))?;
    Ok(value)
}
