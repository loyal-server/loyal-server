//! The loaded app as part of the V8 snapshot, so that a fresh runtime does not
//! load it again.
//!
//! The lock-down and the app's top-level code run once, when the snapshot is
//! built. V8 and `deno_core` both do work of their own when they start from it,
//! and by then app code has run. So `start` must not trust anything app code
//! could have changed, and must remove whatever V8 put back.

use std::rc::Rc;

use deno_core::{JsRuntime, JsRuntimeForSnapshot, RuntimeOptions, scope, v8};

use super::{ALLOWED_GLOBALS, Engine, Error, Logs, NoImports, host_extension};

/// Where the values Rust needs wait between building and starting.
const HELD: &str = "held by the host";
/// `deno_core` looks for this global when it starts from a snapshot.
const DENO: &str = "Deno";
const LATE_FEATURES: &str = include_str!("js/late_features.js");

fn get(runtime: &mut JsRuntime, name: &str) -> Result<v8::Global<v8::Value>, Error> {
    scope!(scope, runtime);
    let key = v8::String::new(scope, name).unwrap();
    let global = scope.get_current_context().global(scope);
    let value = global.get(scope, key.into()).ok_or("unreadable global")?;
    Ok(v8::Global::new(scope, value))
}

/// Creates the property itself, so no setter written by the app is called.
fn put(runtime: &mut JsRuntime, name: &str, value: &v8::Global<v8::Value>) -> Result<(), Error> {
    scope!(scope, runtime);
    let key = v8::String::new(scope, name).unwrap();
    let global = scope.get_current_context().global(scope);
    let value = v8::Local::new(scope, value);
    match global.create_data_property(scope, key.into(), value) {
        Some(true) => Ok(()),
        _ => Err("app code must not freeze the global object".into()),
    }
}

/// The global object's own names.
fn names(runtime: &mut JsRuntime) -> Result<Vec<String>, Error> {
    scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let options = v8::GetPropertyNamesArgsBuilder::new()
        .mode(v8::KeyCollectionMode::OwnOnly)
        .property_filter(v8::PropertyFilter::ALL_PROPERTIES | v8::PropertyFilter::SKIP_SYMBOLS)
        .key_conversion(v8::KeyConversionMode::ConvertToString)
        .build();
    let keys = global
        .get_own_property_names(scope, options)
        .ok_or("unreadable global object")?;
    Ok((0..keys.length())
        .filter_map(|i| Some(keys.get_index(scope, i)?.to_rust_string_lossy(scope)))
        .collect())
}

/// Calls one of the functions from `late_features.js`.
fn call(runtime: &mut JsRuntime, function: &v8::Global<v8::Value>) -> Result<(), Error> {
    scope!(scope, runtime);
    let function = v8::Local::new(scope, function).try_cast::<v8::Function>()?;
    let this = v8::undefined(scope).into();
    let problem = function.call(scope, this, &[]).ok_or("startup failed")?;
    match problem.to_rust_string_lossy(scope) {
        problem if problem.is_empty() => Ok(()),
        problem => Err(problem.into()),
    }
}

/// The elements of an array that app code has never held.
fn items<const N: usize>(
    runtime: &mut JsRuntime,
    array: &v8::Global<v8::Value>,
) -> Result<[v8::Global<v8::Value>; N], Error> {
    scope!(scope, runtime);
    let array = v8::Local::new(scope, array).try_cast::<v8::Array>()?;
    let mut items = Vec::new();
    for i in 0..N as u32 {
        let item = array.get_index(scope, i).ok_or("incomplete snapshot")?;
        items.push(v8::Global::new(scope, item));
    }
    items.try_into().map_err(|_| "incomplete snapshot".into())
}

async fn prepare(runtime: &mut JsRuntime, bundle: String) -> Result<(), Error> {
    runtime.op_state().borrow_mut().put(Logs::default());
    let deno = get(runtime, DENO)?;
    let source = format!("{}({ALLOWED_GLOBALS})", LATE_FEATURES.trim_end());
    let late = runtime.execute_script("host:late_features", source)?;
    let [set_aside, put_back] = items(runtime, &late)?;

    let (invoke, endpoint) = super::lock_down_and_load(runtime, bundle).await?;

    call(runtime, &set_aside)?;
    let held = {
        scope!(scope, runtime);
        let held = [
            v8::Local::new(scope, invoke).into(),
            v8::Local::new(scope, endpoint),
            v8::Local::new(scope, put_back),
        ];
        let held = v8::Array::new_with_elements(scope, &held);
        v8::Global::new(scope, v8::Local::<v8::Value>::from(held))
    };
    put(runtime, HELD, &held)?;
    put(runtime, DENO, &deno)
}

/// Runs the app's top-level code. Like `build_snapshot`, this needs a process of
/// its own, and one that can be stopped if the app never finishes loading.
pub fn build_app_snapshot(bundle: String) -> Result<Box<[u8]>, Error> {
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _guard = tokio.enter();
    // Otherwise `deno_core` starts V8 with a fixed random seed here, and
    // `Math.random()` in top-level code would give the same values in every build.
    JsRuntime::init_platform(None);
    let mut runtime = JsRuntimeForSnapshot::try_new(RuntimeOptions {
        module_loader: Some(Rc::new(NoImports)),
        extensions: vec![host_extension()],
        ..Default::default()
    })?;
    if let Err(error) = tokio.block_on(prepare(&mut runtime, bundle)) {
        // V8 aborts the process if this is dropped without making a snapshot.
        std::mem::forget(runtime);
        return Err(error);
    }
    Ok(runtime.snapshot())
}

impl Engine {
    /// Starts a fresh runtime in which the app is already loaded. The snapshot
    /// must come from `build_app_snapshot` in this same program.
    pub fn start_app(
        snapshot: &'static [u8],
        create_params: Option<v8::CreateParams>,
        prepare: impl FnOnce(&mut JsRuntime),
    ) -> Result<Self, Error> {
        let mut runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(NoImports)),
            extensions: vec![host_extension()],
            startup_snapshot: Some(snapshot),
            create_params,
            ..Default::default()
        });
        prepare(&mut runtime);
        let logs = Logs::default();
        runtime.op_state().borrow_mut().put(logs.clone());

        let held = get(&mut runtime, HELD)?;
        let [invoke, endpoint, put_back] = items(&mut runtime, &held)?;
        let invoke = {
            scope!(scope, &mut runtime);
            let context = scope.get_current_context();
            context.set_allow_generation_from_strings(false);
            let invoke = v8::Local::new(scope, invoke).try_cast::<v8::Function>()?;
            v8::Global::new(scope, invoke)
        };
        // What we left there, and what V8 added. The app's own come back after.
        let allowed: Vec<String> = serde_json::from_str(ALLOWED_GLOBALS)?;
        let mut extra = names(&mut runtime)?;
        extra.retain(|name| !allowed.contains(name));
        for name in extra {
            scope!(scope, &mut runtime);
            let key = v8::String::new(scope, &name).unwrap();
            let global = scope.get_current_context().global(scope);
            if global.delete(scope, key.into()) != Some(true) {
                return Err(format!("cannot remove the global \"{name}\"").into());
            }
        }
        call(&mut runtime, &put_back)?;
        Ok(Self {
            runtime,
            invoke,
            endpoint,
            logs,
        })
    }
}
