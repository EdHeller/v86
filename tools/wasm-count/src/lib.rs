// wasm-count: a copy of a WebAssembly module that counts the instructions it executes, per function.
// (src/main.rs: the command; built for wasm32, instrument_jit for tools/profile/child.mjs's generated modules)
//
// Every straight-line run of instructions (what lies between two control instructions: block, loop, if, else, end,
// br, br_if, br_table, return, the calls, unreachable, throw) adds its own length to its function's counter as it
// starts: `global.get c; i64.const n; i64.add; global.set c`, which leaves the operand stack as it was. A run is
// entered only at its start (a branch lands after an end or at a loop's start; a call returns to the next run), so
// the counters are exact: the number of the module's instructions executed, the same on every run and every machine
// for the same work. The counters are new mutable i64 globals after the module's own (no index changes), exported
// as `__count_<function index>`. The run's time grows (about 2x); the counts are what is compared.

use std::collections::HashMap;
use wasm_encoder::reencode::{utils, Error, Reencode};
use wasm_encoder::{ConstExpr, Instruction};
use wasmparser::{Name, Operator, Parser, Payload, TypeRef};

/// What is counted: the core (a counter per function, exported) or a generated (JIT) module (one counter for all of
/// them: an imported mutable i64 global, e.__jit_count, after the module's imported globals)
#[derive(PartialEq)]
enum Mode {
    Core,
    Jit,
}

struct Counter {
    mode: Mode,
    imported_globals: u32,
    imported_functions: u32,
    /// the index of the first counter global (after the imported and the module's own)
    first_counter: u32,
    defined_functions: u32,
    /// the function being encoded (index among the defined ones)
    next_function: u32,
}

fn ends_run(op: &Operator) -> bool {
    matches!(op, Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } | Operator::Else | Operator::End
        | Operator::Br { .. } | Operator::BrIf { .. } | Operator::BrTable { .. } | Operator::Return
        | Operator::Call { .. } | Operator::CallIndirect { .. } | Operator::CallRef { .. }
        | Operator::ReturnCall { .. } | Operator::ReturnCallIndirect { .. } | Operator::ReturnCallRef { .. }
        | Operator::Unreachable | Operator::Throw { .. } | Operator::ThrowRef | Operator::Rethrow { .. }
        | Operator::TryTable { .. } | Operator::Try { .. } | Operator::Catch { .. } | Operator::CatchAll
        | Operator::Delegate { .. } | Operator::BrOnNull { .. } | Operator::BrOnNonNull { .. }
        | Operator::BrOnCast { .. } | Operator::BrOnCastFail { .. })
}

impl Reencode for Counter {
    type Error = std::convert::Infallible;

    fn global_index(&mut self, global: u32) -> Result<u32, Error<Self::Error>> {
        // (a generated module: its own globals after the counter's import)
        Ok(if self.mode == Mode::Jit && global >= self.imported_globals { global + 1 } else { global })
    }

    fn parse_import_section(
        &mut self,
        imports: &mut wasm_encoder::ImportSection,
        section: wasmparser::ImportSectionReader<'_>,
    ) -> Result<(), Error<Self::Error>> {
        utils::parse_import_section(self, imports, section)?;
        if self.mode == Mode::Jit {
            imports.import("e", "__jit_count", wasm_encoder::GlobalType { val_type: wasm_encoder::ValType::I64, mutable: true, shared: false });
        }
        Ok(())
    }

    fn parse_global_section(
        &mut self,
        globals: &mut wasm_encoder::GlobalSection,
        section: wasmparser::GlobalSectionReader<'_>,
    ) -> Result<(), Error<Self::Error>> {
        utils::parse_global_section(self, globals, section)?;
        for _ in 0..if self.mode == Mode::Core { self.defined_functions } else { 0 } {
            globals.global(wasm_encoder::GlobalType { val_type: wasm_encoder::ValType::I64, mutable: true, shared: false },
                &ConstExpr::i64_const(0));
        }
        Ok(())
    }

    fn parse_export_section(
        &mut self,
        exports: &mut wasm_encoder::ExportSection,
        section: wasmparser::ExportSectionReader<'_>,
    ) -> Result<(), Error<Self::Error>> {
        utils::parse_export_section(self, exports, section)?;
        for i in 0..if self.mode == Mode::Core { self.defined_functions } else { 0 } {
            exports.export(&format!("__count_{}", self.imported_functions + i), wasm_encoder::ExportKind::Global,
                self.first_counter + i);
        }
        Ok(())
    }

    fn parse_function_body(
        &mut self,
        code: &mut wasm_encoder::CodeSection,
        func: wasmparser::FunctionBody<'_>,
    ) -> Result<(), Error<Self::Error>> {
        let counter = if self.mode == Mode::Core { self.first_counter + self.next_function } else { self.imported_globals };
        self.next_function += 1;
        let mut f = self.new_function_with_parsed_locals(&func)?;
        let mut ops = Vec::new();
        let mut reader = func.get_operators_reader()?;
        while !reader.eof() {
            ops.push(reader.read()?);
        }
        let mut start = 0;
        while start < ops.len() {
            let mut end = start;
            while end < ops.len() && !ends_run(&ops[end]) {
                end += 1;
            }
            let end = (end + 1).min(ops.len());
            f.instruction(&Instruction::GlobalGet(counter));
            f.instruction(&Instruction::I64Const((end - start) as i64));
            f.instruction(&Instruction::I64Add);
            f.instruction(&Instruction::GlobalSet(counter));
            for op in &ops[start..end] {
                f.instruction(&self.instruction(op.clone())?);
            }
            start = end;
        }
        code.function(&f);
        Ok(())
    }
}


struct Scan {
    imported_functions: u32,
    imported_globals: u32,
    own_globals: u32,
    has_globals: bool,
    defined_functions: u32,
    names: HashMap<u32, String>,
}

fn scan(input: &[u8]) -> Result<Scan, String> {
    let mut s = Scan { imported_functions: 0, imported_globals: 0, own_globals: 0, has_globals: false, defined_functions: 0, names: HashMap::new() };
    for payload in Parser::new(0).parse_all(input) {
        match payload.map_err(|e| e.to_string())? {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    match import.map_err(|e| e.to_string())?.ty {
                        TypeRef::Func(_) => s.imported_functions += 1,
                        TypeRef::Global(_) => s.imported_globals += 1,
                        _ => {},
                    }
                }
            },
            Payload::GlobalSection(section) => {
                s.has_globals = true;
                s.own_globals = section.count();
            },
            Payload::FunctionSection(section) => s.defined_functions = section.count(),
            Payload::CustomSection(c) => {
                if let wasmparser::KnownCustom::Name(reader) = c.as_known() {
                    for name in reader.flatten() {
                        if let Name::Function(map) = name {
                            for naming in map.into_iter().flatten() {
                                s.names.insert(naming.index, naming.name.to_string());
                            }
                        }
                    }
                }
            },
            _ => {},
        }
    }
    Ok(s)
}

fn encode(mut counter: Counter, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut module = wasm_encoder::Module::new();
    counter.parse_core_module(&mut module, Parser::new(0), input).map_err(|e| format!("{:?}", e))?;
    Ok(module.finish())
}

/// The core instrumented (a counter per function, exported as __count_<index>), and the counters' function names
/// (demangled) as JSON
pub fn instrument_core(input: &[u8]) -> Result<(Vec<u8>, String, u32, usize), String> {
    let s = scan(input)?;
    if !s.has_globals {
        return Err("a module without a global section is not handled".into());
    }
    let counter = Counter { mode: Mode::Core, imported_globals: s.imported_globals, imported_functions: s.imported_functions,
        first_counter: s.imported_globals + s.own_globals, defined_functions: s.defined_functions, next_function: 0 };
    let output = encode(counter, input)?;
    let mut json = String::from("{\n");
    for i in 0..s.defined_functions {
        let index = s.imported_functions + i;
        // (demangled, without the hash: v86::cpu::ide::read)
        let name = s.names.get(&index).map(|n| format!("{:#}", rustc_demangle::demangle(n))).unwrap_or_else(|| format!("function {}", index));
        json += &format!("{}  \"__count_{}\": {:?}", if i == 0 { "" } else { ",\n" }, index, name);
    }
    json += "\n}\n";
    Ok((output, json, s.defined_functions, s.names.len()))
}

/// A generated module instrumented: its instructions added to the imported global e.__jit_count
pub fn instrument_jit(input: &[u8]) -> Result<Vec<u8>, String> {
    let s = scan(input)?;
    if s.has_globals && s.own_globals > 0 {
        // (own globals are renumbered after the counter's import: global_index)
    }
    let counter = Counter { mode: Mode::Jit, imported_globals: s.imported_globals, imported_functions: s.imported_functions,
        first_counter: 0, defined_functions: s.defined_functions, next_function: 0 };
    encode(counter, input)
}

// The library built for wasm32 (tools/profile/child.mjs): alloc(n) for the input, instrument_jit(ptr, n) -> the
// output's length (0: failed), output_ptr() for it
#[cfg(target_arch = "wasm32")]
mod ffi {
    static mut OUTPUT: Vec<u8> = Vec::new();

    #[no_mangle]
    pub extern "C" fn alloc(n: usize) -> *mut u8 { Box::leak(vec![0u8; n].into_boxed_slice()).as_mut_ptr() }

    #[no_mangle]
    pub unsafe extern "C" fn free(ptr: *mut u8, n: usize) { drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, n))); }

    #[no_mangle]
    pub unsafe extern "C" fn instrument_jit(ptr: *const u8, n: usize) -> usize {
        let input = std::slice::from_raw_parts(ptr, n);
        match super::instrument_jit(input) {
            Ok(out) => {
                OUTPUT = out;
                (*(&raw const OUTPUT)).len()
            },
            Err(_) => 0,
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn output_ptr() -> *const u8 { (*(&raw const OUTPUT)).as_ptr() }
}
