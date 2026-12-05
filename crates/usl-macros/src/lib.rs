use std::path::PathBuf;
use std::sync::Arc;

use proc_macro::TokenStream;
use usl_core::schema::Schema;
use usl_core::value::{DefaultResolver, SystemStdlib};

/// Compile-time code generator that reads a `.schema.usl` file and emits
/// strongly typed Rust structs (`#[derive(Debug, Clone, serde::Deserialize)]`)
/// directly into your module—no hand-written `Deserialize` structs required!
///
/// # Example
/// ```ignore
/// usl::include_schema!("examples/service.schema.usl");
///
/// let cfg: ServiceConfig = usl::Loader::new().load_file("examples/service.usl")?;
/// ```
#[proc_macro]
pub fn include_schema(input: TokenStream) -> TokenStream {
    let raw = input.to_string();
    let trimmed = raw.trim();
    let rel_path = match trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(s) => s,
        None => {
            return compile_error("usl::include_schema! expects a string literal path, e.g. `usl::include_schema!(\"service.schema.usl\")`");
        }
    };

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let full_path = manifest_dir.join(rel_path);
    let path_str = full_path.display().to_string();

    let schema = match Schema::load(
        &path_str,
        full_path.parent(),
        Arc::new(SystemStdlib),
        Arc::new(DefaultResolver::offline()),
    ) {
        Ok(s) => s,
        Err(e) => return compile_error(&format!("failed to load USL schema `{}`: {}", rel_path, e)),
    };

    // Embed `include_bytes!` so Cargo/rustc automatically rebuilds when the schema file changes.
    let mut generated = format!(
        "const _: &[u8] = include_bytes!({:?});\n",
        path_str
    );
    generated.push_str(&schema.generate_rust_types());

    match generated.parse::<TokenStream>() {
        Ok(ts) => ts,
        Err(e) => compile_error(&format!("internal codegen error for schema `{}`: {}", rel_path, e)),
    }
}

fn compile_error(msg: &str) -> TokenStream {
    format!("compile_error!({:?});", msg)
        .parse()
        .expect("valid compile_error! macro")
}
