//! Shared bounded interpreter for plugin modules without host capabilities.

use wasmi::{
    Config, EnforcedLimits, Engine, Instance, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc, WasmParams, WasmResults,
};

pub(super) const MAX_MODULE_BYTES: usize = 512 * 1024;
pub(super) const MAX_TRANSFER_BYTES: usize = 1024 * 1024;
const MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const FUEL: u64 = 20_000_000;

pub(super) type Transform = TypedFunc<(i32, i32, i32), i32>;

pub(super) struct Buffer {
    pointer: i32,
    offset: usize,
    length: i32,
    capacity: i32,
}

pub(super) struct Guest {
    store: Store<StoreLimits>,
    instance: Instance,
    memory: Memory,
    allocate: TypedFunc<i32, i32>,
}

impl Guest {
    pub(super) fn load(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_MODULE_BYTES || !bytes.starts_with(b"\0asm") {
            return Err("invalid WebAssembly plugin module");
        }
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .allow_start_fn(false)
            .enforced_limits(EnforcedLimits::strict());
        let engine = Engine::new(&config);
        let module =
            Module::new(&engine, bytes).map_err(|_| "invalid WebAssembly plugin module")?;
        if module.imports().next().is_some() {
            return Err("WebAssembly plugins cannot import host capabilities");
        }
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .instances(1)
            .tables(1)
            .table_elements(4096)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        store
            .set_fuel(FUEL)
            .map_err(|_| "could not bound WebAssembly plugin execution")?;
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .map_err(|_| "could not instantiate the bounded WebAssembly plugin")?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("missing WebAssembly plugin memory")?;
        let allocate = instance
            .get_typed_func(&store, "galaris_allocate")
            .map_err(|_| "missing or invalid galaris_allocate export")?;
        Ok(Self {
            store,
            instance,
            memory,
            allocate,
        })
    }

    pub(super) fn function<P: WasmParams, R: WasmResults>(
        &self,
        name: &str,
    ) -> Result<TypedFunc<P, R>, &'static str> {
        self.instance
            .get_typed_func(&self.store, name)
            .map_err(|_| "missing or invalid WebAssembly plugin export")
    }

    pub(super) fn input(
        &mut self,
        input: &[u8],
        output_capacity: usize,
    ) -> Result<Buffer, &'static str> {
        let capacity = input.len().max(output_capacity);
        if capacity > MAX_TRANSFER_BYTES {
            return Err("WebAssembly plugin transfer exceeds its limits");
        }
        let pointer = self
            .allocate
            .call(&mut self.store, capacity as i32)
            .map_err(|_| "WebAssembly plugin allocation failed")?;
        let offset =
            usize::try_from(pointer).map_err(|_| "WebAssembly plugin refused the buffer")?;
        if offset
            .checked_add(capacity)
            .is_none_or(|end| end > self.memory.data(&self.store).len())
        {
            return Err("WebAssembly plugin buffer is outside its memory");
        }
        let buffer = Buffer {
            pointer,
            offset,
            length: input.len() as i32,
            capacity: capacity as i32,
        };
        self.write(&buffer, input)?;
        Ok(buffer)
    }

    pub(super) fn write(&mut self, buffer: &Buffer, input: &[u8]) -> Result<(), &'static str> {
        self.memory
            .write(&mut self.store, buffer.offset, input)
            .map_err(|_| "could not copy WebAssembly plugin input")
    }

    pub(super) fn validate(
        &mut self,
        validator: &TypedFunc<(i32, i32), i32>,
        input: &Buffer,
    ) -> Result<(), &'static str> {
        let result = validator
            .call(&mut self.store, (input.pointer, input.length))
            .map_err(
                |_| "WebAssembly document validation trapped or exhausted its execution budget",
            )?;
        if result != 0 {
            return Err("WebAssembly document codec rejected its input");
        }
        Ok(())
    }

    pub(super) fn text(
        &mut self,
        transform: &Transform,
        input: &Buffer,
        max_output: usize,
    ) -> Result<String, &'static str> {
        let length = transform
            .call(
                &mut self.store,
                (input.pointer, input.length, input.capacity),
            )
            .map_err(|_| "WebAssembly transform trapped or exhausted its execution budget")?;
        let length =
            usize::try_from(length).map_err(|_| "WebAssembly transform rejected its input")?;
        if length > max_output {
            return Err("WebAssembly plugin output exceeds the declared size");
        }
        let mut bytes = vec![0; length];
        self.memory
            .read(&self.store, input.offset, &mut bytes)
            .map_err(|_| "could not read WebAssembly plugin output")?;
        String::from_utf8(bytes).map_err(|_| "WebAssembly plugin output must be UTF-8")
    }
}
