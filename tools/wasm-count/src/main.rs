// wasm-count: a copy of a WebAssembly module that counts the instructions it executes, per function.
//
//   wasm-count <in.wasm> <out.wasm>      (also writes <out.wasm>.json: the functions' names by counter)
//
// Every straight-line run of instructions (what lies between two control instructions: block, loop, if, else, end,
// br, br_if, br_table, return, the calls, unreachable, throw) adds its own length to its function's counter as it
// starts: `global.get c; i64.const n; i64.add; global.set c`, which leaves the operand stack as it was. A run is
// entered only at its start (a branch lands after an end or at a loop's start; a call returns to the next run), so
// the counters are exact: the number of the module's instructions executed, the same on every run and every machine
// for the same work. The counters are new mutable i64 globals after the module's own (no index changes), exported
// as `__count_<function index>`. The run's time grows (about 2x); the counts are what is compared.

use std::collections::HashMap;
use wasm_encoder::reencode::{utils, Error, Reencode, RoundtripReencoder};
use wasm_encoder::{ConstExpr, Instruction};
use wasmparser::{Name, Operator, Parser, Payload, TypeRef};

struct Counter {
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

    fn parse_global_section(
        &mut self,
        globals: &mut wasm_encoder::GlobalSection,
        section: wasmparser::GlobalSectionReader<'_>,
    ) -> Result<(), Error<Self::Error>> {
        utils::parse_global_section(self, globals, section)?;
        for _ in 0..self.defined_functions {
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
        for i in 0..self.defined_functions {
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
        let counter = self.first_counter + self.next_function;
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: wasm-count <in.wasm> <out.wasm>");
        std::process::exit(2);
    }
    let input = std::fs::read(&args[1]).expect("reading the module");
    let (mut imported_functions, mut imported_globals, mut own_globals, mut defined_functions) = (0, 0, 0, 0);
    let mut names = HashMap::new();
    let mut has_globals = false;
    for payload in Parser::new(0).parse_all(&input) {
        match payload.expect("parsing the module") {
            Payload::ImportSection(s) => {
                for import in s.into_imports() {
                    match import.expect("an import").ty {
                        TypeRef::Func(_) => imported_functions += 1,
                        TypeRef::Global(_) => imported_globals += 1,
                        _ => {},
                    }
                }
            },
            Payload::GlobalSection(s) => {
                has_globals = true;
                own_globals = s.count();
            },
            Payload::FunctionSection(s) => defined_functions = s.count(),
            Payload::CustomSection(c) => {
                if let wasmparser::KnownCustom::Name(reader) = c.as_known() {
                    for name in reader.flatten() {
                        if let Name::Function(map) = name {
                            for naming in map.into_iter().flatten() {
                                names.insert(naming.index, naming.name.to_string());
                            }
                        }
                    }
                }
            },
            _ => {},
        }
    }
    assert!(has_globals, "a module without a global section is not handled");
    let mut counter = Counter { imported_functions, first_counter: imported_globals + own_globals, defined_functions, next_function: 0 };
    let mut module = wasm_encoder::Module::new();
    counter.parse_core_module(&mut module, Parser::new(0), &input).expect("instrumenting");
    let output = module.finish();
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all()).validate_all(&output).expect("the result validates");
    std::fs::write(&args[2], &output).expect("writing the module");
    // the functions' names by counter (export name -> function name)
    let mut json = String::from("{\n");
    for i in 0..defined_functions {
        let index = imported_functions + i;
        // (demangled, without the hash: v86::cpu::ide::read)
        let name = names.get(&index).map(|n| format!("{:#}", rustc_demangle::demangle(n))).unwrap_or_else(|| format!("function {}", index));
        json += &format!("{}  \"__count_{}\": {:?}", if i == 0 { "" } else { ",\n" }, index, name);
    }
    json += "\n}\n";
    std::fs::write(format!("{}.json", args[2]), json).expect("writing the names");
    eprintln!("{} functions instrumented ({} named), {} -> {} bytes", defined_functions, names.len(), input.len(), output.len());
    let _ = RoundtripReencoder;
}
