pub mod ast;
pub mod desugar;
pub mod emit;
pub mod eval;
pub mod lexer;
pub mod parser;
pub mod schema;
pub mod span;
pub mod types;
pub mod value;

use std::path::Path;
use std::sync::Arc;

use emit::{EmitOptions, OutputFormat};
use eval::{EvalOutput, Evaluator};
use parser::Parser;
use schema::Schema;
use span::Result;
use types::TypeChecker;
use value::{DefaultResolver, ImportResolver, StdlibProvider, SystemStdlib};

/// End-to-end compilation result for a USL document.
#[derive(Debug, Clone)]
pub struct CompiledDocument {
    pub output: EvalOutput,
    pub schema: Option<Schema>,
}

/// High-level compilation pipeline: parse → typecheck → lazy evaluate → schema validate.
pub struct Engine {
    pub stdlib: Arc<dyn StdlibProvider>,
    pub resolver: Arc<dyn ImportResolver>,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            stdlib: Arc::new(SystemStdlib),
            resolver: Arc::new(DefaultResolver::new()),
        }
    }
}

impl Engine {
    pub fn new(stdlib: Arc<dyn StdlibProvider>, resolver: Arc<dyn ImportResolver>) -> Self {
        Self { stdlib, resolver }
    }

    pub fn compile_str(
        &self,
        src: &str,
        file_name: Option<&str>,
        base_dir: Option<&Path>,
    ) -> Result<CompiledDocument> {
        let with_file = |d: span::Diagnostic| match file_name {
            Some(f) if d.file.is_none() => d.with_file(f),
            _ => d,
        };

        let parsed = Parser::parse_str(src).map_err(with_file)?;
        let doc = desugar::desugar_document(&parsed, Some(self.resolver.as_ref()), base_dir)
            .map_err(with_file)?;
        let mut tc = TypeChecker::new();
        tc.check_document_with_resolver(&doc, Some(self.resolver.as_ref()), base_dir)
            .map_err(with_file)?;
        let evaluator = Evaluator::new(
            self.stdlib.clone(),
            self.resolver.clone(),
            base_dir.map(|p| p.to_path_buf()),
        );
        let mut output = evaluator.eval_document(&doc).map_err(with_file)?;

        let schema = if let Some(schema_ref) = &output.schema_ref {
            let schema = Schema::load(
                schema_ref,
                base_dir,
                self.stdlib.clone(),
                self.resolver.clone(),
            )?;
            schema.apply_defaults(&mut output.value);
            schema.validate(&output.value).map_err(with_file)?;
            Some(schema)
        } else {
            None
        };

        Ok(CompiledDocument { output, schema })
    }

    pub fn compile_file(&self, path: &Path) -> Result<CompiledDocument> {
        let src = std::fs::read_to_string(path).map_err(|e| {
            span::Diagnostic::new(
                span::ErrorKind::Import,
                format!("failed to read `{}`: {}", path.display(), e),
                None,
            )
        })?;
        self.compile_str(&src, Some(&path.display().to_string()), path.parent())
    }

    pub fn emit_str(
        &self,
        src: &str,
        format: OutputFormat,
        opts: &EmitOptions,
        file_name: Option<&str>,
        base_dir: Option<&Path>,
    ) -> Result<String> {
        let compiled = self.compile_str(src, file_name, base_dir)?;
        emit::emit(&compiled.output.value, format, opts)
    }
}
