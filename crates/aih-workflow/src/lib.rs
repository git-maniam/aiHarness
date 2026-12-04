use serde::{Deserialize, Serialize};
use thiserror::Error;
use wasmtime::{Config, Engine, Instance, Module, Store, Trap};

#[derive(Debug, Error)]
pub enum WorkflowError {
    #[error("failed to initialize wasm engine: {0}")]
    EngineInit(String),
    #[error("failed to compile wasm module: {0}")]
    Compile(String),
    #[error("failed to instantiate wasm module: {0}")]
    Instantiation(String),
    #[error("missing exported function: {0}")]
    MissingExport(String),
    #[error("wasm execution trapped: out of fuel")]
    FuelExhausted,
    #[error("wasm execution failed: {0}")]
    Execution(String),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WasmExecutionResult<T> {
    pub value: T,
    pub fuel_consumed: u64,
    pub fuel_remaining: u64,
}

/// Fuel-metered WebAssembly sandbox powered by Wasmtime.
#[derive(Clone)]
pub struct WasmSandbox {
    engine: Engine,
    default_fuel: u64,
}

impl WasmSandbox {
    pub const DEFAULT_FUEL: u64 = 1_000_000;

    /// Create a new sandbox with fuel metering enabled and [`Self::DEFAULT_FUEL`].
    pub fn new() -> Result<Self, WorkflowError> {
        Self::with_fuel(Self::DEFAULT_FUEL)
    }

    /// Create a new sandbox with fuel metering enabled and a custom default fuel budget.
    pub fn with_fuel(default_fuel: u64) -> Result<Self, WorkflowError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|e| WorkflowError::EngineInit(e.to_string()))?;
        Ok(Self {
            engine,
            default_fuel,
        })
    }

    /// Compile WAT text or WASM binary bytes and execute an `(i32, i32) -> i32` export.
    pub fn run_i32_binary(
        &self,
        wat_or_wasm: &[u8],
        export_name: &str,
        lhs: i32,
        rhs: i32,
    ) -> Result<WasmExecutionResult<i32>, WorkflowError> {
        self.run_i32_binary_with_fuel(wat_or_wasm, export_name, lhs, rhs, self.default_fuel)
    }

    /// Compile WAT text or WASM binary bytes and execute an `(i32, i32) -> i32` export
    /// with an explicit fuel limit.
    pub fn run_i32_binary_with_fuel(
        &self,
        wat_or_wasm: &[u8],
        export_name: &str,
        lhs: i32,
        rhs: i32,
        fuel_limit: u64,
    ) -> Result<WasmExecutionResult<i32>, WorkflowError> {
        let module =
            Module::new(&self.engine, wat_or_wasm).map_err(|e| WorkflowError::Compile(e.to_string()))?;

        let mut store = Store::new(&self.engine, ());
        store
            .set_fuel(fuel_limit)
            .map_err(|e| WorkflowError::Execution(e.to_string()))?;

        let instance = Instance::new(&mut store, &module, &[])
            .map_err(|e| WorkflowError::Instantiation(e.to_string()))?;

        let func = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, export_name)
            .map_err(|_| WorkflowError::MissingExport(export_name.to_string()))?;

        let value = func.call(&mut store, (lhs, rhs)).map_err(|err| {
            if err.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
                WorkflowError::FuelExhausted
            } else {
                WorkflowError::Execution(err.to_string())
            }
        })?;

        let fuel_remaining = store.get_fuel().unwrap_or(0);
        let fuel_consumed = fuel_limit.saturating_sub(fuel_remaining);

        Ok(WasmExecutionResult {
            value,
            fuel_consumed,
            fuel_remaining,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_inline_wat_add_with_fuel_metering() {
        let sandbox = WasmSandbox::new().expect("sandbox init");
        let wat = br#"(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))"#;

        let result = sandbox.run_i32_binary(wat, "add", 19, 23).expect("add should succeed");
        assert_eq!(result.value, 42);
        assert!(result.fuel_consumed > 0);
        assert_eq!(
            result.fuel_consumed + result.fuel_remaining,
            WasmSandbox::DEFAULT_FUEL
        );
    }

    #[test]
    fn traps_when_fuel_is_exhausted() {
        let sandbox = WasmSandbox::with_fuel(50).expect("sandbox init");
        let wat = br#"
            (module
                (func (export "spin") (param i32 i32) (result i32)
                    (loop $l
                        br $l
                    )
                    i32.const 0
                )
            )
        "#;

        let err = sandbox
            .run_i32_binary(wat, "spin", 0, 0)
            .expect_err("infinite loop must exhaust fuel");
        assert!(matches!(err, WorkflowError::FuelExhausted));
    }

    #[test]
    fn reports_missing_export() {
        let sandbox = WasmSandbox::new().expect("sandbox init");
        let wat = br#"(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))"#;

        let err = sandbox
            .run_i32_binary(wat, "missing", 1, 2)
            .expect_err("missing export should fail");
        assert!(matches!(err, WorkflowError::MissingExport(name) if name == "missing"));
    }
}
