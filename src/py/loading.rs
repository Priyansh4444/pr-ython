//! `importlib`: importing a module by its name, looking for one, and running a file as one.

use super::builtins::{Kw, expect_str, no_kw, owned_args};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{Frame, Frames, inside};
use super::objects::Obj;
use super::value::Value;
use std::rc::Rc;

/// The attributes of these objects.
pub const ATTRS: &[&str] = &["exec_module", "loader", "origin"];

const BOOTSTRAP: &str = "importlib/_bootstrap.py";
const EXTERNAL: &str = "importlib/_bootstrap_external.py";

/// The frames of a loader whose file is not there.
pub const NO_FILE: Frames = &[
    Frame::frozen(EXTERNAL, "exec_module", "code = self.get_code(module.__name__)"),
    Frame::frozen(EXTERNAL, "get_code", "source_bytes = self.get_data(source_path)").after("if source_bytes is None:"),
    Frame::frozen(EXTERNAL, "get_data", "with _io.open_code(str(path)) as file:"),
];

/// The frames of `import_module` for a module that is not there.
const NO_MODULE: Frames = &[
    Frame::call(
        "importlib/__init__.py",
        "import_module",
        "return _bootstrap._gcd_import(name[level:], package, level)",
        "_bootstrap._gcd_import(",
    ),
    Frame::frozen(BOOTSTRAP, "_gcd_import", "return _find_and_load(name, _gcd_import)"),
    Frame::frozen(BOOTSTRAP, "_find_and_load", "return _find_and_load_unlocked("),
    Frame::frozen(
        BOOTSTRAP,
        "_find_and_load_unlocked",
        "raise ModuleNotFoundError(f'{_ERR_MSG_PREFIX}{name!r}', name=name)",
    ),
];

/// What finding a module gives: a `ModuleSpec`.
#[derive(Debug)]
struct Spec {
    name: Value,
    /// Its file, if that is known.
    file: Option<Value>,
}

/// What runs a file as a module: a `SourceFileLoader`.
#[derive(Debug)]
struct Loader {
    name: Value,
    file: Value,
}

impl Extension for Spec {
    fn type_name(&self) -> &'static str {
        "ModuleSpec"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(match (name, &self.file) {
            ("name", _) => Some(self.name.clone()),
            ("origin", Some(file)) => Some(file.clone()),
            ("loader", Some(file)) => Some(wrap(Loader { name: self.name.clone(), file: file.clone() })),
            _ => return unsupported(format!("ModuleSpec.{name}")),
        })
    }
}

impl Extension for Loader {
    fn type_name(&self) -> &'static str {
        "SourceFileLoader"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(match name {
            "name" => Some(self.name.clone()),
            "path" => Some(self.file.clone()),
            "exec_module" => None,
            _ => return unsupported(format!("SourceFileLoader.{name}")),
        })
    }

    fn method(&self, interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        let [module] = owned_args(args, name)?;
        match (name, &module, &self.name) {
            ("exec_module", Value::Module(module), Value::Str(own)) if ***module == **own => {
                interp.run_file(own, expect_str(&self.file, "path")?)?;
                Ok(Value::None)
            }
            _ => unsupported(format!("SourceFileLoader.{name}()")),
        }
    }
}

/// A function of `importlib` or of one of its modules.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match name {
        "import_module" => {
            let [module] = owned_args(args, name)?;
            let module = expect_str(&module, name)?;
            interp.import(module).map_err(|error| match error {
                // Not for what goes wrong while it runs.
                Ex::Py(exc) if exc.traceback.borrow().is_empty() => inside(Ex::Py(exc), NO_MODULE),
                error => inside(error, &[]),
            })
        }
        "find_spec" => {
            let [module] = owned_args(args, name)?;
            let module = expect_str(&module, name)?;
            let found = match module.split_once('.') {
                None => interp.locate(module)?,
                Some((package, _)) if interp.locate(package)?.is_none() => {
                    let find = Frame::frozen(
                        "importlib/util.py",
                        "find_spec",
                        "parent = __import__(parent_name, fromlist=['__path__'])",
                    );
                    return Err(inside(super::imports::missing(package), Box::leak(Box::new([find]))));
                }
                Some(_) => return unsupported("find_spec() of a module in a package"),
            };
            Ok(found.map_or(Value::None, |found| {
                let file = found.file.and_then(|file| file.into_os_string().into_string().ok()).map(Value::string);
                wrap(Spec { name: Value::Str(module.clone()), file })
            }))
        }
        "SourceFileLoader" => {
            let [module, file] = owned_args(args, name)?;
            let file = super::fs::fspath(&file)?;
            interp.choose_file(expect_str(&module, name)?, &file)?;
            Ok(wrap(Loader { name: module, file: Value::string(file) }))
        }
        "spec_from_file_location" => {
            let [module, file] = owned_args(args, name)?;
            let file = super::fs::fspath(&file)?;
            let Some((_, ending)) = file.rsplit_once('.') else { return Ok(Value::None) };
            if ending != "py" {
                return unsupported("a module in a file of another type");
            }
            let file = std::path::absolute(&file).ok().filter(|_| !file.contains("./"));
            let file = file.and_then(|file| file.into_os_string().into_string().ok());
            let Some(file) = file else { return unsupported("the file of a module") };
            interp.choose_file(expect_str(&module, name)?, &file)?;
            Ok(wrap(Spec { name: module, file: Some(Value::string(file)) }))
        }
        "spec_from_loader" => {
            let [module, loader] = owned_args(args, name)?;
            match (&module, &loader) {
                (Value::Str(module), Value::Obj(object)) => match cast::<Loader>(object) {
                    Some(Loader { name: Value::Str(own), file }) if own == module => {
                        Ok(wrap(Spec { name: Value::Str(module.clone()), file: Some(file.clone()) }))
                    }
                    _ => unsupported("this loader of a module"),
                },
                _ => unsupported("this loader of a module"),
            }
        }
        "module_from_spec" => {
            let [spec] = owned_args(args, name)?;
            match &spec {
                Value::Obj(object) if let Some(Spec { name: Value::Str(name), file: Some(_) }) = cast(object) => {
                    Ok(Value::Module(Box::leak(Box::new(super::value::intern_type_name(name)))))
                }
                _ => unsupported("a module from this"),
            }
        }
        _ => unsupported(format!("importlib function {name}")),
    }
}
