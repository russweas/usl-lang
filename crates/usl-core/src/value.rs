use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use parking_lot::Mutex;

use crate::ast::Expr;
use crate::span::{Diagnostic, ErrorKind, Result};

/// Runtime value in USL (supports lazy thunks, nominal newtypes, functions, records, and lists).
#[derive(Clone)]
pub enum Value {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    List(Vec<Value>),
    /// Insertion/key-ordered record
    Record(BTreeMap<String, Value>),
    /// Nominal newtype wrapper, e.g. `Port(8080)`, `Hostname("...")`, `Path("./Cargo.lock")`
    Newtype {
        name: String,
        inner: Box<Value>,
    },
    /// Nominal struct value: `StructName { a = 1, b = "x" }`
    Struct {
        name: String,
        fields: BTreeMap<String, Value>,
    },
    /// Nominal enum variant value: `EnumName::Variant` or `EnumName::Variant(payload)`
    EnumVariant {
        enum_name: String,
        variant: String,
        payload: Option<Box<Value>>,
    },
    /// User-defined closure (supports partial application & compilation to Nix lambdas)
    Closure {
        params: Vec<ClosureParam>,
        bound: Vec<Value>,
        body: Arc<Expr>,
        env: Env,
        /// Captured free-variable values resolved during evaluation for target-language emission (e.g. Nix)
        captures: BTreeMap<String, Value>,
    },
    /// Built-in / host-provided function
    Builtin {
        name: String,
        arity: usize,
        bound: Vec<Value>,
        func: BuiltinFn,
    },
    /// Memoized lazy thunk (call-by-need, Nix-style)
    Thunk(Arc<Mutex<ThunkState>>),
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosureParam {
    Ident(String),
    Record(Vec<String>),
}

impl fmt::Display for ClosureParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClosureParam::Ident(n) => write!(f, "{}", n),
            ClosureParam::Record(fs) => write!(f, "{{ {} }}", fs.join(", ")),
        }
    }
}
pub type BuiltinFn = Arc<dyn Fn(&[Value]) -> Result<Value> + Send + Sync>;

#[derive(Clone)]
pub enum ThunkState {
    Unevaluated { expr: Arc<Expr>, env: Env },
    Evaluating,
    Evaluated(Value),
}

/// Lexical environment supporting recursive lazy bindings via shared cell.
#[derive(Clone, Default)]
pub struct Env {
    scopes: Vec<Arc<Mutex<BTreeMap<String, Value>>>>,
}

impl Env {
    pub fn new() -> Self {
        Self {
            scopes: vec![Arc::new(Mutex::new(BTreeMap::new()))],
        }
    }

    pub fn push_scope(&self) -> Self {
        let mut scopes = self.scopes.clone();
        scopes.push(Arc::new(Mutex::new(BTreeMap::new())));
        Self { scopes }
    }

    pub fn define(&self, name: impl Into<String>, value: Value) {
        if let Some(last) = self.scopes.last() {
            last.lock().insert(name.into(), value);
        }
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.lock().get(name) {
                return Some(v.clone());
            }
        }
        None
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(n) => write!(f, "Int({})", n),
            Value::Float(x) => write!(f, "Float({})", x),
            Value::Str(s) => write!(f, "Str({:?})", s),
            Value::Bool(b) => write!(f, "Bool({})", b),
            Value::Null => write!(f, "Null"),
            Value::List(xs) => f.debug_list().entries(xs).finish(),
            Value::Record(m) => f.debug_map().entries(m).finish(),
            Value::Newtype { name, inner } => write!(f, "{}({:?})", name, inner),
            Value::Struct { name, fields } => {
                write!(f, "{} ", name)?;
                f.debug_map().entries(fields).finish()
            }
            Value::EnumVariant {
                enum_name,
                variant,
                payload,
            } => match payload {
                Some(p) => write!(f, "{}::{}({:?})", enum_name, variant, p),
                None => write!(f, "{}::{}", enum_name, variant),
            },
            Value::Closure { params, .. } => {
                let ps: Vec<String> = params.iter().map(|p| p.to_string()).collect();
                write!(f, "<fn({})>", ps.join(", "))
            }
            Value::Builtin { name, .. } => write!(f, "<builtin {}>", name),
            Value::Thunk(_) => write!(f, "<thunk>"),
        }
    }
}

impl Value {
    pub fn type_name(&self) -> String {
        match self {
            Value::Int(_) => "Int".into(),
            Value::Float(_) => "Float".into(),
            Value::Str(_) => "String".into(),
            Value::Bool(_) => "Bool".into(),
            Value::Null => "Null".into(),
            Value::List(_) => "List".into(),
            Value::Record(_) => "Record".into(),
            Value::Newtype { name, .. } => name.clone(),
            Value::Struct { name, .. } => name.clone(),
            Value::EnumVariant { enum_name, .. } => enum_name.clone(),
            Value::Closure { .. } | Value::Builtin { .. } => "Fn".into(),
            Value::Thunk(_) => "Thunk".into(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_record(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Record(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(xs) => Some(xs),
            _ => None,
        }
    }
}

/// Trait-based host capability provider for USL's standard library.
/// Language SDKs and tests can implement this trait to inject custom env vars
/// or sandboxed environments while keeping USL files portable.
pub trait StdlibProvider: Send + Sync {
    fn env_get(&self, key: &str) -> Option<String>;

    fn env_require(&self, key: &str) -> Result<String> {
        self.env_get(key).ok_or_else(|| {
            Diagnostic::new(
                ErrorKind::Eval,
                format!("required environment variable `{}` is not set", key),
                None,
            )
        })
    }

    fn sys_hostname(&self) -> String {
        if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
            let trimmed = h.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if let Ok(out) = Command::new("hostname").output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
        std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into())
    }

    fn sys_os(&self) -> String {
        std::env::consts::OS.to_string()
    }

    fn sys_arch(&self) -> String {
        std::env::consts::ARCH.to_string()
    }

    fn sys_user(&self) -> String {
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "unknown".into())
    }

    fn sys_cwd(&self) -> String {
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".into())
    }
}

/// Default host stdlib reading directly from the OS environment and system metadata.
#[derive(Debug, Default, Clone)]
pub struct SystemStdlib;

impl StdlibProvider for SystemStdlib {
    fn env_get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

/// Deterministic in-memory stdlib for tests, sandboxes, and embedded SDKs.
#[derive(Debug, Default, Clone)]
pub struct MemoryStdlib {
    pub env: BTreeMap<String, String>,
    pub hostname: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub user: Option<String>,
    pub cwd: Option<String>,
}

impl MemoryStdlib {
    pub fn with_var(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.insert(key.into(), val.into());
        self
    }

    pub fn with_hostname(mut self, hostname: impl Into<String>) -> Self {
        self.hostname = Some(hostname.into());
        self
    }

    pub fn with_os(mut self, os: impl Into<String>) -> Self {
        self.os = Some(os.into());
        self
    }

    pub fn with_arch(mut self, arch: impl Into<String>) -> Self {
        self.arch = Some(arch.into());
        self
    }

    pub fn with_user(mut self, user: impl Into<String>) -> Self {
        self.user = Some(user.into());
        self
    }

    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }
}

impl StdlibProvider for MemoryStdlib {
    fn env_get(&self, key: &str) -> Option<String> {
        self.env.get(key).cloned()
    }

    fn sys_hostname(&self) -> String {
        self.hostname.clone().unwrap_or_else(|| "test-host".into())
    }

    fn sys_os(&self) -> String {
        self.os
            .clone()
            .unwrap_or_else(|| std::env::consts::OS.into())
    }

    fn sys_arch(&self) -> String {
        self.arch
            .clone()
            .unwrap_or_else(|| std::env::consts::ARCH.into())
    }

    fn sys_user(&self) -> String {
        self.user.clone().unwrap_or_else(|| "test-user".into())
    }

    fn sys_cwd(&self) -> String {
        self.cwd.clone().unwrap_or_else(|| "/workspace".into())
    }
}

/// Resolved source file returned by an `ImportResolver`.
#[derive(Debug, Clone)]
pub struct ResolvedSource {
    pub id: String,
    pub content: String,
    pub base_dir: Option<PathBuf>,
}

/// Trait-based import resolver supporting filesystem paths, HTTPS URLs, and Git repos.
pub trait ImportResolver: Send + Sync {
    fn resolve(&self, specifier: &str, base_dir: Option<&Path>) -> Result<ResolvedSource>;
}

/// Default resolver supporting:
/// - local filesystem paths (`./foo.usl`, `../bar.usl`, `/abs/path.usl`)
/// - HTTP/HTTPS URLs (`https://...` via `curl`)
/// - Git repositories (`git+https://host/repo.git#path/to/file.usl` or `git+...#ref:path`)
#[derive(Debug, Default, Clone)]
pub struct DefaultResolver {
    pub allow_network: bool,
}

impl DefaultResolver {
    pub fn new() -> Self {
        Self {
            allow_network: true,
        }
    }

    pub fn offline() -> Self {
        Self {
            allow_network: false,
        }
    }
}

impl ImportResolver for DefaultResolver {
    fn resolve(&self, specifier: &str, base_dir: Option<&Path>) -> Result<ResolvedSource> {
        if specifier.starts_with("git+") {
            if !self.allow_network {
                return Err(Diagnostic::new(
                    ErrorKind::Import,
                    format!("network imports disabled; cannot resolve `{}`", specifier),
                    None,
                ));
            }
            return resolve_git_import(specifier);
        }
        if specifier.starts_with("http://") || specifier.starts_with("https://") {
            if !self.allow_network {
                return Err(Diagnostic::new(
                    ErrorKind::Import,
                    format!("network imports disabled; cannot resolve `{}`", specifier),
                    None,
                ));
            }
            return resolve_url_import(specifier);
        }

        // Filesystem path
        let path = Path::new(specifier);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else if let Some(base) = base_dir {
            base.join(path)
        } else {
            path.to_path_buf()
        };
        let content = std::fs::read_to_string(&full).map_err(|e| {
            Diagnostic::new(
                ErrorKind::Import,
                format!("failed to read `{}`: {}", full.display(), e),
                None,
            )
        })?;
        let parent = full.parent().map(|p| p.to_path_buf());
        Ok(ResolvedSource {
            id: full.display().to_string(),
            content,
            base_dir: parent,
        })
    }
}

fn resolve_url_import(url: &str) -> Result<ResolvedSource> {
    let output = Command::new("curl")
        .args(["-fsSL", url])
        .output()
        .map_err(|e| {
            Diagnostic::new(
                ErrorKind::Import,
                format!("failed to invoke curl for `{}`: {}", url, e),
                None,
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Diagnostic::new(
            ErrorKind::Import,
            format!("failed to fetch `{}`: {}", url, stderr.trim()),
            None,
        ));
    }
    let content = String::from_utf8(output.stdout).map_err(|e| {
        Diagnostic::new(
            ErrorKind::Import,
            format!("invalid UTF-8 from `{}`: {}", url, e),
            None,
        )
    })?;
    Ok(ResolvedSource {
        id: url.to_string(),
        content,
        base_dir: None,
    })
}

fn resolve_git_import(specifier: &str) -> Result<ResolvedSource> {
    // Format: git+<repo_url>#<file_path> or git+<repo_url>@<ref>#<file_path>
    let rest = specifier.strip_prefix("git+").unwrap();
    let (repo_and_ref, file_path) = rest.split_once('#').ok_or_else(|| {
        Diagnostic::new(
            ErrorKind::Import,
            format!(
                "git import `{}` must specify a file fragment `#path/to/file.usl`",
                specifier
            ),
            None,
        )
    })?;
    let (repo_url, git_ref) = match repo_and_ref.rsplit_once('@') {
        Some((r, rf)) if !rf.contains('/') => (r, Some(rf)),
        _ => (repo_and_ref, None),
    };

    // Cache directory under system temp dir keyed by deterministic hash
    let cache_key = simple_hash(repo_and_ref);
    let cache_dir = std::env::temp_dir()
        .join("usl-git-cache")
        .join(format!("{:016x}", cache_key));

    if !cache_dir.exists() {
        let _ = std::fs::create_dir_all(cache_dir.parent().unwrap());
        let mut cmd = Command::new("git");
        cmd.args(["clone", "--depth", "1"]);
        if let Some(rf) = git_ref {
            cmd.args(["--branch", rf]);
        }
        cmd.arg(repo_url).arg(&cache_dir);
        let output = cmd.output().map_err(|e| {
            Diagnostic::new(
                ErrorKind::Import,
                format!("failed to invoke git for `{}`: {}", specifier, e),
                None,
            )
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Diagnostic::new(
                ErrorKind::Import,
                format!("git clone failed for `{}`: {}", specifier, stderr.trim()),
                None,
            ));
        }
    }

    let target = cache_dir.join(file_path);
    let content = std::fs::read_to_string(&target).map_err(|e| {
        Diagnostic::new(
            ErrorKind::Import,
            format!(
                "failed to read `{}` from git repo `{}`: {}",
                file_path, repo_url, e
            ),
            None,
        )
    })?;
    Ok(ResolvedSource {
        id: specifier.to_string(),
        content,
        base_dir: target.parent().map(|p| p.to_path_buf()),
    })
}

fn simple_hash(s: &str) -> u64 {
    // FNV-1a 64-bit
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}
