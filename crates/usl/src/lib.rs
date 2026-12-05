pub mod de;

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
pub use usl_core::emit::{EmitOptions, OutputFormat};
pub use usl_core::schema::Schema;
pub use usl_core::span::{Diagnostic, ErrorKind};
pub use usl_core::value::{
    DefaultResolver, ImportResolver, MemoryStdlib, ResolvedSource, StdlibProvider, SystemStdlib,
};
pub use usl_core::{CompiledDocument, Engine};
pub use usl_macros::include_schema;

/// Untyped dynamically-deserialized USL value wrapper (used by `Any` fields in schema codegen).
#[derive(Debug, Clone)]
pub struct Value(pub usl_core::value::Value);

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        de::deserialize_any_value(deserializer).map(Value)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Diagnostic(#[from] Diagnostic),
    #[error("deserialization error: {0}")]
    Deserialize(#[from] de::DeError),
}

pub type Result<T> = std::result::Result<T, Error>;

/// High-level Rust SDK loader with pluggable `StdlibProvider` and `ImportResolver`.
pub struct Loader {
    stdlib: Arc<dyn StdlibProvider>,
    resolver: Arc<dyn ImportResolver>,
    require_schema: bool,
}

impl Default for Loader {
    fn default() -> Self {
        Self::new()
    }
}

impl Loader {
    pub fn new() -> Self {
        Self {
            stdlib: Arc::new(SystemStdlib),
            resolver: Arc::new(DefaultResolver::new()),
            require_schema: false,
        }
    }

    pub fn with_stdlib<S: StdlibProvider + 'static>(mut self, stdlib: S) -> Self {
        self.stdlib = Arc::new(stdlib);
        self
    }

    pub fn with_resolver<R: ImportResolver + 'static>(mut self, resolver: R) -> Self {
        self.resolver = Arc::new(resolver);
        self
    }

    /// Enforce that every loaded USL file declares a valid `@schema(...)`.
    pub fn require_schema(mut self, require: bool) -> Self {
        self.require_schema = require;
        self
    }

    pub fn engine(&self) -> Engine {
        Engine::new(self.stdlib.clone(), self.resolver.clone())
    }

    /// Compile, schema-check, and deserialize a USL file into a Rust type (typically
    /// generated via `usl::include_schema!("...schema.usl")` or `usl codegen`).
    pub fn load_file<T: for<'de> Deserialize<'de>>(&self, path: impl AsRef<Path>) -> Result<T> {
        let compiled = self.engine().compile_file(path.as_ref())?;
        self.finish_load(compiled)
    }

    /// Compile, schema-check, and deserialize USL source text into a Rust type.
    pub fn load_str<T: for<'de> Deserialize<'de>>(
        &self,
        src: &str,
        base_dir: Option<&Path>,
    ) -> Result<T> {
        let compiled = self.engine().compile_str(src, None, base_dir)?;
        self.finish_load(compiled)
    }

    fn finish_load<T: for<'de> Deserialize<'de>>(&self, compiled: CompiledDocument) -> Result<T> {
        if self.require_schema && compiled.schema.is_none() {
            return Err(Error::Diagnostic(Diagnostic::new(
                ErrorKind::Schema,
                "USL file does not declare `@schema(...)`, but schema validation is required",
                None,
            )));
        }
        Ok(de::from_value(compiled.output.value)?)
    }
}
