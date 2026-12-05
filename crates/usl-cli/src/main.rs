use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use usl_core::emit::{EmitOptions, OutputFormat, emit};
use usl_core::schema::Schema;
use usl_core::value::{DefaultResolver, SystemStdlib};
use usl_core::Engine;

#[derive(Parser)]
#[command(
    name = "usl",
    version,
    about = "Universal Specification Language (USL) — pure functional, strongly typed, TOML-ergonomic specs"
)]
struct Cli {
    /// Disable network (HTTP/Git) imports
    #[arg(long, global = true)]
    offline: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Parse, typecheck, evaluate, and schema-validate a USL file
    Check {
        /// Path to the .usl file
        file: PathBuf,
    },
    /// Compile and emit a USL file to JSON, YAML, XML, or Nix
    Emit {
        /// Path to the .usl file
        file: PathBuf,
        /// Target output format
        #[arg(short, long, value_enum, default_value_t = FormatArg::Json)]
        format: FormatArg,
        /// Optional output file path (writes to stdout if omitted)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Root element name when emitting XML
        #[arg(long)]
        xml_root: Option<String>,
        /// Optional header comment when emitting Nix
        #[arg(long)]
        nix_header: Option<String>,
    },
    /// Generate strongly typed Rust structs directly from a .schema.usl file
    Codegen {
        /// Path to the .schema.usl file
        schema: PathBuf,
        /// Optional output .rs file path (writes to stdout if omitted)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum FormatArg {
    Json,
    Yaml,
    Xml,
    Nix,
    Toml,
    Caddy,
    Nginx,
    Puppet,
}

impl From<FormatArg> for OutputFormat {
    fn from(f: FormatArg) -> Self {
        match f {
            FormatArg::Json => OutputFormat::Json,
            FormatArg::Yaml => OutputFormat::Yaml,
            FormatArg::Xml => OutputFormat::Xml,
            FormatArg::Nix => OutputFormat::Nix,
            FormatArg::Toml => OutputFormat::Toml,
            FormatArg::Caddy => OutputFormat::Caddy,
            FormatArg::Nginx => OutputFormat::Nginx,
            FormatArg::Puppet => OutputFormat::Puppet,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let resolver = if cli.offline {
        DefaultResolver::offline()
    } else {
        DefaultResolver::new()
    };
    let engine = Engine::new(Arc::new(SystemStdlib), Arc::new(resolver.clone()));

    match cli.command {
        Commands::Check { file } => {
            let src = match std::fs::read_to_string(&file) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: failed to read `{}`: {}", file.display(), e);
                    return ExitCode::FAILURE;
                }
            };
            match engine.compile_str(&src, Some(&file.display().to_string()), file.parent()) {
                Ok(compiled) => {
                    if let Some(schema) = compiled.schema {
                        println!(
                            "ok: {} (typechecked, evaluated, verified against schema `{}`)",
                            file.display(),
                            schema.name
                        );
                    } else {
                        println!("ok: {} (typechecked, evaluated)", file.display());
                    }
                    ExitCode::SUCCESS
                }
                Err(diag) => {
                    eprintln!("{}", diag.render(Some(&src)));
                    ExitCode::FAILURE
                }
            }
        }
        Commands::Emit {
            file,
            format,
            output,
            xml_root,
            nix_header,
        } => {
            let src = match std::fs::read_to_string(&file) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: failed to read `{}`: {}", file.display(), e);
                    return ExitCode::FAILURE;
                }
            };
            let compiled =
                match engine.compile_str(&src, Some(&file.display().to_string()), file.parent()) {
                    Ok(c) => c,
                    Err(diag) => {
                        eprintln!("{}", diag.render(Some(&src)));
                        return ExitCode::FAILURE;
                    }
                };
            let opts = EmitOptions {
                xml_root,
                nix_header_comment: nix_header,
            };
            match emit(&compiled.output.value, format.into(), &opts) {
                Ok(rendered) => {
                    if let Some(out_path) = output {
                        if let Err(e) = std::fs::write(&out_path, rendered) {
                            eprintln!("error: failed to write `{}`: {}", out_path.display(), e);
                            return ExitCode::FAILURE;
                        }
                    } else {
                        print!("{}", rendered);
                    }
                    ExitCode::SUCCESS
                }
                Err(diag) => {
                    eprintln!("{}", diag.render(Some(&src)));
                    ExitCode::FAILURE
                }
            }
        }
        Commands::Codegen { schema, output } => {
            let path_str = schema.display().to_string();
            match Schema::load(
                &path_str,
                None,
                Arc::new(SystemStdlib),
                Arc::new(resolver),
            ) {
                Ok(loaded) => {
                    let rust_src = format!(
                        "// Generated by `usl codegen {}` — do not edit manually.\n\n{}",
                        schema.display(),
                        loaded.generate_rust_types()
                    );
                    if let Some(out_path) = output {
                        if let Err(e) = std::fs::write(&out_path, rust_src) {
                            eprintln!("error: failed to write `{}`: {}", out_path.display(), e);
                            return ExitCode::FAILURE;
                        }
                    } else {
                        print!("{}", rust_src);
                    }
                    ExitCode::SUCCESS
                }
                Err(diag) => {
                    let src = std::fs::read_to_string(&schema).ok();
                    eprintln!("{}", diag.render(src.as_deref()));
                    ExitCode::FAILURE
                }
            }
        }
    }
}
