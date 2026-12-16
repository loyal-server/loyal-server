//! Loading an app and saving the result.
//!
//! V8 and `deno_core` both do work of their own when they start from a snapshot,
//! and by then app code has run. So starting must not trust anything app code
//! could have changed, and must remove whatever V8 put back.

use std::rc::Rc;

use deno_core::{
    JsRuntime, JsRuntimeForSnapshot, ModuleSpecifier, PollEventLoopOptions, RuntimeOptions, scope,
    v8,
};

use crate::host::{self, NoImports, SharedLogs};
use crate::{APP_URL, AppError};

pub(crate) const ALLOWED_GLOBALS: &str = include_str!("js/allowed_globals.json");
const SETUP: &str = include_str!("js/setup.js");

/// Where the values Rust needs wait between building and starting.
pub(crate) const HELD: &str = "held by the host";
/// `deno_core` looks for this global when it starts from a snapshot.
pub(crate) const DENO: &str = "Deno";

type Value = v8::Global<v8::Value>;

pub struct Loaded {
    /// What the app's config and endpoints declare, as JSON. App code ran before
    /// this was made, so check it like any other input.
    pub description: String,
    pub snapshot: Box<[u8]>,
}

pub(crate) fn get(runtime: &mut JsRuntime, name: &str) -> Result<Value, AppError> {
    scope!(scope, runtime);
    let key = v8::String::new(scope, name).expect("is short");
    let global = scope.get_current_context().global(scope);
    let value = global.get(scope, key.into()).ok_or("unreadable global")?;
    Ok(v8::Global::new(scope, value))
}

/// Creates the property itself, so no setter written by the app is called.
fn put(runtime: &mut JsRuntime, name: &str, value: &Value) -> Result<(), AppError> {
    scope!(scope, runtime);
    let key = v8::String::new(scope, name).expect("is short");
    let global = scope.get_current_context().global(scope);
    let value = v8::Local::new(scope, value);
    match global.create_data_property(scope, key.into(), value) {
        Some(true) => Ok(()),
        _ => Err("app code must not freeze globalThis".into()),
    }
}

/// Calls one of the functions from `setup.js`, which all return text.
pub(crate) fn call(
    runtime: &mut JsRuntime,
    function: &Value,
    argument: Option<&Value>,
) -> Result<String, AppError> {
    scope!(scope, runtime);
    v8::tc_scope!(let scope, scope);
    let function = v8::Local::new(scope, function)
        .try_cast::<v8::Function>()
        .map_err(|_| "incomplete snapshot")?;
    let this = v8::undefined(scope).into();
    let arguments: Vec<_> = argument
        .iter()
        .map(|value| v8::Local::new(scope, *value))
        .collect();
    match function.call(scope, this, &arguments) {
        Some(text) => Ok(text.to_rust_string_lossy(scope)),
        None => {
            let error = scope.exception().ok_or("the app was stopped")?;
            let error = deno_core::error::JsError::from_v8_exception(scope, error);
            Err((&*error).into())
        }
    }
}

/// The elements of an array that app code has never held.
pub(crate) fn items<const N: usize>(
    runtime: &mut JsRuntime,
    array: &Value,
) -> Result<[Value; N], AppError> {
    scope!(scope, runtime);
    let incomplete = "incomplete snapshot";
    let array = v8::Local::new(scope, array)
        .try_cast::<v8::Array>()
        .map_err(|_| incomplete)?;
    let mut items = Vec::new();
    for i in 0..N as u32 {
        let item = array.get_index(scope, i).ok_or(incomplete)?;
        items.push(v8::Global::new(scope, item));
    }
    items.try_into().map_err(|_| incomplete.into())
}

async fn load(runtime: &mut JsRuntime, code: String) -> Result<String, AppError> {
    runtime.op_state().borrow_mut().put(SharedLogs::default());
    let deno = get(runtime, DENO)?;
    let setup = format!("{}({ALLOWED_GLOBALS})", SETUP.trim_end());
    let setup = runtime
        .execute_script("host:setup", setup)
        .map_err(|error| AppError::from(&*error))?;
    let [describe, set_aside, put_back, invoke] = items(runtime, &setup)?;
    {
        scope!(scope, runtime);
        // Also blocks `new Function` and the async and generator constructors.
        let context = scope.get_current_context();
        context.set_allow_generation_from_strings(false);
    }

    let specifier = ModuleSpecifier::parse(APP_URL).expect("is a valid URL");
    let id = runtime
        .load_main_es_module_from_code(&specifier, code)
        .await?;
    let evaluated = runtime.mod_evaluate(id);
    runtime
        .run_event_loop(PollEventLoopOptions::default())
        .await?;
    evaluated.await?;
    let namespace = runtime.get_module_namespace(id)?;
    let app = {
        scope!(scope, runtime);
        let key = v8::String::new(scope, "default").expect("is short");
        let namespace = v8::Local::new(scope, namespace);
        let app = namespace.get(scope, key.into());
        v8::Global::new(scope, app.ok_or("the bundle has no default export")?)
    };
    let description = call(runtime, &describe, Some(&app))?;

    let problem = call(runtime, &set_aside, None)?;
    if !problem.is_empty() {
        return Err(problem.as_str().into());
    }
    let held = {
        scope!(scope, runtime);
        let held = [app, put_back, invoke].map(|value| v8::Local::new(scope, value));
        let held = v8::Array::new_with_elements(scope, &held);
        v8::Global::new(scope, v8::Local::<v8::Value>::from(held))
    };
    put(runtime, HELD, &held)?;
    put(runtime, DENO, &deno)?;
    Ok(description)
}

/// Runs the app's top-level code and saves the result. Needs a process of its
/// own, and one that can be killed if the app never finishes loading.
pub fn make_snapshot(code: String) -> Result<Loaded, AppError> {
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| AppError::new(&error.to_string(), None))?;
    let _guard = tokio.enter();
    // Otherwise `deno_core` starts V8 with a fixed random seed here, and
    // `Math.random()` in top-level code would give the same values every time.
    JsRuntime::init_platform(None);
    let mut runtime = JsRuntimeForSnapshot::try_new(RuntimeOptions {
        module_loader: Some(Rc::new(NoImports)),
        extensions: vec![host::extension()],
        ..Default::default()
    })?;
    match tokio.block_on(load(&mut runtime, code)) {
        Ok(description) => Ok(Loaded {
            description,
            snapshot: runtime.snapshot(),
        }),
        Err(error) => {
            // V8 aborts if this is dropped without making a snapshot.
            std::mem::forget(runtime);
            Err(error)
        }
    }
}
