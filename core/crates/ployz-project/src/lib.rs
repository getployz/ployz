//! Evaluate a project's `ployz.ts` into the TemplateSpec JSON it declares, offline and
//! the same on every machine: an embedded QuickJS with no network, no clock, no random
//! numbers and no files but the project's own TypeScript.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use oxc_allocator::Allocator;
use oxc_ast::ast::{Argument, CallExpression};
use oxc_ast_visit::{Visit, walk};
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Module, Runtime};
use serde_json::Value;
use sha2::{Digest, Sha256};

const DSL: &str = include_str!("../dsl/ployz.ts");
const DSL_NAME: &str = "ployz";
const CPU: Duration = Duration::from_secs(2);
const HEAP: usize = 64 * 1024 * 1024;
const STACK: usize = 1024 * 1024;
const MAX_MODULES: usize = 256;
const MAX_SOURCE: usize = 4 * 1024 * 1024;

/// The DSL's source, for editors: it imports its types from `./template-spec.d.ts`.
pub const DSL_SOURCE: &str = DSL;

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("Can't read {path}.")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}:{line}: {message}")]
    Syntax {
        path: PathBuf,
        line: u32,
        message: String,
    },
    #[error("ployz.ts can import only \"ployz\" and files in this repository, not {0}.")]
    Import(String),
    #[error("{0}")]
    Thrown(String),
    #[error("ployz.ts ran longer than {} seconds.", CPU.as_secs())]
    TooLong,
    #[error("ployz.ts and its imports are over {MAX_MODULES} files or 4 MB.")]
    TooLarge,
    #[error("ployz.ts must `export default project(...)`.")]
    NoProject,
}

/// The project's modules, read once: what is evaluated is what is digested.
#[derive(Clone, Debug)]
pub struct Modules {
    root: PathBuf,
    entry: PathBuf,
    sources: BTreeMap<PathBuf, String>,
    uses: BTreeSet<String>,
}

impl Modules {
    /// `file` and every module it imports, inside `root`.
    pub fn read(root: &Path, file: &Path) -> Result<Self, EvalError> {
        let root = normalize(root);
        let real_root = std::fs::canonicalize(&root).map_err(|source| EvalError::Read {
            path: root.clone(),
            source,
        })?;
        let entry = absolute(&root, file)?;
        let mut sources = BTreeMap::new();
        let mut uses = BTreeSet::new();
        let mut total = 0_usize;
        let mut queue = vec![entry.clone()];
        while let Some(path) = queue.pop() {
            if sources.contains_key(&path) {
                continue;
            }
            let source = read_inside(&real_root, &root, &path)?;
            total = total.saturating_add(source.len());
            if sources.len() >= MAX_MODULES || total > MAX_SOURCE {
                return Err(EvalError::TooLarge);
            }
            let parsed = scan(&path, &source)?;
            for specifier in parsed.imports {
                if specifier != DSL_NAME {
                    queue.push(resolve(&root, &path, &specifier)?);
                }
            }
            uses.extend(parsed.uses);
            sources.insert(path, source);
        }
        Ok(Self {
            root,
            entry,
            sources,
            uses,
        })
    }

    /// `source` as `file` inside `root`, before it is written there.
    pub fn unwritten(root: &Path, file: &Path, source: String) -> Result<Self, EvalError> {
        let root = normalize(root);
        let entry = absolute(&root, file)?;
        if source.len() > MAX_SOURCE {
            return Err(EvalError::TooLarge);
        }
        let parsed = scan(&entry, &source)?;
        if let Some(import) = parsed.imports.into_iter().find(|import| import != DSL_NAME) {
            return Err(EvalError::Import(import));
        }
        Ok(Self {
            root,
            sources: BTreeMap::from([(entry.clone(), source)]),
            entry,
            uses: parsed.uses,
        })
    }

    /// Every `use("…")` the modules make, for the caller to fetch first.
    #[must_use]
    pub fn uses(&self) -> BTreeSet<String> {
        self.uses.clone()
    }

    /// SHA-256 over each module's path in the repository and its text.
    #[must_use]
    pub fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for (path, source) in &self.sources {
            let relative = path.strip_prefix(&self.root).unwrap_or(path);
            for part in [relative.display().to_string().as_bytes(), source.as_bytes()] {
                hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
                hash.update(part);
            }
        }
        hex::encode(hash.finalize())
    }
}

#[derive(Clone, Debug)]
pub struct Evaluation<'a> {
    pub modules: &'a Modules,
    pub env: Value,
    /// Each `use("id@version")` the file makes, as fetched TemplateSpec JSON.
    pub catalog: BTreeMap<String, Value>,
}

struct Scanned {
    imports: Vec<String>,
    uses: BTreeSet<String>,
}

#[derive(Default)]
struct UseCalls(BTreeSet<String>);

impl<'a> Visit<'a> for UseCalls {
    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if call.callee.without_parentheses().is_specific_id("use")
            && let Some(Argument::StringLiteral(id)) = call.arguments.first()
        {
            self.0.insert(id.value.as_str().to_owned());
        }
        walk::walk_call_expression(self, call);
    }
}

fn scan(path: &Path, source: &str) -> Result<Scanned, EvalError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type(path)).parse();
    if let Some(error) = parsed.diagnostics.first() {
        return Err(syntax(path, source, error));
    }
    let mut uses = UseCalls::default();
    uses.visit_program(&parsed.program);
    Ok(Scanned {
        imports: parsed
            .module_record
            .requested_modules
            .keys()
            .map(|specifier| specifier.as_str().to_owned())
            .collect(),
        uses: uses.0,
    })
}

fn source_type(path: &Path) -> SourceType {
    if path
        .extension()
        .is_some_and(|ext| ext == "js" || ext == "mjs")
    {
        SourceType::mjs()
    } else {
        SourceType::ts()
    }
}

fn syntax(path: &Path, source: &str, error: &oxc_diagnostics::OxcDiagnostic) -> EvalError {
    let offset = error
        .labels
        .as_ref()
        .first()
        .map_or(0, |label| label.offset());
    let line = source
        .get(..usize::try_from(offset).unwrap_or(usize::MAX))
        .map_or(0, |before| before.matches('\n').count());
    EvalError::Syntax {
        path: path.to_owned(),
        line: u32::try_from(line).unwrap_or(u32::MAX).saturating_add(1),
        message: error.message.to_string(),
    }
}

fn read_inside(real_root: &Path, root: &Path, path: &Path) -> Result<String, EvalError> {
    let unreadable = |source| EvalError::Read {
        path: path.to_owned(),
        source,
    };
    let real = std::fs::canonicalize(path).map_err(unreadable)?;
    if !real.starts_with(real_root) {
        let shown = path.strip_prefix(root).unwrap_or(path);
        return Err(EvalError::Import(shown.display().to_string()));
    }
    let metadata = std::fs::metadata(&real).map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(unreadable(std::io::Error::from(
            std::io::ErrorKind::InvalidInput,
        )));
    }
    if metadata.len() > u64::try_from(MAX_SOURCE).unwrap_or(u64::MAX) {
        return Err(EvalError::TooLarge);
    }
    std::fs::read_to_string(&real).map_err(unreadable)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => out.push(component),
        }
    }
    out
}

fn absolute(root: &Path, file: &Path) -> Result<PathBuf, EvalError> {
    let path = normalize(&root.join(file));
    if path.starts_with(root) {
        Ok(path)
    } else {
        Err(EvalError::Import(file.display().to_string()))
    }
}

fn resolve(root: &Path, base: &Path, specifier: &str) -> Result<PathBuf, EvalError> {
    if Path::new(specifier).is_absolute() {
        return absolute(root, Path::new(specifier));
    }
    if !specifier.starts_with("./") && !specifier.starts_with("../") {
        return Err(EvalError::Import(specifier.to_owned()));
    }
    let dir = base.parent().unwrap_or(root);
    let path = absolute(root, &dir.join(specifier))?;
    if path.extension().is_none() {
        return Ok(path.with_extension("ts"));
    }
    Ok(path)
}

struct Stripped {
    js: String,
    source_lines: Vec<u32>,
}

fn strip(path: &Path, source: &str) -> Result<Stripped, EvalError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type(path)).parse();
    if let Some(error) = parsed.diagnostics.first() {
        return Err(syntax(path, source, error));
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    let transformed = Transformer::new(&allocator, path, &TransformOptions::default())
        .build_with_scoping(scoping, &mut program);
    if let Some(error) = transformed.diagnostics.first() {
        return Err(EvalError::Syntax {
            path: path.to_owned(),
            line: 0,
            message: error.message.to_string(),
        });
    }
    let generated = Codegen::new()
        .with_options(CodegenOptions {
            source_map_path: Some(path.to_owned()),
            ..CodegenOptions::default()
        })
        .build(&program);
    let mut lines = Vec::new();
    if let Some(map) = generated.map {
        for token in map.get_tokens() {
            let at = usize::try_from(token.get_dst_line()).unwrap_or(usize::MAX);
            if lines.len() <= at {
                lines.resize(at.saturating_add(1), None);
            }
            if let Some(slot) = lines.get_mut(at)
                && slot.is_none()
            {
                *slot = Some(token.get_src_line().saturating_add(1));
            }
        }
    }
    let mut last = 0;
    let source_lines = lines
        .into_iter()
        .map(|line| {
            last = line.unwrap_or(last);
            last
        })
        .collect();
    Ok(Stripped {
        js: generated.code,
        source_lines,
    })
}

type Lines = Rc<RefCell<BTreeMap<String, Vec<u32>>>>;

struct Project {
    modules: Rc<Modules>,
    lines: Lines,
}

impl Resolver for Project {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name == DSL_NAME {
            return Ok(DSL_NAME.to_owned());
        }
        let base = Path::new(base);
        let base = if base.is_absolute() {
            base.to_owned()
        } else {
            self.modules.entry.clone()
        };
        resolve(&self.modules.root, &base, name)
            .map(|path| path.display().to_string())
            .map_err(|error| rquickjs::Exception::throw_message(ctx, &error.to_string()))
    }
}

impl Loader for Project {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, rquickjs::module::Declared>> {
        let (path, source) = if name == DSL_NAME {
            (PathBuf::from("ployz.ts"), DSL.to_owned())
        } else {
            let path = PathBuf::from(name);
            let Some(source) = self.modules.sources.get(&path) else {
                return Err(rquickjs::Exception::throw_message(
                    ctx,
                    &EvalError::Import(name.to_owned()).to_string(),
                ));
            };
            (path, source.clone())
        };
        let stripped = strip(&path, &source)
            .map_err(|error| rquickjs::Exception::throw_message(ctx, &error.to_string()))?;
        self.lines
            .borrow_mut()
            .insert(name.to_owned(), stripped.source_lines);
        Module::declare(ctx.clone(), name, stripped.js)
    }
}

fn user_frames(stack: &str, lines: &BTreeMap<String, Vec<u32>>) -> String {
    stack
        .lines()
        .filter_map(|frame| {
            let at = frame.trim().strip_prefix("at ")?;
            let place = at
                .rsplit_once('(')
                .map_or(at, |(_, place)| place)
                .trim_end_matches(')');
            let mut parts = place.split(':');
            let module = parts.next()?;
            let line = parts.next()?.parse::<usize>().ok()?;
            let mapped = lines.get(module)?.get(line.checked_sub(1)?)?;
            Some(format!("  at {module}:{mapped}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The TemplateSpec JSON `ployz.ts`'s default export declares.
pub fn evaluate(evaluation: &Evaluation<'_>) -> Result<Value, EvalError> {
    let modules = Rc::new(evaluation.modules.clone());
    let entry = modules.entry.clone();
    let runtime = Runtime::new().map_err(|error| EvalError::Thrown(error.to_string()))?;
    runtime.set_memory_limit(HEAP);
    runtime.set_max_stack_size(STACK);
    let started = Instant::now();
    let over = Rc::new(RefCell::new(false));
    let flagged = Rc::clone(&over);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let out = started.elapsed() > CPU;
        if out {
            *flagged.borrow_mut() = true;
        }
        out
    })));
    let lines: Lines = Rc::default();
    let project = Project {
        modules: Rc::clone(&modules),
        lines: Rc::clone(&lines),
    };
    let loader = Project {
        modules,
        lines: Rc::clone(&lines),
    };
    runtime.set_loader(project, loader);
    let context = Context::full(&runtime).map_err(|error| EvalError::Thrown(error.to_string()))?;
    let given = serde_json::json!({ "env": evaluation.env, "catalog": evaluation.catalog });
    let prelude = format!(
        "globalThis.__ployz = {given};\ndelete Math.random;\nglobalThis.Date = undefined;\n"
    );
    let main = format!(
        "import * as file from {entry};\n\
         globalThis.__ployz_spec = file.default === undefined ? undefined : JSON.stringify(file.default);\n",
        entry = serde_json::Value::String(entry.display().to_string()),
    );
    context.with(|ctx| {
        let fail = |error: CaughtError<'_>| {
            if *over.borrow() {
                return EvalError::TooLong;
            }
            match error {
                CaughtError::Exception(exception) => {
                    let message = exception.message().unwrap_or_default();
                    let stack = exception
                        .stack()
                        .map(|stack| user_frames(&stack, &lines.borrow()))
                        .unwrap_or_default();
                    EvalError::Thrown(if stack.is_empty() {
                        message
                    } else {
                        format!("{message}\n{stack}")
                    })
                }
                CaughtError::Value(value) => EvalError::Thrown(format!("{value:?}")),
                CaughtError::Error(error) => EvalError::Thrown(error.to_string()),
            }
        };
        ctx.eval::<(), _>(prelude).catch(&ctx).map_err(fail)?;
        Module::evaluate(ctx.clone(), "<input>", main)
            .and_then(|promise| promise.finish::<()>())
            .catch(&ctx)
            .map_err(fail)?;
        let spec: Option<String> = ctx
            .globals()
            .get("__ployz_spec")
            .catch(&ctx)
            .map_err(fail)?;
        let spec = spec.ok_or(EvalError::NoProject)?;
        serde_json::from_str(&spec).map_err(|error| EvalError::Thrown(error.to_string()))
    })
}
