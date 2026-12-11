#![no_main]

//! MIR lowering fuzz target: a parsed and checked graph must lower to
//! MIR or return diagnostics, never panic.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (graph, _) = zyl_sema::ModuleGraph::from_single("<fuzz>", text);
    let _ = zyl_mir::lower_graph(&graph);
});
