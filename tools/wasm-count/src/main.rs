// wasm-count <in.wasm> <out.wasm>: the core instrumented (src/lib.rs), and <out.wasm>.json: the functions' names by
// counter

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: wasm-count <in.wasm> <out.wasm>");
        std::process::exit(2);
    }
    let input = std::fs::read(&args[1]).expect("reading the module");
    let (output, json, functions, named) = wasm_count::instrument_core(&input).expect("instrumenting");
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all()).validate_all(&output).expect("the result validates");
    std::fs::write(&args[2], &output).expect("writing the module");
    std::fs::write(format!("{}.json", args[2]), json).expect("writing the names");
    eprintln!("{} functions instrumented ({} named), {} -> {} bytes", functions, named, input.len(), output.len());
}
