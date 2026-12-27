//! MIR → LLVM IR lowering, optimization, and object/IR emission.
//!
//! Locals live in allocas (load/store), so no SSA construction is needed
//! here; mem2reg at O2/O3 promotes them. Checked arithmetic uses the
//! `llvm.*.with.overflow` intrinsics and branches to cold panic blocks;
//! bounds checks do the same. `unchecked` blocks lower to plain ops.

use std::collections::HashMap;
use std::path::Path;

use zyl_common::{FileId, SourceMap, Span};
use zyl_mir::{
    BinOp, BlockId, Callee, Constant, LocalId, MirTy, Place, Program, Rvalue, Stmt, Terminator,
    UnOp,
};
use zyl_sema::ty::AdtId;

use crate::capi::{
    BasicBlock, Builder, Context, DiBuilder, Function, ICMP_EQ, ICMP_NE, ICMP_SGE, ICMP_SGT,
    ICMP_SLE, ICMP_SLT, ICMP_UGE, ICMP_UGT, ICMP_ULE, ICMP_ULT, Module, OEQ, OGE, OGT, OLE, OLT,
    ONE, OptLevel, Raw, TargetMachine, Type, Value, align_of_type,
    basic_block_first_instruction, basic_block_terminator, builder_set_debug_location,
    const_bitcast, create_target_machine, data_layout_string,
    default_triple, set_branch_weights, set_subprogram, size_of_type, struct_set_body,
};

/// Arrays larger than this are heap-allocated instead of taking
/// stack slots: huge stack arrays make LLVM's optimizer crawl
/// (SROA on multi-KB allocas), and deep recursion could overflow
/// the stack. Cleanup registration frees them on drop/unwind.
const LARGE_ARRAY_BYTES: u64 = 8192;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EmitKind {
    Object,
    Ir,
}

#[derive(Clone, Debug)]
pub struct CompileOptions {
    pub opt: OptLevel,
    pub triple: Option<String>,
    pub kind: EmitKind,
    /// Emit DWARF/CodeView debug info (`zyl build --debug-info`).
    pub debug_info: bool,
    /// Instrument block counters and dump them to this path at exit
    /// (`zyl build --pgo-generate[=path]`).
    pub pgo_generate: Option<String>,
    /// Attach `!prof` branch weights from this profile file
    /// (`zyl build --pgo=<path>`).
    pub pgo_profile: Option<String>,
}

impl Default for CompileOptions {
    fn default() -> Self {
        CompileOptions {
            opt: OptLevel::O2,
            triple: None,
            kind: EmitKind::Object,
            debug_info: false,
            pgo_generate: None,
            pgo_profile: None,
        }
    }
}

struct RuntimeFns {
    panic: (Function, Type),
    panic_bounds: (Function, Type),
    print_int: (Function, Type),
    print_uint: (Function, Type),
    print_float: (Function, Type),
    print_bool: (Function, Type),
    print_char: (Function, Type),
    print_str: (Function, Type),
    read_ints: (Function, Type),
    read_bytes: (Function, Type),
    read_text: (Function, Type),
    alloc: (Function, Type),
    arena_new: (Function, Type),
    arena_alloc: (Function, Type),
    arena_free: (Function, Type),
    vec_ensure: (Function, Type),
    vec_free: (Function, Type),
    arena_vec_ensure: (Function, Type),
    env_argc: (Function, Type),
    env_argv: (Function, Type),
    env_var: (Function, Type),
    cstr_len: (Function, Type),
    memcpy: (Function, Type),
    bytes_eq: (Function, Type),
    map_insert: (Function, Type),
    map_get: (Function, Type),
    map_remove: (Function, Type),
    map_free: (Function, Type),
    map_hash_bytes: (Function, Type),
    map_hash_u64: (Function, Type),
    str_push_char: (Function, Type),
    str_push_str: (Function, Type),
    str_find: (Function, Type),
    str_trim: (Function, Type),
    str_replace: (Function, Type),
    str_split: (Function, Type),
    str_chars: (Function, Type),
    eprint_int: (Function, Type),
    eprint_uint: (Function, Type),
    eprint_float: (Function, Type),
    eprint_bool: (Function, Type),
    eprint_char: (Function, Type),
    eprint_str: (Function, Type),
    read_line: (Function, Type),
    str_from_bytes: (Function, Type),
    format_int: (Function, Type),
    format_uint: (Function, Type),
    format_float: (Function, Type),
    format_bool: (Function, Type),
    format_char: (Function, Type),
    bytes_cmp: (Function, Type),
    vec_sort: (Function, Type),
    vec_sort_ctx: (Function, Type),
    free: (Function, Type),
    thread_spawn: (Function, Type),
    thread_join: (Function, Type),
    mutex_new: (Function, Type),
    mutex_lock: (Function, Type),
    mutex_unlock: (Function, Type),
    rwlock_new: (Function, Type),
    rwlock_read_lock: (Function, Type),
    rwlock_read_unlock: (Function, Type),
    rwlock_write_lock: (Function, Type),
    rwlock_write_unlock: (Function, Type),
    channel_new: (Function, Type),
    channel_send: (Function, Type),
    channel_recv: (Function, Type),
    channel_close: (Function, Type),
    atomic_load: (Function, Type),
    atomic_store: (Function, Type),
    atomic_fetch_add: (Function, Type),
    atomic_cas: (Function, Type),
    prof_register: (Function, Type),
    prof_dump: (Function, Type),
    cleanup_push: (Function, Type),
    cleanup_remove: (Function, Type),
    cleanup_pop_frame: (Function, Type),
    cleanup_unwind: (Function, Type),
    sleep_ms: (Function, Type),
    poll_spawn: (Function, Type),
    try_join: (Function, Type),
    chan_ready: (Function, Type),
    now_ms: (Function, Type),
}

pub struct Codegen<'p> {
    program: &'p Program,
    map: &'p SourceMap,
    ty_cache: HashMap<String, Type>,
    functions: Vec<(Function, Type, Vec<Value>)>,
    runtime: RuntimeFns,
    globals: HashMap<String, Value>,
    vtable_globals: HashMap<usize, Value>,
    panic_blocks: HashMap<String, BasicBlock>,
    map_cmps: HashMap<String, (Function, Type)>,
    map_hashes: HashMap<String, (Function, Type)>,
    intrinsics: HashMap<String, (Function, Type)>,
    // Drop order (declaration order): builders, di, module, machine, ctx.
    builder: Builder,
    alloc_builder: Builder,
    di: Option<DiBuilder>,
    di_compile_unit: Option<Raw>,
    di_files: HashMap<FileId, Raw>,
    di_scope: Option<Raw>,
    prof_counters: Vec<(String, Value)>,
    prof_weights: Option<HashMap<String, u64>>,
    prof_generate: Option<String>,
    drop_glues: Vec<(String, Function, Value, usize, LocalId, Span, MirTy)>,
    glue_map: HashMap<String, Value>,
    // Types whose drop is currently being generated inline; re-entry
    // escapes to a per-type drop function (recursive types like `Json`
    // would otherwise recurse forever at compile time).
    inline_drop_stack: Vec<String>,
    recursive_drop_fns: HashMap<String, (Function, Type)>,
    module: Module,
    tm: TargetMachine,
    #[allow(dead_code)]
    ctx: Context,
}

/// Load a Zyl PGO profile (`<counter key> <count>` lines, as written by
/// an instrumented build). A missing or unreadable profile is an error.
fn load_profile(path: &str) -> Result<HashMap<String, u64>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read PGO profile `{path}`: {error}"))?;
    let mut weights = HashMap::new();
    for line in text.lines() {
        if let Some((key, count)) = line.rsplit_once(' ')
            && let Ok(count) = count.trim().parse::<u64>()
        {
            weights.insert(key.trim().to_string(), count);
        }
    }
    Ok(weights)
}

pub fn compile_to_file(
    program: &Program,
    map: &SourceMap,
    options: &CompileOptions,
    out_path: &Path,
) -> Result<(), String> {
    let triple = options
        .triple
        .clone()
        .unwrap_or_else(|| default_triple().unwrap_or_default());
    let tm = create_target_machine(&triple, options.opt)?;
    let mut cg = Codegen::new(program, map, &triple)?;
    if options.debug_info {
        cg.enable_debug_info();
    }
    cg.prof_generate = options.pgo_generate.clone();
    if let Some(profile) = &options.pgo_profile {
        cg.prof_weights = Some(load_profile(profile)?);
    }
    cg.generate_all()?;
    cg.finish_debug_info();
    cg.module.verify()?;
    if options.opt != OptLevel::O0 {
        cg.module.run_pipeline(&tm, options.opt)?;
        cg.module.verify()?;
    }
    let path_str = out_path.to_string_lossy().into_owned();
    match options.kind {
        EmitKind::Object => cg.module.emit_object(&tm, &path_str),
        EmitKind::Ir => cg.module.print_to_file(&path_str),
    }
}

pub fn compile_to_ir(
    program: &Program,
    map: &SourceMap,
    options: &CompileOptions,
) -> Result<String, String> {
    let triple = options
        .triple
        .clone()
        .unwrap_or_else(|| default_triple().unwrap_or_default());
    let tm = create_target_machine(&triple, options.opt)?;
    let mut cg = Codegen::new(program, map, &triple)?;
    if options.debug_info {
        cg.enable_debug_info();
    }
    cg.prof_generate = options.pgo_generate.clone();
    if let Some(profile) = &options.pgo_profile {
        cg.prof_weights = Some(load_profile(profile)?);
    }
    cg.generate_all()?;
    cg.finish_debug_info();
    cg.module.verify()?;
    if options.opt != OptLevel::O0 {
        cg.module.run_pipeline(&tm, options.opt)?;
        cg.module.verify()?;
    }
    cg.module.print_to_string()
}

struct FnState<'a> {
    func: &'a zyl_mir::Function,
    llvm_fn: Function,
    allocas: &'a HashMap<LocalId, Value>,
    current: BasicBlock,
    entry: BasicBlock,
    fat_stack_ok: bool,
}

impl<'p> Codegen<'p> {
    fn new(program: &'p Program, map: &'p SourceMap, triple: &str) -> Result<Self, String> {
        let ctx = Context::new();
        let module = ctx.module("main")?;
        let tm = create_target_machine(triple, OptLevel::O0)?;
        module.set_target(triple);
        module.set_data_layout_str(&data_layout_string(tm.data));
        let builder = ctx.builder();
        let runtime = {
            let i64t = ctx.int64();
            let i32t = ctx.int32();
            let i8t = ctx.int8();
            let ptr = ctx.ptr_ty();
            let void = ctx.void_ty();
            let double = ctx.double_ty();
            let _slice_ret = ctx.struct_ty(&[ptr, i64t]);
            let declare =
                |name: &str, ret: Type, params: &[Type]| -> Result<(Function, Type), String> {
                    let ty = ctx.fn_ty(ret, params);
                    let (func, _) = module.add_function(name, ty)?;
                    Ok((func, ty))
                };
            RuntimeFns {
                panic: declare("zyl_panic", void, &[ptr, i64t, i64t, i64t, ptr, i64t])?,
                panic_bounds: declare(
                    "zyl_panic_bounds",
                    void,
                    &[i64t, i64t, ptr, i64t, i64t, i64t],
                )?,
                print_int: declare("zyl_print_int", void, &[i64t])?,
                print_uint: declare("zyl_print_uint", void, &[i64t])?,
                print_float: declare("zyl_print_float", void, &[double])?,
                print_bool: declare("zyl_print_bool", void, &[i32t])?,
                print_char: declare("zyl_print_char", void, &[i32t])?,
                print_str: declare("zyl_print_str", void, &[ptr, i64t])?,
                read_ints: declare("zyl_read_ints", void, &[ptr])?,
                read_bytes: declare("zyl_read_bytes", void, &[ptr])?,
                read_text: declare("zyl_read_text", void, &[ptr])?,
                alloc: declare("zyl_alloc", ptr, &[i64t, i64t])?,
                arena_new: declare("zyl_arena_new", ptr, &[])?,
                arena_alloc: declare("zyl_arena_alloc", ptr, &[ptr, i64t, i64t])?,
                arena_free: declare("zyl_arena_free", void, &[ptr])?,
                vec_ensure: declare(
                    "zyl_vec_ensure",
                    ptr,
                    &[ptr, i64t, i64t, i64t, i64t, i64t, ptr],
                )?,
                vec_free: declare("zyl_vec_free", void, &[ptr, i64t, i64t, i64t])?,
                arena_vec_ensure: declare(
                    "zyl_arena_vec_ensure",
                    ptr,
                    &[ptr, ptr, i64t, i64t, i64t, i64t, i64t, ptr],
                )?,
                env_argc: declare("zyl_env_argc", i64t, &[])?,
                env_argv: declare("zyl_env_argv", ptr, &[i64t])?,
                env_var: declare("zyl_env_var", ptr, &[ptr, i64t])?,
                cstr_len: declare("zyl_cstr_len", i64t, &[ptr])?,
                memcpy: declare("zyl_memcpy", void, &[ptr, ptr, i64t])?,
                bytes_eq: declare("zyl_bytes_eq", i32t, &[ptr, ptr, i64t])?,
                map_insert: declare(
                    "zyl_map_insert",
                    void,
                    &[ptr, i64t, i64t, i64t, i64t, ptr, ptr, ptr, ptr, ptr, ptr],
                )?,
                map_get: declare(
                    "zyl_map_get",
                    ptr,
                    &[ptr, i64t, i64t, ptr, ptr, ptr],
                )?,
                map_remove: declare(
                    "zyl_map_remove",
                    i32t,
                    &[ptr, i64t, i64t, ptr, ptr, ptr, ptr],
                )?,
                map_free: declare(
                    "zyl_map_free",
                    void,
                    &[ptr, i64t, i64t, i64t, i64t],
                )?,
                map_hash_bytes: declare("zyl_map_hash_bytes", i64t, &[ptr, i64t])?,
                map_hash_u64: declare("zyl_map_hash_u64", i64t, &[i64t])?,
                str_push_char: declare(
                    "zyl_str_push_char",
                    ptr,
                    &[ptr, i64t, i64t, i32t, ptr, ptr],
                )?,
                str_push_str: declare("zyl_str_push_str", ptr, &[ptr, i64t, i64t, ptr, i64t, ptr])?,
                str_find: declare("zyl_str_find", i64t, &[ptr, i64t, ptr, i64t])?,
                str_trim: declare("zyl_str_trim", void, &[ptr, i64t, ptr, ptr])?,
                str_replace: declare(
                    "zyl_str_replace",
                    ptr,
                    &[ptr, i64t, ptr, i64t, ptr, i64t, ptr, ptr],
                )?,
                str_split: declare("zyl_str_split", ptr, &[ptr, i64t, ptr, i64t, ptr, ptr, ptr])?,
                str_chars: declare("zyl_str_chars", ptr, &[ptr, i64t, ptr, ptr, ptr])?,
                eprint_int: declare("zyl_eprint_int", void, &[i64t])?,
                eprint_uint: declare("zyl_eprint_uint", void, &[i64t])?,
                eprint_float: declare("zyl_eprint_float", void, &[double])?,
                eprint_bool: declare("zyl_eprint_bool", void, &[i32t])?,
                eprint_char: declare("zyl_eprint_char", void, &[i32t])?,
                eprint_str: declare("zyl_eprint_str", void, &[ptr, i64t])?,
                read_line: declare("zyl_read_line", void, &[ptr])?,
                str_from_bytes: declare("zyl_str_from_bytes", ptr, &[ptr, i64t, ptr, ptr])?,
                format_int: declare("zyl_format_int", void, &[ptr, i64t])?,
                format_uint: declare("zyl_format_uint", void, &[ptr, i64t])?,
                format_float: declare("zyl_format_float", void, &[ptr, double])?,
                format_bool: declare("zyl_format_bool", void, &[ptr, i32t])?,
                format_char: declare("zyl_format_char", void, &[ptr, i32t])?,
                bytes_cmp: declare("zyl_bytes_cmp", i32t, &[ptr, i64t, ptr, i64t])?,
                vec_sort: declare("zyl_vec_sort", void, &[ptr, i64t, i64t, ptr])?,
                vec_sort_ctx: declare("zyl_vec_sort_ctx", void, &[ptr, i64t, i64t, ptr, ptr])?,
                free: declare("zyl_free", void, &[ptr, i64t, i64t])?,
                thread_spawn: declare("zyl_thread_spawn", ptr, &[ptr, ptr])?,
                thread_join: declare("zyl_thread_join", ptr, &[ptr])?,
                mutex_new: declare("zyl_mutex_new", ptr, &[])?,
                mutex_lock: declare("zyl_mutex_lock", void, &[ptr])?,
                mutex_unlock: declare("zyl_mutex_unlock", void, &[ptr])?,
                rwlock_new: declare("zyl_rwlock_new", ptr, &[])?,
                rwlock_read_lock: declare("zyl_rwlock_read_lock", void, &[ptr])?,
                rwlock_read_unlock: declare("zyl_rwlock_read_unlock", void, &[ptr])?,
                rwlock_write_lock: declare("zyl_rwlock_write_lock", void, &[ptr])?,
                rwlock_write_unlock: declare("zyl_rwlock_write_unlock", void, &[ptr])?,
                channel_new: declare("zyl_channel_new", ptr, &[i64t])?,
                channel_send: declare("zyl_channel_send", i32t, &[ptr, ptr, i64t])?,
                channel_recv: declare("zyl_channel_recv", i32t, &[ptr, ptr, i64t])?,
                channel_close: declare("zyl_channel_close", void, &[ptr])?,
                atomic_load: declare("zyl_atomic_load_i64", i64t, &[ptr, i8t])?,
                atomic_store: declare("zyl_atomic_store_i64", void, &[ptr, i64t, i8t])?,
                atomic_fetch_add: declare("zyl_atomic_fetch_add_i64", i64t, &[ptr, i64t, i8t])?,
                atomic_cas: declare("zyl_atomic_cas_i64", i64t, &[ptr, i64t, i64t, i8t])?,
                prof_register: declare("zyl_profile_register", void, &[ptr, i64t, ptr])?,
                prof_dump: declare("zyl_profile_dump", i32t, &[ptr, i64t])?,
                cleanup_push: declare("zyl_cleanup_push", void, &[ptr, ptr, ptr])?,
                cleanup_remove: declare("zyl_cleanup_remove", void, &[ptr])?,
                cleanup_pop_frame: declare("zyl_cleanup_pop_frame", void, &[ptr])?,
                cleanup_unwind: declare("zyl_cleanup_unwind", void, &[])?,
                sleep_ms: declare("zyl_sleep_ms", void, &[i64t])?,
                poll_spawn: declare("zyl_poll_spawn", ptr, &[ptr, ptr, ptr, ptr, i64t, ptr, ptr])?,
                try_join: declare("zyl_try_join", i32t, &[ptr])?,
                chan_ready: declare("zyl_chan_ready", i32t, &[ptr])?,
                now_ms: declare("zyl_now_ms", i64t, &[])?,
            }
        };
        Ok(Self {
            program,
            map,
            ty_cache: HashMap::new(),
            functions: Vec::new(),
            runtime,
            globals: HashMap::new(),
            vtable_globals: HashMap::new(),
            panic_blocks: HashMap::new(),
            map_cmps: HashMap::new(),
            map_hashes: HashMap::new(),
            intrinsics: HashMap::new(),
            builder,
            alloc_builder: ctx.builder(),
            di: None,
            di_compile_unit: None,
            di_files: HashMap::new(),
            di_scope: None,
            prof_counters: Vec::new(),
            prof_weights: None,
            prof_generate: None,
            drop_glues: Vec::new(),
            glue_map: HashMap::new(),
            inline_drop_stack: Vec::new(),
            recursive_drop_fns: HashMap::new(),
            module,
            tm,
            ctx,
        })
    }

    fn ty(&mut self, ty: &MirTy) -> Type {
        let key = ty.to_string();
        if let Some(cached) = self.ty_cache.get(&key) {
            return *cached;
        }
        // Reserve the slot first for recursive ADT types.
        let result = match ty {
            MirTy::Bool => self.ctx.int1(),
            MirTy::I8 | MirTy::U8 => self.ctx.int8(),
            MirTy::I16 | MirTy::U16 => self.ctx.int16(),
            MirTy::I32 | MirTy::U32 | MirTy::Char => self.ctx.int32(),
            MirTy::Int | MirTy::U64 => self.ctx.int64(),
            MirTy::I128 | MirTy::U128 => self.ctx.int128(),
            MirTy::Float => self.ctx.double_ty(),
            MirTy::F32 => self.ctx.float_ty(),
            MirTy::Unit => self.ctx.struct_ty(&[]),
            MirTy::Never => self.ctx.void_ty(),
            MirTy::Error => self.ctx.int64(),
            MirTy::Tuple(elems) => {
                let elems: Vec<Type> = elems.iter().map(|elem| self.ty(elem)).collect();
                self.ctx.struct_ty(&elems)
            }
            MirTy::Array(elem, count) => {
                let elem_ty = self.ty(elem);
                self.ctx.array_ty(elem_ty, *count)
            }
            MirTy::Slice(elem) => {
                let _ = self.ty(elem);
                let ptr = self.ctx.ptr_ty();
                self.ctx.struct_ty(&[ptr, self.ctx.int64()])
            }
            MirTy::Str => {
                let ptr = self.ctx.ptr_ty();
                self.ctx.struct_ty(&[ptr, self.ctx.int64()])
            }
            MirTy::String => {
                let ptr = self.ctx.ptr_ty();
                let i64t = self.ctx.int64();
                self.ctx.struct_ty(&[ptr, i64t, i64t])
            }
            MirTy::Ref { .. } | MirTy::RawPtr { .. } => self.ctx.ptr_ty(),
            // Fat pointer: (data, vtable), both opaque pointers.
            MirTy::Dyn { .. } => {
                let ptr = self.ctx.ptr_ty();
                self.ctx.struct_ty(&[ptr, ptr])
            }
            // Function values are heap closure objects (or plain function
            // pointers); the stored value is always a pointer.
            MirTy::Fn(..) => self.ctx.ptr_ty(),
            MirTy::Adt { id, args, .. } => self.adt_ty(*id, ty, args),
            // Never present in instantiated MIR; treat like `_`.
            MirTy::Param(_) | MirTy::Projection { .. } => self.ctx.int64(),
        };
        self.ty_cache.insert(key, result);
        result
    }

    fn adt_ty(&mut self, id: AdtId, whole: &MirTy, args: &[MirTy]) -> Type {
        let key = whole.to_string();
        if let Some(cached) = self.ty_cache.get(&key) {
            return *cached;
        }
        let named = self.ctx.named_struct(&format!("zyt_{}", sanitize(&key)));
        self.ty_cache.insert(key.clone(), named);
        let Some(def) = self.program.adt(id).cloned() else {
            struct_set_body(named, &[]);
            return named;
        };
        let elems: Vec<Type> = match def.kind {
            zyl_mir::AdtKind::Struct => {
                let field_tys: Vec<MirTy> = Program::instantiate(&def.fields, args);
                field_tys.iter().map(|field| self.ty(field)).collect()
            }
            zyl_mir::AdtKind::Opaque => {
                if def.name == "Vec" {
                    // `Vec<T>` is (data ptr, len, cap).
                    let ptr = self.ctx.ptr_ty();
                    let i64t = self.ctx.int64();
                    vec![ptr, i64t, i64t]
                } else if def.name == "Map" {
                    // `Map<K, V>` is the nine-field SwissTable header:
                    // (keys, values, len, cap, ctrl, idx, hashes, slots, used).
                    let ptr = self.ctx.ptr_ty();
                    let i64t = self.ctx.int64();
                    vec![ptr, ptr, i64t, i64t, ptr, ptr, ptr, i64t, i64t]
                } else if def.name == "ArenaVec" {
                    // (arena handle, buffer ptr, len, cap).
                    let ptr = self.ctx.ptr_ty();
                    let i64t = self.ctx.int64();
                    vec![ptr, ptr, i64t, i64t]
                } else if def.name == "Box" {
                    // `Box<T>` is one heap pointer; `Box<dyn Trait>` is the
                    // fat (data, vtable) pair.
                    let ptr = self.ctx.ptr_ty();
                    match args.first() {
                        Some(MirTy::Dyn { .. }) => vec![ptr, ptr],
                        _ => vec![ptr],
                    }
                } else if def.name == "Range" {
                    let elem_ty = self.ty(args.first().unwrap_or(&MirTy::Int));
                    vec![elem_ty, elem_ty]
                } else {
                    vec![self.ctx.int64(), self.ctx.int64()]
                }
            }
            zyl_mir::AdtKind::Enum => {
                let mut max_size = 0u64;
                for variant in &def.variants {
                    let field_tys: Vec<MirTy> = Program::instantiate(&variant.fields, args);
                    if field_tys.is_empty() {
                        continue;
                    }
                    let struct_ty = {
                        let elems: Vec<Type> =
                            field_tys.iter().map(|field| self.ty(field)).collect();
                        self.ctx.struct_ty(&elems)
                    };
                    max_size = max_size.max(size_of_type(self.tm.data, struct_ty));
                }
                let i8t = self.ctx.int8();
                vec![i8t, self.ctx.array_ty(i8t, max_size)]
            }
        };
        struct_set_body(named, &elems);
        named
    }

    /// Create the DIBuilder and the single compile unit for this crate.
    fn enable_debug_info(&mut self) {
        let di = DiBuilder::new(&self.module);
        let file_name = self
            .program
            .functions
            .first()
            .map(|func| self.map.name(func.span).to_string())
            .unwrap_or_else(|| "main.zyl".to_string());
        let file = di.create_file(&file_name, "");
        let compile_unit = di.create_compile_unit(file, "zyl", false);
        self.di_compile_unit = Some(compile_unit);
        self.di = Some(di);
    }

    fn finish_debug_info(&mut self) {
        if let Some(di) = self.di.take() {
            di.finalize();
        }
        self.di_compile_unit = None;
        self.di_scope = None;
    }

    fn di_file(&mut self, span: Span) -> Raw {
        if let Some(file) = self.di_files.get(&span.file) {
            return *file;
        }
        let name = self.map.name(span);
        let file = self
            .di
            .as_ref()
            .expect("debug info enabled")
            .create_file(name, "");
        self.di_files.insert(span.file, file);
        file
    }

    fn di_set_location(&mut self, span: Span) {
        let (Some(di), Some(scope)) = (&self.di, self.di_scope) else {
            return;
        };
        let (line, col) = self.map.line_col(span);
        let loc = di.create_debug_location(self.ctx.0, line as u32, col as u32, scope);
        if !loc.is_null() {
            builder_set_debug_location(&self.builder, loc);
        }
    }

    /// The block-entry counter global for `key`, created on first use.
    fn prof_counter(&mut self, key: &str) -> Value {
        if let Some((_, global)) = self.prof_counters.iter().find(|(k, _)| k == key) {
            return *global;
        }
        let i64t = self.ctx.int64();
        let global = self.module.declare_global(i64t, &format!("zylprof_{key}"));
        let zero = self.ctx.const_int(i64t, 0, false);
        self.module.set_initializer(global, zero);
        self.prof_counters.push((key.to_string(), global));
        global
    }

    fn prof_increment(&mut self, counter: Value) {
        let (func, ty) = self.runtime.atomic_fetch_add;
        let one = self.ctx.const_int(self.ctx.int64(), 1, false);
        let relaxed = self.ctx.const_int(self.ctx.int8(), 0, false);
        self.builder
            .call(ty, func, &[counter, one, relaxed], "profinc");
    }

    fn prof_weight(&self, symbol: &str, target: BlockId, func: &zyl_mir::Function) -> u32 {
        let Some(weights) = &self.prof_weights else {
            return 1;
        };
        let Some(pos) = func.blocks.iter().position(|block| block.id == target) else {
            return 1;
        };
        let key = format!("{symbol}#{pos}");
        let count = weights.get(&key).copied().unwrap_or(0);
        count.min(u64::from(u32::MAX)) as u32
    }

    /// Whether generated drops (and therefore panic-unwind cleanup)
    /// apply to values of this type: `Vec` buffers and ADTs with a
    /// `drop` method — exactly what `gen_drop` acts on.
    fn is_drop_local_ty(&mut self, ty: &MirTy) -> bool {
        // References and raw pointers are never cleanup-owned: the slot holds
        // an address, not a value, so unwinding must not drop through it as
        // if it were the pointee (which would drop the aliased object twice).
        match ty {
            MirTy::Adt { id, name, .. } => {
                matches!(name.as_str(), "Vec" | "Map" | "ArenaVec")
                    || self
                        .program
                        .functions
                        .iter()
                        .any(|func| func.self_adt == Some(*id) && func.name == "drop")
            }
            // Large arrays live on the heap (see generate_function):
            // their cleanup entry frees the buffer.
            MirTy::Array(elem, count) => {
                let elem_llvm = self.ty(elem);
                size_of_type(self.tm.data, elem_llvm) * *count > LARGE_ARRAY_BYTES
            }
            _ => false,
        }
    }

    /// Drop-glue function pointer (as a `ptr` value) for `ty`, declared
    /// on first use and bodied in `generate_drop_glues`.
    fn glue_for(
        &mut self,
        ty: &MirTy,
        func_index: usize,
        template_local: LocalId,
        span: Span,
    ) -> Result<Value, String> {
        let key = ty.to_string();
        if let Some(existing) = self.glue_map.get(&key) {
            return Ok(*existing);
        }
        let name = format!("zyl_drop_glue{}", self.drop_glues.len());
        let fn_ty = self.ctx.fn_ty(self.ctx.void_ty(), &[self.ctx.ptr_ty()]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let param = params.first().copied().unwrap_or_else(|| func.as_value());
        let ptr = const_bitcast(func.as_value(), self.ctx.ptr_ty());
        self.glue_map.insert(key.clone(), ptr);
        self.drop_glues.push((
            key,
            func,
            param,
            func_index,
            template_local,
            span,
            ty.clone(),
        ));
        Ok(ptr)
    }

    fn generate_drop_glues(&mut self) -> Result<(), String> {
        // Bodied glues can request further glues (recursive types whose
        // inline generation escapes to a per-type drop function), so
        // drain until empty rather than taking one snapshot.
        while !self.drop_glues.is_empty() {
            let requests: Vec<_> = std::mem::take(&mut self.drop_glues);
            for (_key, glue_fn, param, func_index, template_local, span, ty) in requests {
                let func = self.program.functions[func_index].clone();
                let bb = self.ctx.append_block(glue_fn, "entry");
                let mut allocas: HashMap<LocalId, Value> = HashMap::new();
                allocas.insert(template_local, param);
                let mut state = FnState {
                    func: &func,
                    llvm_fn: glue_fn,
                    allocas: &allocas,
                    current: bb,
                    entry: bb,
                    fat_stack_ok: false,
                };
                self.builder.position_at_end(bb);
                if func.local_ty(template_local) == ty {
                    self.gen_drop(&mut state, &Place::Local(template_local), span)?;
                } else {
                    // Recursive-drop template: the local only lends its
                    // slot; the stored type drives the drop.
                    self.gen_drop_typed(
                        &mut state,
                        &ty,
                        &Place::Local(template_local),
                        Some(param),
                        span,
                    )?;
                }
                self.builder.ret_void();
            }
        }
        Ok(())
    }

    fn emit_cleanup_unwind(&mut self) {
        let (func, ty) = self.runtime.cleanup_unwind;
        self.builder.call(ty, func, &[], "cleanup.unwind");
    }

    fn emit_cleanup_push(&mut self, glue: Value, data: Value, frame_tag: Value) {
        let (func, ty) = self.runtime.cleanup_push;
        self.builder
            .call(ty, func, &[glue, data, frame_tag], "cleanup.push");
    }

    fn emit_cleanup_remove(&mut self, data: Value) {
        let (func, ty) = self.runtime.cleanup_remove;
        self.builder.call(ty, func, &[data], "cleanup.remove");
    }

    /// Front-to-back `(path, leaf_ty)` cleanup leaves of a tuple type.
    /// Nested tuples recurse; a non-tuple leaf is emitted only when it is
    /// already a cleanup type.
    fn cleanup_tuple_leaves(&mut self, ty: &MirTy) -> Vec<(Vec<usize>, MirTy)> {
        let mut leaves = Vec::new();
        if let MirTy::Tuple(elems) = ty {
            let elems = elems.clone();
            self.cleanup_tuple_leaves_inner(&elems, &mut Vec::new(), &mut leaves);
        }
        leaves
    }

    fn cleanup_tuple_leaves_inner(
        &mut self,
        elems: &[MirTy],
        prefix: &mut Vec<usize>,
        leaves: &mut Vec<(Vec<usize>, MirTy)>,
    ) {
        for (index, elem) in elems.iter().enumerate() {
            prefix.push(index);
            if let MirTy::Tuple(inner) = elem {
                let inner = inner.clone();
                self.cleanup_tuple_leaves_inner(&inner, prefix, leaves);
            } else if self.is_drop_local_ty(elem) {
                leaves.push((prefix.clone(), elem.clone()));
            }
            prefix.pop();
        }
    }

    fn cleanup_has_entries(&mut self, ty: &MirTy) -> bool {
        self.is_drop_local_ty(ty) || !self.cleanup_tuple_leaves(ty).is_empty()
    }

    fn tuple_leaf_address(
        &mut self,
        state: &FnState,
        local: LocalId,
        path: &[usize],
        _span: Span,
    ) -> Result<Value, String> {
        let mut addr = *state
            .allocas
            .get(&local)
            .ok_or_else(|| format!("missing alloca for local {}", local.0))?;
        let mut cur_ty = state.func.local_ty(local);
        for &index in path {
            let elems = match cur_ty.deref_ref() {
                MirTy::Tuple(elems) => elems.clone(),
                _ => break,
            };
            let tuple_llvm = self.ty(&MirTy::Tuple(elems.clone()));
            let i32t = self.ctx.int32();
            let zero = self.ctx.const_int(i32t, 0, false);
            let idx = self.ctx.const_int(i32t, index as u128, false);
            addr = self
                .builder
                .gep(tuple_llvm, addr, &[zero, idx], "tuplecleanup.field");
            cur_ty = elems.get(index).cloned().unwrap_or(MirTy::Error);
        }
        Ok(addr)
    }

    fn cleanup_register_local(
        &mut self,
        state: &FnState,
        local: LocalId,
        func_index: usize,
        frame_tag: Value,
        span: Span,
    ) -> Result<(), String> {
        let ty = state.func.local_ty(local);
        if matches!(ty, MirTy::Tuple(_)) {
            let leaves = self.cleanup_tuple_leaves(&ty);
            for (path, leaf_ty) in leaves.into_iter().rev() {
                let glue = self.glue_for(&leaf_ty, func_index, local, span)?;
                let addr = self.tuple_leaf_address(state, local, &path, span)?;
                self.emit_cleanup_push(glue, addr, frame_tag);
            }
            return Ok(());
        }
        if !self.is_drop_local_ty(&ty) {
            return Ok(());
        }
        let glue = self.glue_for(&ty, func_index, local, span)?;
        let data = *state
            .allocas
            .get(&local)
            .ok_or_else(|| format!("missing alloca for local {}", local.0))?;
        self.emit_cleanup_push(glue, data, frame_tag);
        Ok(())
    }

    fn cleanup_remove_tuple_under(
        &mut self,
        state: &FnState,
        local: LocalId,
        prefix: &[usize],
        span: Span,
    ) {
        let ty = state.func.local_ty(local);
        if !matches!(ty, MirTy::Tuple(_)) {
            return;
        }
        let leaves = self.cleanup_tuple_leaves(&ty);
        for (path, _leaf) in leaves {
            if path.starts_with(prefix)
                && let Ok(addr) = self.tuple_leaf_address(state, local, &path, span)
            {
                self.emit_cleanup_remove(addr);
            }
        }
    }

    /// If `place` is a pure chain of tuple-field projections rooted at a
    /// tuple local, return the root local and field-index path.
    fn tuple_field_path(&self, state: &FnState, place: &Place) -> Option<(LocalId, Vec<usize>)> {
        let mut rev: Vec<usize> = Vec::new();
        let mut cur = place;
        loop {
            match cur {
                Place::Field(base, index) => {
                    rev.push(*index);
                    cur = base;
                }
                Place::Local(local) => {
                    rev.reverse();
                    let root_ty = state.func.local_ty(*local);
                    let mut cur_ty = root_ty.clone();
                    for &index in &rev {
                        match cur_ty {
                            MirTy::Tuple(elems) => {
                                cur_ty = elems.get(index).cloned()?;
                            }
                            _ => return None,
                        }
                    }
                    if matches!(root_ty, MirTy::Tuple(_)) {
                        return Some((*local, rev));
                    }
                    return None;
                }
                _ => return None,
            }
        }
    }

    /// Remove the panic-cleanup entry for `local` when its type registers
    /// one. Moving or consuming a value transfers ownership away from the
    /// source local; leaving its entry behind would double-drop on unwind.
    fn cleanup_remove_local(&mut self, state: &FnState, local: LocalId) {
        let ty = state.func.local_ty(local);
        if matches!(ty, MirTy::Tuple(_)) {
            let leaves = self.cleanup_tuple_leaves(&ty);
            for (path, _leaf) in leaves {
                if let Ok(addr) = self.tuple_leaf_address(state, local, &path, state.func.span) {
                    self.emit_cleanup_remove(addr);
                }
            }
            return;
        }
        let cleanup_ty = self.is_drop_local_ty(&ty);
        if !cleanup_ty {
            return;
        }
        if let Some(data) = state.allocas.get(&local) {
            let data = *data;
            self.emit_cleanup_remove(data);
        }
    }

    fn cleanup_remove_place_root(&mut self, state: &FnState, place: &Place) {
        let root = place.root();
        self.cleanup_remove_local(state, root);
    }

    fn cleanup_remove_consumed_args(&mut self, state: &FnState, args: &[LocalId]) {
        for local in args {
            self.cleanup_remove_local(state, *local);
        }
    }

    fn emit_cleanup_pop_frame(&mut self, frame_tag: Value) {
        let (func, ty) = self.runtime.cleanup_pop_frame;
        self.builder
            .call(ty, func, &[frame_tag], "cleanup.popframe");
    }

    fn generate_all(&mut self) -> Result<(), String> {
        // Extern declarations dedupe by symbol + signature: the same C
        // function declared twice (user code + std::io) is one symbol.
        let mut externs: HashMap<String, (Function, Type, Vec<Value>)> = HashMap::new();
        for func in &self.program.functions {
            let ret_ty = self.ty(&func.ret);
            let param_tys: Vec<Type> = func.params.iter().map(|param| self.ty(&param.ty)).collect();
            let fn_ty = self.ctx.fn_ty(ret_ty, &param_tys);
            if func.is_extern {
                let key = format!(
                    "{}|{}|{}",
                    func.symbol,
                    func.ret,
                    func.params
                        .iter()
                        .map(|param| param.ty.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                );
                if let Some(found) = externs.get(&key) {
                    self.functions.push(found.clone());
                    continue;
                }
                let (function, params) = self.module.add_function(&func.symbol, fn_ty)?;
                externs.insert(key, (function, fn_ty, params.clone()));
                self.functions.push((function, fn_ty, params));
                continue;
            }
            let (function, params) = self.module.add_function(&func.symbol, fn_ty)?;
            self.functions.push((function, fn_ty, params));
        }
        for index in 0..self.program.functions.len() {
            if !self.program.functions[index].is_extern {
                self.generate_function(index)?;
            }
        }
        self.generate_drop_glues()?;
        if let Some(entry) = self.program.entry {
            self.generate_entry_wrapper(entry)?;
        }
        Ok(())
    }

    /// Register every PGO counter with the runtime (entry wrapper).
    fn prof_register_all(&mut self) {
        if self.prof_generate.is_none() {
            return;
        }
        let counters = self.prof_counters.clone();
        for (key, global) in counters {
            let (name_ptr, name_len) = self.global_str_ptr(&key);
            let len = self
                .ctx
                .const_int(self.ctx.int64(), name_len as u128, false);
            let (func, ty) = self.runtime.prof_register;
            self.builder
                .call(ty, func, &[name_ptr, len, global], "profreg");
        }
    }

    fn prof_dump_now(&mut self) {
        let Some(path) = self.prof_generate.clone() else {
            return;
        };
        let (ptr, len) = self.global_str_ptr(&path);
        let len = self.ctx.const_int(self.ctx.int64(), len as u128, false);
        let (func, ty) = self.runtime.prof_dump;
        self.builder.call(ty, func, &[ptr, len], "profdump");
    }

    fn generate_entry_wrapper(&mut self, entry: usize) -> Result<(), String> {
        let (user_func, user_ty) = (self.functions[entry].0, self.functions[entry].1);
        let user_ret = self.program.functions[entry].ret.clone();
        let i32t = self.ctx.int32();
        let wrapper_ty = self.ctx.fn_ty(i32t, &[]);
        let (wrapper, _) = self.module.add_function("zyl_main", wrapper_ty)?;
        let bb = self.ctx.append_block(wrapper, "entry");
        self.builder.position_at_end(bb);
        self.prof_register_all();
        let zero = self.ctx.const_int(i32t, 0, false);
        if matches!(user_ret, MirTy::Never) {
            self.builder.call(user_ty, user_func, &[], "callmain");
            self.prof_dump_now();
            self.builder.unreachable();
            return Ok(());
        }
        let result = self.builder.call(user_ty, user_func, &[], "callmain");
        self.prof_dump_now();
        let is_result = matches!(&user_ret, MirTy::Adt { name, .. } if name == "Result");
        if !is_result {
            self.builder.ret(zero);
            return Ok(());
        }
        // Result<(), E>: tag 1 is Err — print the payload, exit 1.
        let tag = self.builder.extract_value(result, 0, "resulttag");
        let one8 = self.ctx.const_int(self.ctx.int8(), 1, false);
        let is_err = self.builder.icmp(ICMP_EQ, tag, one8, "iserr");
        let ok_block = self.ctx.append_block(wrapper, "entry.ok");
        let err_block = self.ctx.append_block(wrapper, "entry.err");
        self.builder.cond_br(is_err, err_block, ok_block);
        self.builder.position_at_end(ok_block);
        self.builder.ret(zero);
        self.builder.position_at_end(err_block);
        // Payload: store the enum, load variant 1's payload struct.
        let ret_ty = self.ty(&user_ret);
        let slot = self.builder.alloca(ret_ty, "resultslot");
        self.builder.store(result, slot);
        let (adt, args) = user_ret.adt().expect("result adt");
        let payload_tys = self.variant_field_tys(adt, args, 1);
        if let Some(first_ty) = payload_tys.first().cloned() {
            let payload_struct = MirTy::Tuple(payload_tys.clone());
            let payload_struct_ty = self.ty(&payload_struct);
            let zero32 = self.ctx.const_int(self.ctx.int32(), 0, false);
            let one32 = self.ctx.const_int(self.ctx.int32(), 1, false);
            let payload_ptr = self
                .builder
                .gep(ret_ty, slot, &[zero32, one32], "errpayload");
            let loaded = self.builder.load(payload_struct_ty, payload_ptr, "errload");
            let field = self.builder.extract_value(loaded, 0, "errfield");
            let empty_allocas: HashMap<LocalId, Value> = HashMap::new();
            let func = self.program.functions[entry].clone();
            let mut state = FnState {
                func: &func,
                llvm_fn: wrapper,
                allocas: &empty_allocas,
                current: err_block,
                entry: bb,
                fat_stack_ok: false,
            };
            // `E: Error` types print via `message()`; builtin scalar /
            // string errors print the payload itself (their message).
            let message_idx = match &first_ty {
                MirTy::Adt { id, .. } => self.program.functions.iter().position(|f| {
                    f.name == "message"
                        && f.self_adt == Some(*id)
                        && matches!(f.ret, MirTy::String)
                        && f.params.first().is_some_and(|param| param.ty == first_ty)
                }),
                _ => None,
            };
            if let Some(idx) = message_idx {
                let (m_func, m_ty, _m_params) = self.functions[idx].clone();
                let text = self.builder.call(m_ty, m_func, &[field], "errmessage");
                let m_ptr = self.builder.extract_value(text, 0, "errptr");
                let m_len = self.builder.extract_value(text, 1, "errlen");
                self.builder.call(
                    self.runtime.eprint_str.1,
                    self.runtime.eprint_str.0,
                    &[m_ptr, m_len],
                    "",
                );
            } else {
                self.gen_print(&mut state, field, &first_ty, func.span, true);
            }
            let (nl_ptr, nl_len) = self.global_str_ptr("\n");
            let len_val = self.ctx.const_int(self.ctx.int64(), nl_len as u128, false);
            self.builder.call(
                self.runtime.eprint_str.1,
                self.runtime.eprint_str.0,
                &[nl_ptr, len_val],
                "printnl",
            );
        }
        let one = self.ctx.const_int(i32t, 1, false);
        self.builder.ret(one);
        Ok(())
    }

    /// Allocate a stack slot in the function's entry block. Dynamic
    /// temporaries emitted from loop bodies must not build allocas in
    /// the loop: every iteration would grow the stack.
    fn entry_alloca(&mut self, state: &FnState, ty: Type, name: &str) -> Value {
        let first = basic_block_first_instruction(state.entry);
        if !first.0.is_null() {
            self.alloc_builder.position_before(first);
            self.alloc_builder.alloca(ty, name)
        } else {
            self.builder.alloca(ty, name)
        }
    }

    /// Whether `ty` contains a reference anywhere (directly or through
    /// aggregates/tuples/slices/ADTs). Used to decide whether fat-view
    /// temporaries may live in entry-block stack slots.
    fn ty_contains_ref(&self, ty: &MirTy, depth: usize) -> bool {
        if depth > 16 {
            return true;
        }
        match ty {
            MirTy::Ref { .. }
            | MirTy::RawPtr { .. }
            | MirTy::Fn(..)
            | MirTy::Dyn { .. }
            | MirTy::Param(_)
            | MirTy::Projection { .. } => true,
            MirTy::Tuple(elems) => elems.iter().any(|e| self.ty_contains_ref(e, depth + 1)),
            MirTy::Array(elem, _) | MirTy::Slice(elem) => {
                self.ty_contains_ref(elem, depth + 1)
            }
            MirTy::Adt { id, args, .. } => {
                if args.iter().any(|a| self.ty_contains_ref(a, depth + 1)) {
                    return true;
                }
                if let Some(def) = self.program.adt(*id) {
                    let fields = Program::instantiate(&def.fields, args);
                    fields.iter().any(|f| self.ty_contains_ref(f, depth + 1))
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Fat `&str`/`&[T]` temporaries can use entry-block stack slots
    /// unless a reference could outlive this frame: returning a
    /// reference, storing through a reference-bearing pointee, raw
    /// pointers/closures/dyn values, or owning aggregates that hold
    /// references.
    fn can_stack_fat_slot(&self, func: &zyl_mir::Function) -> bool {
        if self.ty_contains_ref(&func.ret, 0) {
            return false;
        }
        for param in &func.params {
            match &param.ty {
                MirTy::RawPtr { .. } | MirTy::Fn(..) | MirTy::Dyn { .. } => return false,
                MirTy::Ref { inner, .. } => {
                    if self.ty_contains_ref(inner, 0) {
                        return false;
                    }
                }
                other => {
                    if self.ty_contains_ref(other, 0) {
                        return false;
                    }
                }
            }
        }
        for local in &func.locals {
            match &local.ty {
                MirTy::RawPtr { .. } | MirTy::Fn(..) | MirTy::Dyn { .. } => return false,
                MirTy::Ref { inner, .. } => {
                    if self.ty_contains_ref(inner, 0) {
                        return false;
                    }
                }
                other => {
                    if self.ty_contains_ref(other, 0) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn generate_function(&mut self, index: usize) -> Result<(), String> {
        let func = self.program.functions[index].clone();
        self.di_scope = None;
        if self.di.is_some() {
            let (line, _) = self.map.line_col(func.span);
            let file = self.di_file(func.span);
            let compile_unit = self.di_compile_unit.expect("compile unit");
            let subprogram = {
                let di = self.di.as_ref().expect("debug info enabled");
                let ty = di.create_subroutine_type(file);
                di.create_function(
                    compile_unit,
                    &func.name,
                    &func.symbol,
                    file,
                    line as u32,
                    ty,
                    false,
                )
            };
            set_subprogram(self.functions[index].0, subprogram);
            self.di_scope = Some(subprogram);
            self.di_set_location(func.span);
        }
        let params: Vec<Value> = self.functions[index].2.clone();
        let mut allocas: HashMap<LocalId, Value> = HashMap::new();
        let mut blocks: HashMap<BlockId, BasicBlock> = HashMap::new();
        for block in &func.blocks {
            let bb = self
                .ctx
                .append_block(self.functions[index].0, &format!("bb{}", block.id.0));
            blocks.insert(block.id, bb);
        }
        self.builder.position_at_end(blocks[&func.entry]);
        let frame_tag = self.builder.alloca(self.ctx.int8(), "frametag");
        // A frame with no drop-type locals never pushes cleanup
        // entries, so popping its (nonexistent) frame on return is
        // pure per-call overhead — a TLS access plus an external
        // call on every return. Skip the pop entirely then.
        let needs_cleanup_pop = func
            .params
            .iter()
            .any(|param| self.cleanup_has_entries(&param.ty))
            || func
                .locals
                .iter()
                .any(|local| self.cleanup_has_entries(&local.ty));
        for local in &func.locals {
            let ty = self.ty(&local.ty);
            let ptr = if self.is_drop_local_ty(&local.ty)
                && matches!(local.ty.deref_ref(), MirTy::Array(..))
            {
                // Large array: heap-allocate (cleanup glue frees it).
                let size = size_of_type(self.tm.data, ty) as u128;
                let align = align_of_type(self.tm.data, ty) as u128;
                let i64t = self.ctx.int64();
                let (callee, alloc_ty) = self.runtime.alloc;
                self.builder.call(
                    alloc_ty,
                    callee,
                    &[
                        self.ctx.const_int(i64t, size, false),
                        self.ctx.const_int(i64t, align, false),
                    ],
                    "largearray",
                )
            } else {
                self.builder.alloca(ty, "slot")
            };
            allocas.insert(local.id, ptr);
        }
        // Every assignment (re)registers the cleanup entry: drop-on-assign
        // emits a Drop first, which removes the old entry, so skipping
        // later assignments would leave overwritten values un-unwound on
        // panic. The runtime replaces an existing entry in O(1).
        let fat_stack_ok = self.can_stack_fat_slot(&func);
        let init_state = FnState {
            func: &func,
            llvm_fn: self.functions[index].0,
            allocas: &allocas,
            current: blocks[&func.entry],
            entry: blocks[&func.entry],
            fat_stack_ok,
        };
        for (param, value) in func.params.iter().zip(params.iter()) {
            self.builder.store(*value, allocas[&param.local]);
            if self.cleanup_has_entries(&param.ty) {
                self.cleanup_register_local(&init_state, param.local, index, frame_tag, func.span)?;
            }
        }
        for (block_pos, block) in func.blocks.iter().enumerate() {
            let mut state = FnState {
                func: &func,
                llvm_fn: self.functions[index].0,
                allocas: &allocas,
                current: blocks[&block.id],
                entry: blocks[&func.entry],
                fat_stack_ok,
            };
            self.builder.position_at_end(blocks[&block.id]);
            if self.prof_generate.is_some() {
                let key = format!("{}#{block_pos}", func.symbol);
                let counter = self.prof_counter(&key);
                self.prof_increment(counter);
            }
            for stmt in &block.stmts {
                let stmt_span = match stmt {
                    Stmt::Assign { span, .. }
                    | Stmt::Drop { span, .. }
                    | Stmt::FreeArena { span, .. }
                    | Stmt::ContractCheck { span, .. }
                    | Stmt::Assume { span, .. } => *span,
                    Stmt::Nop { .. } => func.span,
                };
                self.di_set_location(stmt_span);
                match stmt {
                    Stmt::Assign { place, value, span } => {
                        let computed = {
                            let dest_ty = self.place_ty_of(&state, place);
                            self.gen_rvalue(&mut state, value, *span, Some(&dest_ty))?
                        };
                        let addr = self.gen_place_addr(&mut state, place, *span)?;
                        self.builder.store(computed, addr);
                        // In-place container/string updates mutate the
                        // receiver and return a copy of its header; the
                        // destination temp aliases the receiver, so
                        // registering it again would double-free on unwind.
                        // `closure_cap` likewise copies a creator-owned
                        // capture into a closure-local alias.
                        let aliases_receiver = matches!(
                            value,
                            Rvalue::VecPush { .. }
                                | Rvalue::ArenaVecPush { .. }
                                | Rvalue::VecExtend { .. }
                                | Rvalue::VecWithLen { .. }
                                | Rvalue::ArenaVecWithLen { .. }
                                | Rvalue::StrPushChar { .. }
                                | Rvalue::StrPushStr { .. }
                                | Rvalue::ClosureCap { .. }
                        );
                        if let Place::Local(dest) = place
                            && self.cleanup_has_entries(&func.local_ty(*dest))
                            && !aliases_receiver
                        {
                            self.cleanup_register_local(&state, *dest, index, frame_tag, *span)?;
                        }
                    }
                    Stmt::Drop { place, span } => {
                        self.gen_drop(&mut state, place, *span)?;
                        // Only drop locals ever pushed a cleanup entry
                        // (see the assign path); removing a never-pushed
                        // local is a wasted TLS scan — and passing its
                        // address to an opaque call pins it in memory.
                        // Dropping a projection out of an aggregate also
                        // invalidates the aggregate's conservatively
                        // tracked cleanup entry; leak the rest rather than
                        // double-drop the projected value on unwind.
                        if let Place::Local(local) = place {
                            if self.cleanup_has_entries(&func.local_ty(*local)) {
                                self.cleanup_remove_local(&state, *local);
                            }
                        } else if let Some((root, path)) = self.tuple_field_path(&state, place) {
                            if !path.is_empty() {
                                self.cleanup_remove_tuple_under(&state, root, &path, *span);
                            }
                        } else {
                            let place_ty = self.place_ty_of(&state, place);
                            if self.ty_needs_drop_action(&place_ty) {
                                self.cleanup_remove_place_root(&state, place);
                            }
                        }
                    }
                    Stmt::FreeArena { local, .. } => {
                        let handle = self.gen_use(&state, *local, func.span)?;
                        let (callee, ty) = self.runtime.arena_free;
                        self.builder.call(ty, callee, &[handle], "");
                    }
                    Stmt::ContractCheck {
                        cond,
                        message,
                        span,
                    } => {
                        let panic_block = self.panic_block_static(&mut state, message, *span);
                        let ok_block = self.ctx.append_block(state.llvm_fn, "contract.ok");
                        let value = self.gen_use(&state, *cond, *span)?;
                        let zero = self.ctx.const_int(self.ctx.int1(), 0, false);
                        let is_false = self.builder.icmp(ICMP_EQ, value, zero, "contract");
                        self.builder.cond_br(is_false, panic_block, ok_block);
                        self.set_builder(&mut state, ok_block);
                    }
                    // Proved at lowering: no runtime check to emit.
                    Stmt::Assume { .. } => {}
                    Stmt::Nop { .. } => {}
                }
            }
            match &block.terminator {
                Some(Terminator::Goto(target)) => self.builder.br(blocks[target]),
                Some(Terminator::Switch {
                    value,
                    cases,
                    default,
                }) => {
                    let switch_value = self.gen_use(&state, *value, func.span)?;
                    let switch = self.builder.switch(switch_value, blocks[default]);
                    let value_ty = func.local_ty(*value);
                    for (case, target) in cases {
                        let case_value = self.const_like(&value_ty, *case as u128);
                        self.builder.add_case(switch, case_value, blocks[target]);
                    }
                }
                Some(Terminator::Return(Some(local))) => {
                    if needs_cleanup_pop {
                        self.emit_cleanup_pop_frame(frame_tag);
                    }
                    if matches!(func.ret, MirTy::Never) {
                        self.builder.unreachable();
                    } else {
                        let value = self.gen_use(&state, *local, func.span)?;
                        self.builder.ret(value);
                    }
                }
                Some(Terminator::Return(None)) => {
                    if needs_cleanup_pop {
                        self.emit_cleanup_pop_frame(frame_tag);
                    }
                    if matches!(func.ret, MirTy::Never) {
                        self.builder.unreachable();
                    } else if matches!(func.ret, MirTy::Unit) {
                        let unit_ty = self.ty(&MirTy::Unit);
                        self.builder.ret(self.ctx.undef(unit_ty));
                    } else {
                        self.builder.ret_void();
                    }
                }
                Some(Terminator::Unreachable) | None => self.builder.unreachable(),
            }
            if self.prof_weights.is_some()
                && let Some(Terminator::Switch { cases, default, .. }) = &block.terminator
            {
                let term = basic_block_terminator(blocks[&block.id]);
                let mut weights: Vec<u32> = cases
                    .iter()
                    .map(|(_, target)| self.prof_weight(&func.symbol, *target, &func))
                    .collect();
                weights.push(self.prof_weight(&func.symbol, *default, &func));
                if weights.iter().all(|weight| *weight == 0) {
                    weights.iter_mut().for_each(|weight| *weight = 1);
                }
                set_branch_weights(&self.ctx, term, &weights);
            }
        }
        self.di_scope = None;
        Ok(())
    }

    fn gen_drop(&mut self, state: &mut FnState, place: &Place, span: Span) -> Result<(), String> {
        let ty = self.place_ty_of(state, place);
        // `Box<T>` drop: run the pointee's drop (if any), then free the
        // allocation at the same align `gen_box_cast` allocated with.
        // `Box<dyn Trait>` additionally reads the vtable header
        // (drop/size/align) so the concrete type is never named here.
        if let MirTy::Adt { name, .. } = ty.deref_ref()
            && name == "Box"
        {
            let addr = self.gen_place_addr(state, place, span)?;
            let ty = ty.clone();
            return self.gen_drop_box_at(state, &ty, addr, place, span);
        }
        self.gen_drop_typed(state, &ty, place, None, span)
    }

    /// Whether dropping a value of `ty` has an action in
    /// `gen_drop`/`gen_drop_typed`: a `drop` fn, a `Box`, a container
    /// buffer to free (whose elements may themselves drop), or a
    /// large heap array. Mirrors exactly what those paths act on, so
    /// element loops skip types whose standalone drop is a no-op
    /// (scalars, `string`, small arrays, drop-less structs).
    fn ty_needs_drop_action(&mut self, ty: &MirTy) -> bool {
        // `visiting` breaks payload cycles (`enum Json { Arr(Vec<Json>) }`):
        // containers short-circuit below, but a tuple/enum payload path
        // back to the same ADT must not recurse forever.
        let mut visiting: Vec<AdtId> = Vec::new();
        self.ty_needs_drop_action_inner(ty, &mut visiting)
    }

    fn ty_needs_drop_action_inner(&mut self, ty: &MirTy, visiting: &mut Vec<AdtId>) -> bool {
        match ty.deref_ref() {
            MirTy::Adt { id, name, args } => {
                if matches!(name.as_str(), "Vec" | "Map" | "ArenaVec" | "Box")
                    || self
                        .program
                        .functions
                        .iter()
                        .any(|func| func.self_adt == Some(*id) && func.name == "drop")
                {
                    return true;
                }
                // Enums are transparent like tuples: a payload field's
                // drop is the enum's (dispatch happens in gen_drop_typed).
                if visiting.contains(id) {
                    return false;
                }
                let variant_tys: Vec<Vec<MirTy>> = self
                    .program
                    .adt(*id)
                    .filter(|def| def.kind == zyl_mir::AdtKind::Enum)
                    .map(|def| {
                        def.variants
                            .iter()
                            .map(|variant| Program::instantiate(&variant.fields, args))
                            .collect()
                    })
                    .unwrap_or_default();
                visiting.push(*id);
                let needs = variant_tys.iter().any(|tys| {
                    tys.iter()
                        .any(|elem| self.ty_needs_drop_action_inner(elem, visiting))
                });
                visiting.pop();
                needs
            }
            MirTy::Array(elem, count) => {
                let elem = elem.clone();
                let count = *count;
                let elem_llvm = self.ty(&elem);
                size_of_type(self.tm.data, elem_llvm) * count > LARGE_ARRAY_BYTES
            }
            // Tuples are transparent: an element's drop is the tuple's.
            MirTy::Tuple(elems) => elems
                .iter()
                .any(|elem| self.ty_needs_drop_action_inner(elem, visiting)),
            _ => false,
        }
    }

    /// Drop the value of `ty` stored at `addr` (a container element
    /// slot), mirroring `gen_drop` for owned locals.
    fn gen_drop_elem_at(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        addr: Value,
        place: &Place,
        span: Span,
    ) -> Result<(), String> {
        if !self.ty_needs_drop_action(ty) {
            return Ok(());
        }
        if let MirTy::Adt { name, .. } = ty.deref_ref()
            && name == "Box"
        {
            let ty = ty.clone();
            return self.gen_drop_box_at(state, &ty, addr, place, span);
        }
        self.gen_drop_typed(state, ty, place, Some(addr), span)
    }

    /// Drop the container elements in `start..end` of the buffer at
    /// `ptr` (front to back), each at `gep(elem, ptr, i)`.
    #[allow(clippy::too_many_arguments)]
    fn gen_drop_range(
        &mut self,
        state: &mut FnState,
        elem_ty: &MirTy,
        ptr: Value,
        start: Value,
        end: Value,
        place: &Place,
        span: Span,
    ) -> Result<(), String> {
        if !self.ty_needs_drop_action(elem_ty) {
            return Ok(());
        }
        let elem_ty = elem_ty.clone();
        let i64t = self.ctx.int64();
        let slot = self.entry_alloca(state, i64t, "droprange.i");
        self.builder.store(start, slot);
        let header = self.ctx.append_block(state.llvm_fn, "droprange.head");
        let body = self.ctx.append_block(state.llvm_fn, "droprange.body");
        let exit = self.ctx.append_block(state.llvm_fn, "droprange.exit");
        self.builder.br(header);
        self.set_builder(state, header);
        let i = self.builder.load(i64t, slot, "droprange.iv");
        let has = self.builder.icmp(ICMP_SLT, i, end, "droprange.has");
        self.builder.cond_br(has, body, exit);
        self.set_builder(state, body);
        let idx = self.builder.load(i64t, slot, "droprange.idx");
        let elem_llvm = self.ty(&elem_ty);
        let elem_addr = self.builder.gep(elem_llvm, ptr, &[idx], "droprange.elem");
        self.gen_drop_elem_at(state, &elem_ty, elem_addr, place, span)?;
        let next = self
            .builder
            .add(idx, self.ctx.const_int(i64t, 1, false), "droprange.next");
        self.builder.store(next, slot);
        self.builder.br(header);
        self.set_builder(state, exit);
        Ok(())
    }

    /// `Box` drop for a box value stored at `addr`: run the pointee's
    /// drop (if any), then free the allocation at the align
    /// `gen_box_cast` allocated with (16). Trait objects go through
    /// the vtable header instead.
    fn gen_drop_box_at(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        addr: Value,
        place: &Place,
        span: Span,
    ) -> Result<(), String> {
        let inner = match ty.deref_ref() {
            MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
            _ => MirTy::Error,
        };
        let agg_ty = self.ty(ty.deref_ref());
        let loaded = self.builder.load(agg_ty, addr, "boxdrop");
        let data = self.builder.extract_value(loaded, 0, "boxptr");
        let i64t = self.ctx.int64();
        match &inner {
            MirTy::Dyn { .. } => {
                let vtable = self.builder.extract_value(loaded, 1, "boxvt");
                self.gen_dyn_drop(state, data, vtable, span)?;
            }
            _ => {
                self.gen_drop_typed(state, &inner, place, Some(data), span)?;
                let size = size_of_type(self.tm.data, self.ty(&inner));
                let (callee, fn_ty) = self.runtime.free;
                self.builder.call(
                    fn_ty,
                    callee,
                    &[
                        data,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, 16, false),
                    ],
                    "boxfree",
                );
            }
        }
        Ok(())
    }

    /// Drop logic for a value of `ty` whose address is `known_addr` when
    /// given (a box's heap pointer), otherwise the address of `place`
    /// (computed lazily, only in the branches that need it).
    /// Drop generation with a recursion guard: recursive types
    /// (`enum Json { Arr(Vec<Json>) }`) would otherwise expand inline
    /// forever at compile time. Re-entering a type already being
    /// generated inline escapes to a per-type drop function (bodied with
    /// the drop glues); without a template local of that type anywhere
    /// in the program the drop is skipped, the pre-guard behavior.
    fn gen_drop_typed(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        place: &Place,
        known_addr: Option<Value>,
        span: Span,
    ) -> Result<(), String> {
        let key = ty.deref_ref().to_string();
        if self.inline_drop_stack.contains(&key) {
            let addr = match known_addr {
                Some(addr) => addr,
                None => self.gen_place_addr(state, place, span)?,
            };
            if let Some((func, fn_ty)) = self.recursive_drop_fn(ty, span)? {
                self.builder.call(fn_ty, func, &[addr], "recdrop");
            }
            return Ok(());
        }
        self.inline_drop_stack.push(key);
        let result = self.gen_drop_typed_inner(state, ty, place, known_addr, span);
        self.inline_drop_stack.pop();
        result
    }

    /// The per-type drop function for a recursive `ty`, declared on
    /// first use and bodied in `generate_drop_glues` from any program
    /// local of that type. `None` when no such local exists (the escape
    /// is then skipped rather than generated).
    fn recursive_drop_fn(
        &mut self,
        ty: &MirTy,
        span: Span,
    ) -> Result<Option<(Function, Type)>, String> {
        let key = ty.deref_ref().to_string();
        if let Some(found) = self.recursive_drop_fns.get(&key) {
            return Ok(Some(*found));
        }
        let template = self
            .program
            .functions
            .iter()
            .enumerate()
            .find_map(|(index, func)| {
                func.locals
                    .iter()
                    .find(|local| local.ty == *ty.deref_ref() || local.ty == *ty)
                    .map(|local| (index, local.id))
            });
        let Some((func_index, template_local)) = template else {
            return Ok(None);
        };
        let name = format!("zyl_drop_rec{}", self.recursive_drop_fns.len());
        let fn_ty = self.ctx.fn_ty(self.ctx.void_ty(), &[self.ctx.ptr_ty()]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let param = params.first().copied().unwrap_or_else(|| func.as_value());
        self.recursive_drop_fns.insert(key.clone(), (func, fn_ty));
        self.drop_glues.push((
            key,
            func,
            param,
            func_index,
            template_local,
            span,
            ty.deref_ref().clone(),
        ));
        Ok(Some((func, fn_ty)))
    }

    fn gen_drop_typed_inner(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        place: &Place,
        known_addr: Option<Value>,
        span: Span,
    ) -> Result<(), String> {
        let addr_of = |this: &mut Self, state: &mut FnState| -> Result<Value, String> {
            match known_addr {
                Some(addr) => Ok(addr),
                None => this.gen_place_addr(state, place, span),
            }
        };
        // Large arrays are heap-allocated (see generate_function);
        // freeing them is the whole drop. Small arrays are stack
        // slots: nothing to do.
        if let MirTy::Array(elem, count) = ty.deref_ref() {
            let elem_llvm = self.ty(elem);
            let size = size_of_type(self.tm.data, elem_llvm) * *count;
            if size > LARGE_ARRAY_BYTES {
                let addr = addr_of(self, state)?;
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let i64t = self.ctx.int64();
                let (callee, fn_ty) = self.runtime.free;
                self.builder.call(
                    fn_ty,
                    callee,
                    &[
                        addr,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                    ],
                    "arrayfree",
                );
            }
            return Ok(());
        }
        // Tuple fields are dropped front to back, each at its struct
        // offset; this is what lets `Vec<(K, V)>` (and so `HashMap`)
        // drop owned values inside their pair.
        if let MirTy::Tuple(elems) = ty.deref_ref() {
            let elems = elems.clone();
            let addr = addr_of(self, state)?;
            let tuple_llvm = self.ty(&MirTy::Tuple(elems.clone()));
            let i32t = self.ctx.int32();
            let zero = self.ctx.const_int(i32t, 0, false);
            for (index, elem) in elems.iter().enumerate() {
                if !self.ty_needs_drop_action(elem) {
                    continue;
                }
                let idx = self.ctx.const_int(i32t, index as u128, false);
                let field_addr =
                    self.builder
                        .gep(tuple_llvm, addr, &[zero, idx], "tupledrop.field");
                self.gen_drop_elem_at(state, elem, field_addr, place, span)?;
            }
            return Ok(());
        }
        // Prelude `Vec<T>` drop: free the buffer (no MIR drop fn exists).
        if let MirTy::Adt { name, args, .. } = ty.deref_ref()
            && name == "Vec"
        {
            let addr = addr_of(self, state)?;
            let agg_ty = self.ty(&ty.deref_ref().clone());
            let loaded = self.builder.load(agg_ty, addr, "vecdrop");
            let ptr = self.builder.extract_value(loaded, 0, "vecptr");
            let len = self.builder.extract_value(loaded, 1, "veclen");
            let cap = self.builder.extract_value(loaded, 2, "veccap");
            let elem_ty = args.first().cloned().unwrap_or(MirTy::Error);
            let i64t = self.ctx.int64();
            self.gen_drop_range(
                state,
                &elem_ty,
                ptr,
                self.ctx.const_int(i64t, 0, false),
                len,
                place,
                span,
            )?;
            let elem_llvm = self.ty(&elem_ty);
            let size = size_of_type(self.tm.data, elem_llvm).max(1);
            let align = align_of_type(self.tm.data, elem_llvm) as u64;
            let (callee, fn_ty) = self.runtime.vec_free;
            self.builder.call(
                fn_ty,
                callee,
                &[
                    ptr,
                    cap,
                    self.ctx.const_int(i64t, size as u128, false),
                    self.ctx.const_int(i64t, align as u128, false),
                ],
                "vecfree",
            );
            let _ = span;
            return Ok(());
        }
        // Prelude `Map<K, V>` drop: drop every key and value, then
        // free the entry buffer (`zyl_vec_free` contract, entry size
        // and align as in the `MapInsert` arm).
        if let MirTy::Adt { name, args, .. } = ty.deref_ref()
            && name == "Map"
        {
            let key_ty = args.first().cloned().unwrap_or(MirTy::Error);
            let val_ty = args.get(1).cloned().unwrap_or(MirTy::Error);
            let addr = addr_of(self, state)?;
            let agg_ty = self.ty(ty.deref_ref());
            let loaded = self.builder.load(agg_ty, addr, "mapdrop");
            let keys = self.builder.extract_value(loaded, 0, "mapkeys");
            let values = self.builder.extract_value(loaded, 1, "mapvalues");
            let len = self.builder.extract_value(loaded, 2, "maplen");
            let key_llvm = self.ty(&key_ty);
            let val_llvm = self.ty(&val_ty);
            let key_size = size_of_type(self.tm.data, key_llvm);
            let val_size = size_of_type(self.tm.data, val_llvm);
            let key_align = align_of_type(self.tm.data, key_llvm) as u64;
            let val_align = align_of_type(self.tm.data, val_llvm) as u64;
            if self.ty_needs_drop_action(&key_ty) || self.ty_needs_drop_action(&val_ty) {
                let i64t = self.ctx.int64();
                let i8t = self.ctx.int8();
                let key_stride = key_size.max(1);
                let val_stride = val_size.max(1);
                let slot = self.entry_alloca(state, i64t, "mapdrop.i");
                self.builder.store(self.ctx.const_int(i64t, 0, false), slot);
                let header = self.ctx.append_block(state.llvm_fn, "mapdrop.head");
                let body = self.ctx.append_block(state.llvm_fn, "mapdrop.body");
                let exit = self.ctx.append_block(state.llvm_fn, "mapdrop.exit");
                self.builder.br(header);
                self.set_builder(state, header);
                let i = self.builder.load(i64t, slot, "mapdrop.iv");
                let has = self.builder.icmp(ICMP_SLT, i, len, "mapdrop.has");
                self.builder.cond_br(has, body, exit);
                self.set_builder(state, body);
                let idx = self.builder.load(i64t, slot, "mapdrop.idx");
                let key_off = self.builder.mul(
                    idx,
                    self.ctx.const_int(i64t, key_stride as u128, false),
                    "mapdrop.keyoff",
                );
                let val_off = self.builder.mul(
                    idx,
                    self.ctx.const_int(i64t, val_stride as u128, false),
                    "mapdrop.valoff",
                );
                let key_addr = self.builder.gep(i8t, keys, &[key_off], "mapdrop.key");
                let val_addr = self.builder.gep(i8t, values, &[val_off], "mapdrop.val");
                self.gen_drop_elem_at(state, &key_ty, key_addr, place, span)?;
                self.gen_drop_elem_at(state, &val_ty, val_addr, place, span)?;
                let next =
                    self.builder
                        .add(idx, self.ctx.const_int(i64t, 1, false), "mapdrop.next");
                self.builder.store(next, slot);
                self.builder.br(header);
                self.set_builder(state, exit);
            }
            let i64t = self.ctx.int64();
            let (callee, fn_ty) = self.runtime.map_free;
            self.builder.call(
                fn_ty,
                callee,
                &[
                    addr,
                    self.ctx.const_int(i64t, key_size as u128, false),
                    self.ctx.const_int(i64t, key_align as u128, false),
                    self.ctx.const_int(i64t, val_size as u128, false),
                    self.ctx.const_int(i64t, val_align as u128, false),
                ],
                "mapfree",
            );
            return Ok(());
        }
        // Prelude `ArenaVec<T>` drop: drop the elements; the buffer
        // stays in the arena (freed wholesale at block end).
        if let MirTy::Adt { name, args, .. } = ty.deref_ref()
            && name == "ArenaVec"
        {
            let elem_ty = args.first().cloned().unwrap_or(MirTy::Error);
            let addr = addr_of(self, state)?;
            let agg_ty = self.ty(ty.deref_ref());
            let loaded = self.builder.load(agg_ty, addr, "avecdrop");
            let ptr = self.builder.extract_value(loaded, 1, "avecptr");
            let len = self.builder.extract_value(loaded, 2, "aveclen");
            let i64t = self.ctx.int64();
            self.gen_drop_range(
                state,
                &elem_ty,
                ptr,
                self.ctx.const_int(i64t, 0, false),
                len,
                place,
                span,
            )?;
            return Ok(());
        }
        // Enum payloads: dispatch on the tag and drop the live variant's
        // payload fields front to back. An enum with its own `drop` fn
        // keeps the user-responsible path below (rule 6).
        if let MirTy::Adt { id, args, .. } = ty.deref_ref().clone()
            && self
                .program
                .adt(id)
                .is_some_and(|def| def.kind == zyl_mir::AdtKind::Enum)
            && !self
                .program
                .functions
                .iter()
                .any(|func| func.self_adt == Some(id) && func.name == "drop")
        {
            let variant_tys: Vec<Vec<MirTy>> = self
                .program
                .adt(id)
                .map(|def| {
                    def.variants
                        .iter()
                        .map(|variant| Program::instantiate(&variant.fields, &args))
                        .collect()
                })
                .unwrap_or_default();
            if variant_tys
                .iter()
                .any(|tys| tys.iter().any(|elem| self.ty_needs_drop_action(elem)))
            {
                let addr = addr_of(self, state)?;
                let enum_ty = self.ty(ty.deref_ref());
                let tag = self.builder.load(self.ctx.int8(), addr, "enumdrop.tag");
                let exit = self.ctx.append_block(state.llvm_fn, "enumdrop.exit");
                let switch = self.builder.switch(tag, exit);
                let i32t = self.ctx.int32();
                let zero = self.ctx.const_int(i32t, 0, false);
                let one = self.ctx.const_int(i32t, 1, false);
                for (variant, tys) in variant_tys.iter().enumerate() {
                    if !tys.iter().any(|elem| self.ty_needs_drop_action(elem)) {
                        continue;
                    }
                    let body = self.ctx.append_block(state.llvm_fn, "enumdrop.body");
                    self.builder.add_case(
                        switch,
                        self.ctx.const_int(self.ctx.int8(), variant as u128, false),
                        body,
                    );
                    self.set_builder(state, body);
                    let payload_ptr =
                        self.builder
                            .gep(enum_ty, addr, &[zero, one], "enumdrop.payload");
                    let payload_ty = self.ty(&MirTy::Tuple(tys.clone()));
                    for (index, elem) in tys.iter().enumerate() {
                        if !self.ty_needs_drop_action(elem) {
                            continue;
                        }
                        let idx = self.ctx.const_int(i32t, index as u128, false);
                        let field_addr = self.builder.gep(
                            payload_ty,
                            payload_ptr,
                            &[zero, idx],
                            "enumdrop.field",
                        );
                        self.gen_drop_elem_at(state, elem, field_addr, place, span)?;
                    }
                    self.builder.br(exit);
                }
                self.set_builder(state, exit);
            }
            return Ok(());
        }
        let Some((adt, _)) = ty.deref_ref().adt() else {
            return Ok(());
        };
        let Some(drop_index) = self
            .program
            .functions
            .iter()
            .position(|func| func.self_adt == Some(adt) && func.name == "drop")
        else {
            return Ok(());
        };
        let addr = addr_of(self, state)?;
        let self_param_ty = self.program.functions[drop_index]
            .params
            .first()
            .map(|param| param.ty.clone())
            .unwrap_or_else(|| ty.clone());
        let value = if matches!(self_param_ty, MirTy::Ref { .. }) {
            addr
        } else {
            let llvm_ty = self.ty(ty);
            self.builder.load(llvm_ty, addr, "dropval")
        };
        let (func, fn_ty) = (self.functions[drop_index].0, self.functions[drop_index].1);
        self.builder.call(fn_ty, func, &[value], "dropcall");
        Ok(())
    }

    /// Drop a trait-object allocation through its vtable header:
    /// slot 0 is the concrete `Drop::drop(&mut self)` instance (null
    /// when the concrete type has none), slots 1/2 are the allocation
    /// size/align recorded at vtable creation.
    fn gen_dyn_drop(
        &mut self,
        state: &mut FnState,
        data: Value,
        vtable: Value,
        span: Span,
    ) -> Result<(), String> {
        let _ = span;
        let ptr = self.ctx.ptr_ty();
        let i64t = self.ctx.int64();
        let slot = |this: &mut Self, index: u128| -> Value {
            let idx = this.ctx.const_int(i64t, index, false);
            let addr = this.builder.gep(ptr, vtable, &[idx], "drop_hdr");
            this.builder.load(ptr, addr, "drop_hdr_v")
        };
        let drop_fn = slot(self, 0);
        let size_bits = slot(self, 1);
        let size = self.builder.ptrtoint(size_bits, i64t, "dynsize");
        let align_bits = slot(self, 2);
        let align = self.builder.ptrtoint(align_bits, i64t, "dynalign");
        let null = self.ctx.null_ptr(ptr);
        let has_drop = self.builder.icmp(ICMP_NE, drop_fn, null, "dynhasdrop");
        let call_block = self.ctx.append_block(state.llvm_fn, "dyndrop.call");
        let join_block = self.ctx.append_block(state.llvm_fn, "dyndrop.join");
        self.builder.cond_br(has_drop, call_block, join_block);
        self.set_builder(state, call_block);
        let fn_ty = self.ctx.fn_ty(self.ctx.void_ty(), &[ptr]);
        self.builder
            .call_value(fn_ty, drop_fn, &[data], "dyndropcall");
        self.builder.br(join_block);
        self.set_builder(state, join_block);
        let (callee, free_ty) = self.runtime.free;
        self.builder
            .call(free_ty, callee, &[data, size, align], "dynfree");
        Ok(())
    }

    fn const_like(&mut self, ty: &MirTy, value: u128) -> Value {
        let llvm_ty = self.ty(ty);
        self.ctx.const_int(llvm_ty, value, ty.is_signed())
    }

    fn gen_use(&mut self, state: &FnState, local: LocalId, _span: Span) -> Result<Value, String> {
        let ty = self.ty(&state.func.local_ty(local));
        Ok(self.builder.load(ty, state.allocas[&local], "use"))
    }

    fn set_builder(&mut self, state: &mut FnState, block: BasicBlock) {
        self.builder.position_at_end(block);
        state.current = block;
    }

    fn location(&self, span: Span) -> (String, i64, i64) {
        let (line, col) = if span.file.0 as usize <= self.map.len() && !self.map.is_empty() {
            self.map.line_col(span)
        } else {
            (1, 1)
        };
        let file = if self.map.len() > (span.file.0 as usize) {
            self.map.name(span).to_string()
        } else {
            String::new()
        };
        (file, line as i64, col as i64)
    }

    fn string_global(&mut self, bytes: &[u8]) -> Value {
        let key = String::from_utf8_lossy(bytes).into_owned();
        if let Some(existing) = self.globals.get(&key) {
            return *existing;
        }
        let arr_ty = self.ctx.array_ty(self.ctx.int8(), bytes.len() as u64);
        let name = format!("str{}", self.globals.len());
        let global = self.module.declare_global(arr_ty, &name);
        let init = self.ctx.const_string(bytes);
        self.module.set_initializer(global, init);
        self.globals.insert(key, global);
        global
    }

    fn global_str_ptr(&mut self, text: &str) -> (Value, i64) {
        let global = self.string_global(text.as_bytes());
        let ptr = const_bitcast(global, self.ctx.ptr_ty());
        (ptr, text.len() as i64)
    }

    fn panic_block_static(&mut self, state: &mut FnState, message: &str, span: Span) -> BasicBlock {
        let (file, line, col) = self.location(span);
        // Blocks are per-function: the same clause checked at entry and
        // at a strict call site must not share one block.
        let key = format!("static|{:p}|{message}|{file}|{line}|{col}", state.llvm_fn.0);
        if let Some(block) = self.panic_blocks.get(&key) {
            return *block;
        }
        let block = self.ctx.append_block(state.llvm_fn, "panic");
        self.panic_blocks.insert(key, block);
        let saved = state.current;
        self.builder.position_at_end(block);
        self.emit_cleanup_unwind();
        let (file_ptr, file_len) = self.global_str_ptr(&file);
        let (msg_ptr, msg_len) = self.global_str_ptr(message);
        let i64t = self.ctx.int64();
        let args = [
            file_ptr,
            self.ctx.const_int(i64t, file_len as u128, false),
            self.ctx.const_int(i64t, line as u128, false),
            self.ctx.const_int(i64t, col as u128, false),
            msg_ptr,
            self.ctx.const_int(i64t, msg_len as u128, false),
        ];
        self.builder
            .call(self.runtime.panic.1, self.runtime.panic.0, &args, "panic");
        self.builder.unreachable();
        self.builder.position_at_end(saved);
        block
    }

    fn check_bounds(&mut self, state: &mut FnState, index: Value, len: Value, span: Span) {
        let (file, line, col) = self.location(span);
        let key = format!("bounds|{:p}|{file}|{line}|{col}", state.llvm_fn.0);
        let panic_block = if let Some(block) = self.panic_blocks.get(&key) {
            *block
        } else {
            let block = self.ctx.append_block(state.llvm_fn, "panic.bounds");
            self.panic_blocks.insert(key.clone(), block);
            let saved = state.current;
            self.builder.position_at_end(block);
            self.emit_cleanup_unwind();
            let (file_ptr, file_len) = self.global_str_ptr(&file);
            let i64t = self.ctx.int64();
            let args = [
                index,
                len,
                file_ptr,
                self.ctx.const_int(i64t, file_len as u128, false),
                self.ctx.const_int(i64t, line as u128, false),
                self.ctx.const_int(i64t, col as u128, false),
            ];
            self.builder.call(
                self.runtime.panic_bounds.1,
                self.runtime.panic_bounds.0,
                &args,
                "panic.bounds",
            );
            self.builder.unreachable();
            self.builder.position_at_end(saved);
            block
        };
        let ok_block = self.ctx.append_block(state.llvm_fn, "bounds.ok");
        let cond = self.builder.icmp(ICMP_ULT, index, len, "inbounds");
        self.builder.cond_br(cond, ok_block, panic_block);
        self.set_builder(state, ok_block);
    }

    /// Address of the struct value at `place`, loading through one
    /// reference level when the place type is a reference (method
    /// receivers like `&mut self` are stored as pointers).
    fn deref_place_addr(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<Value, String> {
        let addr = self.gen_place_addr(state, place, span)?;
        if matches!(self.place_ty_of(state, place), MirTy::Ref { .. }) {
            Ok(self.builder.load(self.ctx.ptr_ty(), addr, "derefbase"))
        } else {
            Ok(addr)
        }
    }

    /// Address of struct field `index` of the aggregate at `addr`.
    fn field_addr(&mut self, ty: &MirTy, addr: Value, index: usize) -> Value {
        let agg_ty = self.ty(ty);
        let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
        let idx = self.ctx.const_int(self.ctx.int32(), index as u128, false);
        self.builder.gep(agg_ty, addr, &[zero, idx], "field")
    }

    /// Raw handle pointer (field 0) of a `JoinHandle`/`Receiver`-shaped
    /// place, for runtime probe calls.
    fn handle_raw(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<Value, String> {
        let place_ty = self.place_ty_of(state, place).deref_ref().clone();
        let addr = self.deref_place_addr(state, place, span)?;
        let ptr_ty_mir = MirTy::RawPtr {
            mutable: false,
            inner: Box::new(MirTy::Unit),
        };
        Ok(self.load_field(&place_ty, addr, 0, &ptr_ty_mir))
    }

    /// Load struct field `index` (LLVM type `field_ty`) from `addr`.
    fn load_field(&mut self, ty: &MirTy, addr: Value, index: usize, field_ty: &MirTy) -> Value {
        let field_addr = self.field_addr(ty, addr, index);
        let llvm = self.ty(field_ty);
        self.builder.load(llvm, field_addr, "fieldload")
    }

    /// Adapter `(ctx: ptr) -> ptr` for thread spawn: allocates a
    /// result slot, calls the closure object, stores the result.
    fn spawn_adapter(
        &mut self,
        state: &mut FnState,
        closure_ty: &MirTy,
        captures: Option<&[(LocalId, MirTy)]>,
        span: Span,
    ) -> Result<(Function, Type), String> {
        // `env_drop` adapters drop the env captures and free the env
        // after the task function returns; they are keyed by the
        // capture types (locals only matter for drop generation).
        let key = match captures {
            Some(caps) => {
                let tys: Vec<String> = caps.iter().map(|(_, ty)| ty.to_string()).collect();
                format!("spawn|{closure_ty}|envdrop:{}", tys.join(","))
            }
            None => format!("spawn|{closure_ty}"),
        };
        if let Some(found) = self.map_cmps.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_cmps.len();
        let name = format!("zylspawn{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let fn_ty = self.ctx.fn_ty(ptr, &[ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let (ret_ty, param_tys) = match closure_ty {
            MirTy::Fn(params, ret) => {
                let param_llvms: Vec<Type> = params.iter().map(|param| self.ty(param)).collect();
                (self.ty(ret), param_llvms)
            }
            _ => (self.ctx.int64(), Vec::new()),
        };
        let head_ty = self.ctx.struct_ty(&[ptr]);
        let loaded = self.builder.load(head_ty, params[0], "spawnobj");
        let fn_ptr = self.builder.extract_value(loaded, 0, "spawnfn");
        let size = size_of_type(self.tm.data, ret_ty).max(1);
        let align = align_of_type(self.tm.data, ret_ty) as u64;
        let i64t = self.ctx.int64();
        let (alloc_fn, alloc_ty) = self.runtime.alloc;
        let slot = self.builder.call(
            alloc_ty,
            alloc_fn,
            &[
                self.ctx.const_int(i64t, size as u128, false),
                self.ctx.const_int(i64t, align as u128, false),
            ],
            "spawnslot",
        );
        let mut call_params = vec![ptr];
        call_params.extend(param_tys.iter().copied());
        let call_ty = self.ctx.fn_ty(ret_ty, &call_params);
        // The adapter is called with only the closure object; user
        // parameters (none for spawn) would be undef here.
        let mut call_args = vec![params[0]];
        for param_llvm in &param_tys {
            call_args.push(self.ctx.undef(*param_llvm));
        }
        let result = self
            .builder
            .call_value(call_ty, fn_ptr, &call_args, "spawncall");
        self.builder.store(result, slot);
        if let Some(caps) = captures {
            // The env owns its captures (lowering suppressed the
            // creator frame's drops): drop each field, then free
            // the env allocation at its MakeClosure size/align.
            let mut cap_llvms = vec![ptr];
            for (_, ty) in caps {
                cap_llvms.push(self.ty(ty));
            }
            let env_ty = self.ctx.struct_ty(&cap_llvms);
            let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
            let mut ast = FnState {
                func: state.func,
                llvm_fn: func,
                allocas: state.allocas,
                current: entry,
                entry,
                fat_stack_ok: false,
            };
            for (index, (cap_local, cap_ty)) in caps.iter().enumerate() {
                // `&`/`&mut` captures: the env owns the reference,
                // not the pointee — the creator frame owns that drop.
                if matches!(cap_ty, MirTy::Ref { .. }) {
                    continue;
                }
                let idx = self
                    .ctx
                    .const_int(self.ctx.int32(), (index + 1) as u128, false);
                let field_addr = self
                    .builder
                    .gep(env_ty, params[0], &[zero, idx], "envdrop.field");
                self.gen_drop_typed(
                    &mut ast,
                    cap_ty,
                    &Place::Local(*cap_local),
                    Some(field_addr),
                    span,
                )?;
            }
            let env_size = size_of_type(self.tm.data, env_ty);
            let env_align = align_of_type(self.tm.data, env_ty) as u64;
            let (free_fn, free_ty) = self.runtime.free;
            self.builder.call(
                free_ty,
                free_fn,
                &[
                    params[0],
                    self.ctx.const_int(i64t, env_size as u128, false),
                    self.ctx.const_int(i64t, env_align as u128, false),
                ],
                "envdrop.free",
            );
        }
        self.builder.ret(slot);
        self.builder.position_at_end(saved);
        self.map_cmps.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    /// Shared spawn implementation: returns the runtime handle value.
    fn gen_thread_spawn(
        &mut self,
        state: &mut FnState,
        closure: LocalId,
        env_drop: bool,
        span: Span,
    ) -> Result<Value, String> {
        let closure_ty = state.func.local_ty(closure);
        let obj = self.gen_use(state, closure, span)?;
        // Locate the MakeClosure that built this closure in the
        // same function (slot + captures). Poll spawns need it for
        // the state layout; env-drop adapters for capture types.
        let site: Option<(usize, Vec<(LocalId, MirTy)>)> = {
            let mut found = None;
            'outer: for block in &state.func.blocks {
                for stmt in &block.stmts {
                    if let Stmt::Assign {
                        place: Place::Local(id),
                        value:
                            Rvalue::MakeClosure {
                                func: slot,
                                captures,
                            },
                        ..
                    } = stmt
                        && *id == closure
                    {
                        found = Some((
                            *slot,
                            captures
                                .iter()
                                .map(|cap| (*cap, state.func.local_ty(*cap)))
                                .collect(),
                        ));
                        break 'outer;
                    }
                }
            }
            found
        };
        if let Some((slot, caps)) = &site
            && let Some(info) = self.program.poll_infos.get(slot).cloned()
        {
            if env_drop {
                for (cap, _) in caps {
                    self.cleanup_remove_local(state, *cap);
                }
            }
            return self.gen_poll_spawn(state, &closure_ty, obj, &info, caps, env_drop, span);
        }
        // With `env_drop`, the capture types come from the
        // MakeClosure that built this closure in the same function
        // (lowering only sets the flag when it found that site).
        let captures: Option<Vec<(LocalId, MirTy)>> = if env_drop {
            let mut found = None;
            'outer: for block in &state.func.blocks {
                for stmt in &block.stmts {
                    if let Stmt::Assign {
                        place: Place::Local(id),
                        value: Rvalue::MakeClosure { captures, .. },
                        ..
                    } = stmt
                        && *id == closure
                    {
                        found = Some(
                            captures
                                .iter()
                                .map(|cap| (*cap, state.func.local_ty(*cap)))
                                .collect(),
                        );
                        break 'outer;
                    }
                }
            }
            found
        } else {
            None
        };
        if env_drop && let Some(caps) = &captures {
            for (cap, _) in caps {
                self.cleanup_remove_local(state, *cap);
            }
        }
        let (adapter, _adapter_ty) =
            self.spawn_adapter(state, &closure_ty, captures.as_deref(), span)?;
        let (spawn_fn, spawn_ty) = self.runtime.thread_spawn;
        Ok(self.builder.call(
            spawn_ty,
            spawn_fn,
            &[adapter.as_value(), obj],
            "threadspawn",
        ))
    }

    /// Drop glue for a poll state: drop env-owned capture fields
    /// (when `env_drop`), then free the state allocation. Runs on
    /// the task thread after Ready, before the done flag is set.
    fn poll_drop_glue(
        &mut self,
        state: &mut FnState,
        info: &zyl_mir::PollInfo,
        caps: Option<&[(LocalId, MirTy)]>,
        span: Span,
    ) -> Result<(Function, Type), String> {
        let key = format!("polldrop|{}|{}", info.state_adt.0, caps.is_some());
        if let Some(found) = self.map_cmps.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_cmps.len();
        let name = format!("zylpolldrop{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let fn_ty = self.ctx.fn_ty(self.ctx.void_ty(), &[ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let def = self.program.adts[info.state_adt.0 as usize].clone();
        let field_llvms: Vec<Type> = def.fields.iter().map(|f| self.ty(&f.ty)).collect();
        let state_ty = self.ctx.struct_ty(&field_llvms);
        if let Some(caps) = caps {
            let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
            let mut ast = FnState {
                func: state.func,
                llvm_fn: func,
                allocas: state.allocas,
                current: entry,
                entry,
                fat_stack_ok: false,
            };
            for (index, (cap_local, cap_ty)) in caps.iter().enumerate() {
                if matches!(cap_ty, MirTy::Ref { .. }) {
                    continue;
                }
                let idx = self.ctx.const_int(self.ctx.int32(), index as u128, false);
                let field_addr =
                    self.builder
                        .gep(state_ty, params[0], &[zero, idx], "polldrop.field");
                self.gen_drop_typed(
                    &mut ast,
                    cap_ty,
                    &Place::Local(*cap_local),
                    Some(field_addr),
                    span,
                )?;
            }
        }
        let size = size_of_type(self.tm.data, state_ty);
        let align = align_of_type(self.tm.data, state_ty) as u64;
        let i64t = self.ctx.int64();
        let (free_fn, free_ty) = self.runtime.free;
        self.builder.call(
            free_ty,
            free_fn,
            &[
                params[0],
                self.ctx.const_int(i64t, size as u128, false),
                self.ctx.const_int(i64t, align as u128, false),
            ],
            "polldrop.free",
        );
        self.builder.ret_void();
        self.builder.position_at_end(saved);
        self.map_cmps.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    /// Spawn a poll-transformed async clone natively: allocate the
    /// state struct, copy captures out of the closure env, zero
    /// discriminant/deadline, and hand off to `zyl_poll_spawn`.
    #[allow(clippy::too_many_arguments)]
    fn gen_poll_spawn(
        &mut self,
        state: &mut FnState,
        closure_ty: &MirTy,
        obj: Value,
        info: &zyl_mir::PollInfo,
        caps: &[(LocalId, MirTy)],
        env_drop: bool,
        span: Span,
    ) -> Result<Value, String> {
        let ptr = self.ctx.ptr_ty();
        let i64t = self.ctx.int64();
        let def = self.program.adts[info.state_adt.0 as usize].clone();
        let field_llvms: Vec<Type> = def.fields.iter().map(|f| self.ty(&f.ty)).collect();
        let state_ty = self.ctx.struct_ty(&field_llvms);
        let size = size_of_type(self.tm.data, state_ty);
        let align = align_of_type(self.tm.data, state_ty) as u64;
        let (alloc_fn, alloc_ty) = self.runtime.alloc;
        let state_ptr = self.builder.call(
            alloc_ty,
            alloc_fn,
            &[
                self.ctx.const_int(i64t, size as u128, false),
                self.ctx.const_int(i64t, align as u128, false),
            ],
            "pollstate",
        );
        // Poll fn pointer is env field 0 (transform keeps the index).
        let head_ty = self.ctx.struct_ty(&[ptr]);
        let loaded = self.builder.load(head_ty, obj, "pollobj");
        let fn_ptr = self.builder.extract_value(loaded, 0, "pollfn");
        // Copy captures env -> state.
        let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
        let mut env_llvms = vec![ptr];
        for (_, ty) in caps {
            env_llvms.push(self.ty(ty));
        }
        let env_ty = self.ctx.struct_ty(&env_llvms);
        for (index, (_, cap_ty)) in caps.iter().enumerate() {
            let src_idx = self
                .ctx
                .const_int(self.ctx.int32(), (index + 1) as u128, false);
            let src = self
                .builder
                .gep(env_ty, obj, &[zero, src_idx], "pollcap.src");
            let cap_llvm = self.ty(cap_ty);
            let value = self.builder.load(cap_llvm, src, "pollcap");
            let dst_idx = self.ctx.const_int(self.ctx.int32(), index as u128, false);
            let dst = self
                .builder
                .gep(state_ty, state_ptr, &[zero, dst_idx], "pollcap.dst");
            self.builder.store(value, dst);
        }
        // Zero discriminant + deadline (result/live fields are
        // written before any read by construction of the transform).
        for field in [info.disc_field, info.deadline_field] {
            let idx = self.ctx.const_int(self.ctx.int32(), field as u128, false);
            let dst = self
                .builder
                .gep(state_ty, state_ptr, &[zero, idx], "pollzero");
            self.builder.store(self.ctx.const_int(i64t, 0, false), dst);
        }
        let result_idx = self
            .ctx
            .const_int(self.ctx.int32(), info.result_field as u128, false);
        let result_ptr = self
            .builder
            .gep(state_ty, state_ptr, &[zero, result_idx], "pollresult");
        let ret_ty = match closure_ty {
            MirTy::Fn(_, ret) => (**ret).clone(),
            _ => MirTy::Error,
        };
        let ret_llvm = self.ty(&ret_ty);
        let result_size = size_of_type(self.tm.data, ret_llvm).max(1);
        let result_align = align_of_type(self.tm.data, ret_llvm) as u64;
        let result_slot = self.builder.call(
            alloc_ty,
            alloc_fn,
            &[
                self.ctx.const_int(i64t, result_size as u128, false),
                self.ctx.const_int(i64t, result_align as u128, false),
            ],
            "pollslot",
        );
        let glue_caps: Option<Vec<(LocalId, MirTy)>> =
            if env_drop { Some(caps.to_vec()) } else { None };
        let (glue, _glue_ty) = self.poll_drop_glue(state, info, glue_caps.as_deref(), span)?;
        let deadline_idx = self
            .ctx
            .const_int(self.ctx.int32(), info.deadline_field as u128, false);
        let deadline_ptr =
            self.builder
                .gep(state_ty, state_ptr, &[zero, deadline_idx], "polldeadline");
        let (spawn_fn, spawn_ty) = self.runtime.poll_spawn;
        Ok(self.builder.call(
            spawn_ty,
            spawn_fn,
            &[
                fn_ptr,
                state_ptr,
                result_ptr,
                result_slot,
                self.ctx.const_int(i64t, result_size as u128, false),
                glue.as_value(),
                deadline_ptr,
            ],
            "pollspawn",
        ))
    }

    fn checker_adts_vec_ty(&self, elem: &MirTy) -> Option<MirTy> {
        self.program
            .adts
            .iter()
            .find(|def| def.name == "Vec")
            .map(|def| MirTy::Adt {
                id: def.id,
                name: "Vec".to_string(),
                args: vec![elem.clone()],
            })
    }

    fn checker_adts_handle_ty(&self, elem: &MirTy) -> Option<MirTy> {
        self.program
            .adts
            .iter()
            .find(|def| def.name == "JoinHandle")
            .map(|def| MirTy::Adt {
                id: def.id,
                name: "JoinHandle".to_string(),
                args: vec![elem.clone()],
            })
    }

    /// Push `value` (of `elem_ty`) onto the Vec triple at `vec_addr`
    /// (in memory), updating the triple in place.
    fn vec_push_at(
        &mut self,
        state: &mut FnState,
        vec_addr: Value,
        elem_ty: &MirTy,
        value: Value,
        span: Span,
    ) -> Result<(), String> {
        let vec_ty = self.checker_adts_vec_ty(elem_ty).ok_or("missing Vec adt")?;
        let ptr_mir = MirTy::RawPtr {
            mutable: false,
            inner: Box::new(MirTy::Unit),
        };
        let cur_ptr = self.load_field(&vec_ty, vec_addr, 0, &ptr_mir);
        let len = self.load_field(&vec_ty, vec_addr, 1, &MirTy::Int);
        let cap = self.load_field(&vec_ty, vec_addr, 2, &MirTy::Int);
        let elem_llvm = self.ty(elem_ty);
        let size = size_of_type(self.tm.data, elem_llvm).max(1);
        let align = align_of_type(self.tm.data, elem_llvm) as u64;
        let i64t = self.ctx.int64();
        let cap_slot = self.entry_alloca(state, i64t, "pushcap");
        self.builder.store(cap, cap_slot);
        let needed = self
            .builder
            .add(len, self.ctx.const_int(i64t, 1, false), "pushneed");
        let (ensure_fn, ensure_ty) = self.runtime.vec_ensure;
        let new_ptr = self.builder.call(
            ensure_ty,
            ensure_fn,
            &[
                cur_ptr,
                len,
                cap,
                self.ctx.const_int(i64t, size as u128, false),
                self.ctx.const_int(i64t, align as u128, false),
                needed,
                cap_slot,
            ],
            "pushensure",
        );
        let new_cap = self.builder.load(i64t, cap_slot, "pushcapv");
        let dst = self.builder.gep(elem_llvm, new_ptr, &[len], "pushdst");
        self.builder.store(value, dst);
        let new_len = self
            .builder
            .add(len, self.ctx.const_int(i64t, 1, false), "pushlen");
        let ptr_field = self.field_addr(&vec_ty, vec_addr, 0);
        let len_field = self.field_addr(&vec_ty, vec_addr, 1);
        let cap_field = self.field_addr(&vec_ty, vec_addr, 2);
        self.builder.store(new_ptr, ptr_field);
        self.builder.store(new_len, len_field);
        self.builder.store(new_cap, cap_field);
        let _ = span;
        Ok(())
    }

    /// Join every handle in the nursery at `nursery_addr`, collecting
    /// results into a fresh Vec when `dest` is a Vec type (join_all);
    /// with `collect=false` results are freed (cancel path).
    fn nursery_join_loop(
        &mut self,
        state: &mut FnState,
        nursery_ty: &MirTy,
        nursery_addr: Value,
        dest_ty: &MirTy,
        elem_ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        let collect = matches!(dest_ty, MirTy::Adt { name, .. } if name == "Vec");
        let vec_ty = self.checker_adts_vec_ty(elem_ty).ok_or("missing Vec adt")?;
        let handle_ty = self
            .checker_adts_handle_ty(elem_ty)
            .ok_or("missing JoinHandle adt")?;
        let vec_addr = self.field_addr(nursery_ty, nursery_addr, 0);
        let ptr_mir = MirTy::RawPtr {
            mutable: false,
            inner: Box::new(MirTy::Unit),
        };
        let handles_ptr = self.load_field(&vec_ty, vec_addr, 0, &ptr_mir);
        let handles_len = self.load_field(&vec_ty, vec_addr, 1, &MirTy::Int);
        let i64t = self.ctx.int64();
        let handle_llvm = self.ty(&handle_ty);
        let elem_llvm = self.ty(elem_ty);
        let handle_size = size_of_type(self.tm.data, handle_llvm).max(1);
        let elem_size = size_of_type(self.tm.data, elem_llvm).max(1);
        let elem_align = align_of_type(self.tm.data, elem_llvm) as u64;
        // Result vec slots.
        let res_ptr_slot = self.entry_alloca(state, self.ctx.ptr_ty(), "joinresptr");
        self.builder
            .store(self.ctx.null_ptr(self.ctx.ptr_ty()), res_ptr_slot);
        let res_len_slot = self.entry_alloca(state, i64t, "joinreslen");
        self.builder
            .store(self.ctx.const_int(i64t, 0, false), res_len_slot);
        let res_cap_slot = self.entry_alloca(state, i64t, "joinrescap");
        self.builder
            .store(self.ctx.const_int(i64t, 0, false), res_cap_slot);
        let i_slot = self.entry_alloca(state, i64t, "joini");
        self.builder
            .store(self.ctx.const_int(i64t, 0, false), i_slot);
        let header = self.ctx.append_block(state.llvm_fn, "nurseryjoin.header");
        let body = self.ctx.append_block(state.llvm_fn, "nurseryjoin.body");
        let exit = self.ctx.append_block(state.llvm_fn, "nurseryjoin.exit");
        self.builder.br(header);
        self.builder.position_at_end(header);
        let i_val = self.builder.load(i64t, i_slot, "joini_v");
        let has_more = self.builder.icmp(ICMP_ULT, i_val, handles_len, "join_more");
        self.builder.cond_br(has_more, body, exit);
        self.builder.position_at_end(body);
        let handle_ptr = self
            .builder
            .gep(handle_llvm, handles_ptr, &[i_val], "joinhandle");
        let handle_llvm2 = self.ty(&handle_ty);
        let handle_agg = self.builder.load(handle_llvm2, handle_ptr, "joinhandlev");
        let raw = self.builder.extract_value(handle_agg, 0, "joinraw");
        let (join_fn, join_ty) = self.runtime.thread_join;
        let slot = self.builder.call(join_ty, join_fn, &[raw], "joinresult");
        let result = self.builder.load(elem_llvm, slot, "joinresv");
        if collect {
            let cur_ptr = self
                .builder
                .load(self.ctx.ptr_ty(), res_ptr_slot, "joinresp");
            let res_len = self.builder.load(i64t, res_len_slot, "joinresl");
            let res_cap = self.builder.load(i64t, res_cap_slot, "joinresc");
            let (ensure_fn, ensure_ty) = self.runtime.vec_ensure;
            let needed = self
                .builder
                .add(res_len, self.ctx.const_int(i64t, 1, false), "joinneed");
            let new_ptr = self.builder.call(
                ensure_ty,
                ensure_fn,
                &[
                    cur_ptr,
                    res_len,
                    res_cap,
                    self.ctx.const_int(i64t, elem_size as u128, false),
                    self.ctx.const_int(i64t, elem_align as u128, false),
                    needed,
                    res_cap_slot,
                ],
                "joinensure",
            );
            let dst = self
                .builder
                .gep(elem_llvm, new_ptr, &[res_len], "joinresdst");
            self.builder.store(result, dst);
            self.builder.store(new_ptr, res_ptr_slot);
            self.builder.store(
                self.builder
                    .add(res_len, self.ctx.const_int(i64t, 1, false), "joinresinc"),
                res_len_slot,
            );
        }
        let (free_fn, free_ty) = self.runtime.free;
        self.builder.call(
            free_ty,
            free_fn,
            &[
                slot,
                self.ctx.const_int(i64t, elem_size as u128, false),
                self.ctx.const_int(i64t, elem_align as u128, false),
            ],
            "",
        );
        let _ = handle_size;
        self.builder.store(
            self.builder
                .add(i_val, self.ctx.const_int(i64t, 1, false), "joininc"),
            i_slot,
        );
        self.builder.br(header);
        self.set_builder(state, exit);
        // Clear the handles vec length in place.
        let len_field = self.field_addr(&vec_ty, vec_addr, 1);
        let zero = self.ctx.const_int(i64t, 0, false);
        self.builder.store(zero, len_field);
        if collect {
            let res_ptr = self
                .builder
                .load(self.ctx.ptr_ty(), res_ptr_slot, "joinfinalp");
            let res_len = self.builder.load(i64t, res_len_slot, "joinfinall");
            let res_cap = self.builder.load(i64t, res_cap_slot, "joinfinalc");
            self.build_aggregate(state, dest_ty, &[res_ptr, res_len, res_cap], span)
        } else {
            Ok(self.ctx.undef(self.ctx.struct_ty(&[])))
        }
    }

    fn atomic_ordering_byte(
        &mut self,
        state: &mut FnState,
        ordering: LocalId,
        span: Span,
    ) -> Result<Value, String> {
        let value = self.gen_use(state, ordering, span)?;
        let i8t = self.ctx.int8();
        // Ordering is an enum aggregate { tag: i8, payload }.
        let tag = self.builder.extract_value(value, 0, "ordtag");
        let _ = i8t;
        Ok(tag)
    }

    fn gen_rvalue(
        &mut self,
        state: &mut FnState,
        rvalue: &Rvalue,
        span: Span,
        dest_ty: Option<&MirTy>,
    ) -> Result<Value, String> {
        Ok(match rvalue {
            Rvalue::Use(local) => {
                let value = self.gen_use(state, *local, span)?;
                self.cleanup_remove_local(state, *local);
                value
            }
            Rvalue::Const(constant) => self.gen_const(state, constant, span, dest_ty)?,
            Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked,
                ty,
            } => self.gen_binary(state, *op, *lhs, *rhs, *checked, ty, span)?,
            Rvalue::Unary { op, operand, ty } => {
                let value = self.gen_use(state, *operand, span)?;
                match op {
                    UnOp::Neg => {
                        if matches!(ty, MirTy::Float | MirTy::F32) {
                            self.builder.fneg(value, "neg")
                        } else if ty.is_signed() {
                            let zero = self.const_like(ty, 0);
                            self.gen_checked_arith(state, "sub", zero, value, ty, span)?
                        } else {
                            let zero = self.const_like(ty, 0);
                            self.builder.sub(zero, value, "neg")
                        }
                    }
                    UnOp::Not => match state.func.local_ty(*operand) {
                        MirTy::Bool => {
                            let one = self.ctx.const_int(self.ctx.int1(), 1, false);
                            self.builder.xor(value, one, "not")
                        }
                        _ => {
                            let llvm_ty = self.ty(ty);
                            let all_ones = self.ctx.const_int(llvm_ty, u128::MAX, false);
                            self.builder.xor(value, all_ones, "not")
                        }
                    },
                }
            }
            Rvalue::Cast { operand, ty } => {
                let value = self.gen_use(state, *operand, span)?;
                let from_ty = state.func.local_ty(*operand);
                self.gen_cast(value, &from_ty, ty)?
            }
            Rvalue::Ref { place, .. } => {
                // A reference to a fat value (`str`, `[T]`) can escape
                // the frame: `fn f() -> &str { "x" }` lowers the
                // literal to a `str` local and returns `&local`. A
                // stack pair would dangle (and -O2 proves the store
                // dead, returning garbage), so copy the pair to a heap
                // fat slot — the same lifetime policy `StrAsStr` and
                // `StrTrim` already use (documented interim leak).
                let pointee = self.place_ty_of(state, place);
                if matches!(pointee, MirTy::Str | MirTy::Slice(_)) {
                    let addr = self.gen_place_addr(state, place, span)?;
                    let fat_ty = self.ty(&pointee);
                    let fat = self.builder.load(fat_ty, addr, "fatcopy");
                    let slot = self.fat_slot(state, fat_ty);
                    self.builder.store(fat, slot);
                    slot
                } else {
                    self.gen_place_addr(state, place, span)?
                }
            }
            Rvalue::Deref(place) => {
                // `place` holds the reference; load through it.
                let deref_place = Place::Deref(Box::new(place.clone()));
                let addr = self.gen_place_addr(state, &deref_place, span)?;
                let ty = self.place_ty_of(state, &deref_place);
                let llvm_ty = self.ty(&ty);
                let value = self.builder.load(llvm_ty, addr, "deref");
                if !ty_is_copy(&ty) {
                    self.cleanup_remove_place_root(state, place);
                }
                value
            }
            Rvalue::Field { place, index } => {
                let addr = self.gen_place_addr_field(state, place, *index, span)?;
                let base_ty = self.place_ty_of(state, place);
                let field_ty = self.field_ty_of(&base_ty, *index);
                let llvm_ty = self.ty(&field_ty);
                let value = self.builder.load(llvm_ty, addr, "field");
                if !ty_is_copy(&field_ty) {
                    if let Some((root, mut path)) = self.tuple_field_path(state, place) {
                        path.push(*index);
                        self.cleanup_remove_tuple_under(state, root, &path, span);
                    } else {
                        self.cleanup_remove_place_root(state, place);
                    }
                }
                value
            }
            Rvalue::Index { place, index } => {
                let addr = self.gen_place_addr_index(state, place, *index, span)?;
                let base_ty = self.place_ty_of(state, place);
                let elem_ty = index_elem_ty(&base_ty);
                let llvm_ty = self.ty(&elem_ty);
                let value = self.builder.load(llvm_ty, addr, "index");
                if !ty_is_copy(&elem_ty) && !matches!(base_ty.deref_ref(), MirTy::Array(..)) {
                    self.cleanup_remove_place_root(state, place);
                }
                value
            }
            Rvalue::MakeSlice { place, elem } => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let count = match &base_ty {
                    MirTy::Array(_, count) => *count,
                    _ => 0,
                };
                let agg_ty = self.ty(&base_ty);
                let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                let ptr = self.builder.gep(agg_ty, addr, &[zero, zero], "slicebase");
                let elem_ty = self.ty(elem);
                let ptr = self.builder.bitcast(ptr, self.ctx.ptr_ty(), "slicecast");
                let _ = elem_ty;
                let slice_ty = MirTy::Slice(Box::new(elem.clone()));
                let slice_llvm_ty = self.ty(&slice_ty);
                let mut slice = self.ctx.undef(slice_llvm_ty);
                slice = self.builder.insert_value(slice, ptr, 0, "slice0");
                let len = self.ctx.const_int(self.ctx.int64(), count as u128, false);
                slice = self.builder.insert_value(slice, len, 1, "slice1");
                slice
            }
            Rvalue::Len(place) => self.gen_len(state, place, span)?,
            Rvalue::EnumTag(local) => {
                let addr = state.allocas[local];
                let local_ty = state.func.local_ty(*local);
                let enum_ty = self.ty(&local_ty);
                let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                let tag_ptr = self.builder.gep(enum_ty, addr, &[zero], "tagptr");
                self.builder.load(self.ctx.int8(), tag_ptr, "tag")
            }
            Rvalue::EnumPayload {
                value: local,
                variant,
                index,
            } => {
                let whole_ty = state.func.local_ty(*local);
                let (adt, args) = whole_ty.adt().expect("payload on enum");
                let payload_tys = self.variant_field_tys(adt, args, *variant);
                let field_ty = payload_tys.get(*index).cloned().unwrap_or(MirTy::Error);
                let value = if payload_tys.is_empty() {
                    self.ctx.undef(self.ctx.struct_ty(&[]))
                } else {
                    let addr = state.allocas[local];
                    let enum_ty = self.ty(&whole_ty);
                    let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                    let one = self.ctx.const_int(self.ctx.int32(), 1, false);
                    let payload_ptr = self.builder.gep(enum_ty, addr, &[zero, one], "payloadptr");
                    let payload_struct = MirTy::Tuple(payload_tys.clone());
                    let payload_struct_ty = self.ty(&payload_struct);
                    let loaded = self.builder.load(payload_struct_ty, payload_ptr, "payload");
                    self.builder
                        .extract_value(loaded, *index as u32, "payloadf")
                };
                if !ty_is_copy(&field_ty) {
                    self.cleanup_remove_local(state, *local);
                }
                value
            }
            Rvalue::Call { callee, args, ty } => self.gen_call(state, callee, args, ty, span)?,
            Rvalue::ArenaNew => {
                let (callee, ty) = self.runtime.arena_new;
                self.builder.call(ty, callee, &[], "arena_new")
            }
            Rvalue::ArenaAlloc { arena, value } => {
                let handle = self.gen_use(state, *arena, span)?;
                let value_ty = state.func.local_ty(*value);
                let llvm_ty = self.ty(&value_ty);
                let size = size_of_type(self.tm.data, llvm_ty);
                let align = align_of_type(self.tm.data, llvm_ty) as u64;
                let i64t = self.ctx.int64();
                let size_value = self.ctx.const_int(i64t, size as u128, false);
                let align_value = self.ctx.const_int(i64t, align as u128, false);
                let (callee, ty) = self.runtime.arena_alloc;
                let ptr = self.builder.call(
                    ty,
                    callee,
                    &[handle, size_value, align_value],
                    "arena_alloc",
                );
                let concrete = self.gen_use(state, *value, span)?;
                self.builder.store(concrete, ptr);
                ptr
            }
            Rvalue::SyncNew { value } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let elem_ty = match &dest {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let i64t = self.ctx.int64();
                let (alloc_fn, alloc_ty) = self.runtime.alloc;
                let storage = self.builder.call(
                    alloc_ty,
                    alloc_fn,
                    &[
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                    ],
                    "syncdata",
                );
                let v = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                self.builder.store(v, storage);
                let (new_fn, new_ty) = match &dest {
                    MirTy::Adt { name, .. } if name == "RwLock" => self.runtime.rwlock_new,
                    _ => self.runtime.mutex_new,
                };
                let raw = self.builder.call(new_ty, new_fn, &[], "synclock");
                self.build_aggregate(state, &dest, &[raw, storage], span)?
            }
            Rvalue::SyncLock { place, write } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let data = self.load_field(&place_ty, addr, 1, &ptr_ty_mir);
                let (lock_fn, lock_ty) = match (&place_ty, *write) {
                    (MirTy::Adt { name, .. }, true) if name == "RwLock" => {
                        self.runtime.rwlock_write_lock
                    }
                    (MirTy::Adt { name, .. }, false) if name == "RwLock" => {
                        self.runtime.rwlock_read_lock
                    }
                    _ => self.runtime.mutex_lock,
                };
                self.builder.call(lock_ty, lock_fn, &[raw], "");
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let true_v = self.ctx.const_int(self.ctx.int1(), 1, false);
                self.build_aggregate(state, &dest, &[raw, data, true_v], span)?
            }
            Rvalue::GuardData { place } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                self.load_field(&place_ty, addr, 1, &ptr_ty_mir)
            }
            Rvalue::GuardUnlock { place, write } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                self.cleanup_remove_place_root(state, place);
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let (unlock_fn, unlock_ty) = match (&place_ty, *write) {
                    (MirTy::Adt { name, .. }, true) if name == "RwWriteGuard" => {
                        self.runtime.rwlock_write_unlock
                    }
                    (MirTy::Adt { name, .. }, false) if name == "RwReadGuard" => {
                        self.runtime.rwlock_read_unlock
                    }
                    _ => self.runtime.mutex_unlock,
                };
                // `active` flag: explicit unlock(self) consumes the
                // guard so Drop never re-runs; release() from Drop
                // checks it here.
                let active = self.load_field(&place_ty, addr, 2, &MirTy::Bool);
                let do_block = self.ctx.append_block(state.llvm_fn, "guardunlock.do");
                let exit_block = self.ctx.append_block(state.llvm_fn, "guardunlock.exit");
                self.builder.cond_br(active, do_block, exit_block);
                self.builder.position_at_end(do_block);
                self.builder.call(unlock_ty, unlock_fn, &[raw], "");
                let active_addr = self.field_addr(&place_ty, addr, 2);
                self.builder
                    .store(self.ctx.const_int(self.ctx.int1(), 0, false), active_addr);
                self.builder.br(exit_block);
                self.set_builder(state, exit_block);
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::AtomicNew { value } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let i64t = self.ctx.int64();
                let (alloc_fn, alloc_ty) = self.runtime.alloc;
                let storage = self.builder.call(
                    alloc_ty,
                    alloc_fn,
                    &[
                        self.ctx.const_int(i64t, 8, false),
                        self.ctx.const_int(i64t, 8, false),
                    ],
                    "atomicdata",
                );
                let v = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                let stored = if matches!(dest, MirTy::Adt { ref name, .. } if name == "AtomicBool")
                {
                    self.builder.zext(v, i64t, "atomicbool")
                } else {
                    v
                };
                self.builder.store(stored, storage);
                self.build_aggregate(state, &dest, &[storage], span)?
            }
            Rvalue::AtomicLoad { place, ordering } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let ord = self.atomic_ordering_byte(state, *ordering, span)?;
                let (load_fn, load_ty) = self.runtime.atomic_load;
                let loaded = self
                    .builder
                    .call(load_ty, load_fn, &[raw, ord], "atomicload");
                match &place_ty {
                    MirTy::Adt { name, .. } if name == "AtomicBool" => {
                        let zero = self.ctx.const_int(self.ctx.int64(), 0, false);
                        self.builder.icmp(ICMP_NE, loaded, zero, "atomicboolv")
                    }
                    _ => loaded,
                }
            }
            Rvalue::AtomicStore {
                place,
                value,
                ordering,
            } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let mut v = self.gen_use(state, *value, span)?;
                if matches!(&place_ty, MirTy::Adt { name, .. } if name == "AtomicBool") {
                    v = self.builder.zext(v, self.ctx.int64(), "atomicboolv");
                }
                let ord = self.atomic_ordering_byte(state, *ordering, span)?;
                let (store_fn, store_ty) = self.runtime.atomic_store;
                self.builder.call(store_ty, store_fn, &[raw, v, ord], "");
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::AtomicFetchAdd {
                place,
                value,
                ordering,
            } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let v = self.gen_use(state, *value, span)?;
                let ord = self.atomic_ordering_byte(state, *ordering, span)?;
                let (add_fn, add_ty) = self.runtime.atomic_fetch_add;
                self.builder
                    .call(add_ty, add_fn, &[raw, v, ord], "atomicold")
            }
            Rvalue::AtomicCompareExchange {
                place,
                expected,
                value,
                ordering,
            } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let is_bool = matches!(&place_ty, MirTy::Adt { name, .. } if name == "AtomicBool");
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let i64t = self.ctx.int64();
                let mut exp_v = self.gen_use(state, *expected, span)?;
                let mut new_v = self.gen_use(state, *value, span)?;
                if is_bool {
                    exp_v = self.builder.zext(exp_v, i64t, "casexp");
                    new_v = self.builder.zext(new_v, i64t, "casnew");
                }
                let ord = self.atomic_ordering_byte(state, *ordering, span)?;
                let (cas_fn, cas_ty) = self.runtime.atomic_cas;
                let old = self
                    .builder
                    .call(cas_ty, cas_fn, &[raw, exp_v, new_v, ord], "atomicold");
                let swapped = self.builder.icmp(ICMP_EQ, old, exp_v, "casswapped");
                let old_out = if is_bool {
                    let zero = self.ctx.const_int(i64t, 0, false);
                    self.builder.icmp(ICMP_NE, old, zero, "casoldbool")
                } else {
                    old
                };
                self.build_aggregate(state, &dest, &[old_out, swapped], span)?
            }
            Rvalue::ChanNew { elem, capacity } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let cap = self.gen_use(state, *capacity, span)?;
                let (new_fn, new_ty) = self.runtime.channel_new;
                let raw = self.builder.call(new_ty, new_fn, &[cap], "channew");
                let endpoints = match &dest {
                    MirTy::Tuple(elems) if elems.len() >= 2 => {
                        let sender = self.build_aggregate(
                            state,
                            &elems[0],
                            &[raw, self.ctx.null_ptr(self.ctx.ptr_ty())],
                            span,
                        )?;
                        let receiver = self.build_aggregate(
                            state,
                            &elems[1],
                            &[raw, self.ctx.null_ptr(self.ctx.ptr_ty())],
                            span,
                        )?;
                        vec![sender, receiver]
                    }
                    _ => vec![raw, raw],
                };
                let _ = elem;
                self.build_aggregate(state, &dest, &endpoints, span)?
            }
            Rvalue::ChanSend { sender, value } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let sender_ty = self.place_ty_of(state, sender).deref_ref().clone();
                let elem_ty = match &sender_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let addr = self.deref_place_addr(state, sender, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&sender_ty, addr, 0, &ptr_ty_mir);
                let elem_llvm = self.ty(&elem_ty);
                let slot = self.entry_alloca(state, elem_llvm, "chansend");
                let v = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                self.builder.store(v, slot);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let i64t = self.ctx.int64();
                let (send_fn, send_ty) = self.runtime.channel_send;
                let sent = self.builder.call(
                    send_ty,
                    send_fn,
                    &[raw, slot, self.ctx.const_int(i64t, size as u128, false)],
                    "chansent",
                );
                let ok = self.builder.icmp(
                    ICMP_NE,
                    sent,
                    self.ctx.const_int(self.ctx.int32(), 0, false),
                    "chanok",
                );
                let ok_value = self.build_variant(state, &dest, 0, &[], span)?;
                let err_value = self.builder.load(elem_llvm, slot, "chanerrv");
                let err_result = self.build_variant(state, &dest, 1, &[err_value], span)?;
                self.builder.select(ok, ok_value, err_result, "chanresult")
            }
            Rvalue::ChanRecv { receiver } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let receiver_ty = self.place_ty_of(state, receiver).deref_ref().clone();
                let elem_ty = match &dest {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let addr = self.deref_place_addr(state, receiver, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&receiver_ty, addr, 0, &ptr_ty_mir);
                let elem_llvm = self.ty(&elem_ty);
                let slot = self.entry_alloca(state, elem_llvm, "chanrecv");
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let i64t = self.ctx.int64();
                let (recv_fn, recv_ty) = self.runtime.channel_recv;
                let got = self.builder.call(
                    recv_ty,
                    recv_fn,
                    &[raw, slot, self.ctx.const_int(i64t, size as u128, false)],
                    "changot",
                );
                let ok = self.builder.icmp(
                    ICMP_NE,
                    got,
                    self.ctx.const_int(self.ctx.int32(), 0, false),
                    "chanok",
                );
                let elem_value = self.builder.load(elem_llvm, slot, "chanelem");
                let some_value = self.build_variant(state, &dest, 0, &[elem_value], span)?;
                let none_value = self.build_variant(state, &dest, 1, &[], span)?;
                self.builder
                    .select(ok, some_value, none_value, "chanresult")
            }
            Rvalue::ChanClose { place } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let (close_fn, close_ty) = self.runtime.channel_close;
                self.builder.call(close_ty, close_fn, &[raw], "");
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::ThreadSpawn { closure, env_drop } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let handle = self.gen_thread_spawn(state, *closure, *env_drop, span)?;
                self.build_aggregate(
                    state,
                    &dest,
                    &[handle, self.ctx.null_ptr(self.ctx.ptr_ty())],
                    span,
                )?
            }
            Rvalue::ThreadJoin { handle } => {
                let handle_ty = self.place_ty_of(state, handle).deref_ref().clone();
                let addr = self.deref_place_addr(state, handle, span)?;
                self.cleanup_remove_place_root(state, handle);
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&handle_ty, addr, 0, &ptr_ty_mir);
                let (join_fn, join_ty) = self.runtime.thread_join;
                let slot = self.builder.call(join_ty, join_fn, &[raw], "threadjoin");
                let elem_ty = match &handle_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Int),
                    _ => MirTy::Int,
                };
                let elem_llvm = self.ty(&elem_ty);
                self.builder.load(elem_llvm, slot, "threadresult")
            }
            Rvalue::NurseryNew { elem } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let i64t = self.ctx.int64();
                let ptr = self.ctx.ptr_ty();
                let vec_ty = match &dest {
                    MirTy::Adt { args, .. } => match args.first() {
                        Some(elem_ty) => self.checker_adts_vec_ty(elem_ty).unwrap_or(MirTy::Error),
                        None => MirTy::Error,
                    },
                    _ => MirTy::Error,
                };
                let _ = elem;
                let handles = self.build_aggregate(
                    state,
                    &vec_ty,
                    &[
                        self.ctx.null_ptr(ptr),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                    ],
                    span,
                )?;
                let (alloc_fn, alloc_ty) = self.runtime.alloc;
                let cancelled = self.builder.call(
                    alloc_ty,
                    alloc_fn,
                    &[
                        self.ctx.const_int(i64t, 8, false),
                        self.ctx.const_int(i64t, 8, false),
                    ],
                    "nurscancel",
                );
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), cancelled);
                self.build_aggregate(state, &dest, &[handles, cancelled], span)?
            }
            Rvalue::SleepMs { ms } => {
                let value = self.gen_use(state, *ms, span)?;
                self.builder.call(
                    self.runtime.sleep_ms.1,
                    self.runtime.sleep_ms.0,
                    &[value],
                    "sleep_ms",
                );
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::TryJoin { handle } => {
                let raw = self.handle_raw(state, handle, span)?;
                let (callee, ty) = self.runtime.try_join;
                let got = self.builder.call(ty, callee, &[raw], "tryjoin");
                self.builder.icmp(
                    ICMP_NE,
                    got,
                    self.ctx.const_int(self.ctx.int32(), 0, false),
                    "tryjoin.ok",
                )
            }
            Rvalue::TryRecv { receiver } => {
                let raw = self.handle_raw(state, receiver, span)?;
                let (callee, ty) = self.runtime.chan_ready;
                let got = self.builder.call(ty, callee, &[raw], "tryrecv");
                self.builder.icmp(
                    ICMP_NE,
                    got,
                    self.ctx.const_int(self.ctx.int32(), 0, false),
                    "tryrecv.ok",
                )
            }
            Rvalue::NowMs => {
                let (callee, ty) = self.runtime.now_ms;
                self.builder.call(ty, callee, &[], "nowms")
            }
            Rvalue::NurserySpawn {
                nursery,
                closure,
                env_drop,
            } => {
                let handle = self.gen_thread_spawn(state, *closure, *env_drop, span)?;
                let nursery_ty = self.place_ty_of(state, nursery).deref_ref().clone();
                let nursery_addr = self.deref_place_addr(state, nursery, span)?;
                let elem_ty = match &nursery_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let handle_ty = match self.checker_adts_handle_ty(&elem_ty) {
                    Some(ty) => ty,
                    None => MirTy::Error,
                };
                let vec_addr = self.field_addr(&nursery_ty, nursery_addr, 0);
                let handle_agg = self.build_aggregate(
                    state,
                    &handle_ty,
                    &[handle, self.ctx.null_ptr(self.ctx.ptr_ty())],
                    span,
                )?;
                self.vec_push_at(state, vec_addr, &handle_ty, handle_agg, span)?;
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::NurseryJoinAll { nursery } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let nursery_ty = self.place_ty_of(state, nursery).deref_ref().clone();
                let nursery_addr = self.deref_place_addr(state, nursery, span)?;
                let elem_ty = match &nursery_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                self.nursery_join_loop(state, &nursery_ty, nursery_addr, &dest, &elem_ty, span)?
            }
            Rvalue::NurseryCancel { nursery } => {
                let nursery_ty = self.place_ty_of(state, nursery).deref_ref().clone();
                let nursery_addr = self.deref_place_addr(state, nursery, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let cancelled = self.load_field(&nursery_ty, nursery_addr, 1, &ptr_ty_mir);
                let i64t = self.ctx.int64();
                self.builder
                    .store(self.ctx.const_int(i64t, 1, false), cancelled);
                let elem_ty = match &nursery_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let unit_ty = MirTy::Unit;
                let _ = self.nursery_join_loop(
                    state,
                    &nursery_ty,
                    nursery_addr,
                    &unit_ty,
                    &elem_ty,
                    span,
                )?;
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::NurseryIsCancelled { nursery } => {
                let nursery_ty = self.place_ty_of(state, nursery).deref_ref().clone();
                let nursery_addr = self.deref_place_addr(state, nursery, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let cancelled = self.load_field(&nursery_ty, nursery_addr, 1, &ptr_ty_mir);
                let i64t = self.ctx.int64();
                let flag = self.builder.load(i64t, cancelled, "nursflag");
                self.builder.icmp(
                    ICMP_NE,
                    flag,
                    self.ctx.const_int(i64t, 0, false),
                    "nurscancelled",
                )
            }
            Rvalue::RcNew { value } => {
                let dest = dest_ty.cloned().unwrap_or(MirTy::Error);
                let elem_ty = match &dest {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let elem_llvm = self.ty(&elem_ty);
                let size = 16 + size_of_type(self.tm.data, elem_llvm) as usize;
                let align = (align_of_type(self.tm.data, elem_llvm) as u64).max(8);
                let i64t = self.ctx.int64();
                let i8t = self.ctx.int8();
                let (alloc_fn, alloc_ty) = self.runtime.alloc;
                let block = self.builder.call(
                    alloc_ty,
                    alloc_fn,
                    &[
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                    ],
                    "rcblock",
                );
                self.builder
                    .store(self.ctx.const_int(i64t, 1, false), block);
                let data_ptr =
                    self.builder
                        .gep(i8t, block, &[self.ctx.const_int(i64t, 16, false)], "rcdata");
                let v = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                self.builder.store(v, data_ptr);
                self.build_aggregate(
                    state,
                    &dest,
                    &[
                        block,
                        data_ptr,
                        self.ctx.const_int(self.ctx.int1(), 1, false),
                    ],
                    span,
                )?
            }
            Rvalue::RcClone { place } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let data = self.load_field(&place_ty, addr, 1, &ptr_ty_mir);
                let i64t = self.ctx.int64();
                let count = self.builder.load(i64t, raw, "rccount");
                let next =
                    self.builder
                        .add(count, self.ctx.const_int(i64t, 1, false), "rccountinc");
                self.builder.store(next, raw);
                self.build_aggregate(
                    state,
                    &place_ty,
                    &[raw, data, self.ctx.const_int(self.ctx.int1(), 1, false)],
                    span,
                )?
            }
            Rvalue::RcData { place } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                self.load_field(&place_ty, addr, 1, &ptr_ty_mir)
            }
            Rvalue::RcRelease { place } => {
                let place_ty = self.place_ty_of(state, place).deref_ref().clone();
                let addr = self.deref_place_addr(state, place, span)?;
                self.cleanup_remove_place_root(state, place);
                let ptr_ty_mir = MirTy::RawPtr {
                    mutable: false,
                    inner: Box::new(MirTy::Unit),
                };
                let raw = self.load_field(&place_ty, addr, 0, &ptr_ty_mir);
                let i64t = self.ctx.int64();
                // `active` flag: release(self) consumes the value so
                // Drop never re-runs; release_ref from Drop checks it.
                let active = self.load_field(&place_ty, addr, 2, &MirTy::Bool);
                let dec_block = self.ctx.append_block(state.llvm_fn, "rcrelease.dec");
                let skip_block = self.ctx.append_block(state.llvm_fn, "rcrelease.skip");
                self.builder.cond_br(active, dec_block, skip_block);
                self.builder.position_at_end(dec_block);
                let active_addr = self.field_addr(&place_ty, addr, 2);
                self.builder
                    .store(self.ctx.const_int(self.ctx.int1(), 0, false), active_addr);
                let count = self.builder.load(i64t, raw, "rccount");
                let next =
                    self.builder
                        .sub(count, self.ctx.const_int(i64t, 1, false), "rccountdec");
                self.builder.store(next, raw);
                let elem_ty = match &place_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Unit),
                    _ => MirTy::Unit,
                };
                let elem_llvm = self.ty(&elem_ty);
                let size = 16 + size_of_type(self.tm.data, elem_llvm) as usize;
                let align = (align_of_type(self.tm.data, elem_llvm) as u64).max(8);
                let free_block = self.ctx.append_block(state.llvm_fn, "rcrelease.free");
                let exit_block = self.ctx.append_block(state.llvm_fn, "rcrelease.exit");
                let is_zero =
                    self.builder
                        .icmp(ICMP_EQ, next, self.ctx.const_int(i64t, 0, false), "rczero");
                self.builder.cond_br(is_zero, free_block, exit_block);
                self.builder.position_at_end(free_block);
                let (free_fn, free_ty) = self.runtime.free;
                self.builder.call(
                    free_ty,
                    free_fn,
                    &[
                        raw,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                    ],
                    "",
                );
                self.builder.br(exit_block);
                self.builder.position_at_end(skip_block);
                self.builder.br(exit_block);
                self.set_builder(state, exit_block);
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::VecNew { elem } => {
                // The destination local's type is the `Vec<elem>` whole;
                // rebuild it from the program's Vec ADT id.
                let vec_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Vec")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(2));
                let whole = MirTy::Adt {
                    id: vec_id,
                    name: "Vec".to_string(),
                    args: vec![elem.clone()],
                };
                let i64t = self.ctx.int64();
                let ptr = self.ctx.ptr_ty();
                self.build_aggregate(
                    state,
                    &whole,
                    &[
                        self.ctx.null_ptr(ptr),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                    ],
                    span,
                )?
            }
            Rvalue::VecPush { vec, value } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, vec_addr, ptr, len, cap) = self.vec_parts(state, vec, span)?;
                let i64t = self.ctx.int64();
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let needed = self
                    .builder
                    .add(len, self.ctx.const_int(i64t, 1, false), "needed");
                let concrete = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                // Fast path: capacity already suffices — store
                // inline instead of calling zyl_vec_ensure per push.
                let full = self.builder.icmp(ICMP_ULT, cap, needed, "push.full");
                let grow_block = self.ctx.append_block(state.llvm_fn, "push.grow");
                let fast_block = self.ctx.append_block(state.llvm_fn, "push.fast");
                let join_block = self.ctx.append_block(state.llvm_fn, "push.join");
                self.builder.cond_br(full, grow_block, fast_block);
                self.set_builder(state, grow_block);
                let out_cap = self.entry_alloca(state, i64t, "veccap");
                let (callee, ty) = self.runtime.vec_ensure;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[
                        ptr,
                        len,
                        cap,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                        needed,
                        out_cap,
                    ],
                    "vecensure",
                );
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                let elem_addr = self.builder.gep(elem_llvm, new_ptr, &[len], "pushslot");
                self.builder.store(concrete, elem_addr);
                let grown =
                    self.build_aggregate(state, &vec_ty, &[new_ptr, needed, new_cap], span)?;
                self.builder.store(grown, vec_addr);
                self.builder.br(join_block);
                self.set_builder(state, fast_block);
                let elem_addr = self.builder.gep(elem_llvm, ptr, &[len], "pushslot.fast");
                self.builder.store(concrete, elem_addr);
                let fast = self.build_aggregate(state, &vec_ty, &[ptr, needed, cap], span)?;
                self.builder.store(fast, vec_addr);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                let vec_llvm = self.ty(&vec_ty);
                self.builder.load(vec_llvm, vec_addr, "pushed")
            }
            Rvalue::VecPop { vec } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, _addr, ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![elem_ty.clone()],
                };
                let _ = vec_ty;
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "popslot");
                let i64t = self.ctx.int64();
                let has = self.builder.icmp(
                    ICMP_SGT,
                    len,
                    self.ctx.const_int(i64t, 0, false),
                    "has_elem",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "pop.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "pop.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "pop.join");
                self.builder.cond_br(has, then_block, else_block);
                self.builder.position_at_end(then_block);
                let last_index =
                    self.builder
                        .sub(len, self.ctx.const_int(i64t, 1, false), "last_index");
                let elem_llvm = self.ty(&elem_ty);
                let elem_addr = self.builder.gep(elem_llvm, ptr, &[last_index], "popelem");
                let loaded = self.builder.load(elem_llvm, elem_addr, "popped");
                let some_val = self.build_variant(state, &whole, 0, &[loaded], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "popresult")
            }
            Rvalue::VecWithLen {
                vec,
                len,
                drop_removed,
            } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, vec_addr, ptr, old_len, cap) = self.vec_parts(state, vec, span)?;
                let new_len = self.gen_use(state, *len, span)?;
                if *drop_removed {
                    self.gen_drop_range(state, &elem_ty, ptr, new_len, old_len, vec, span)?;
                }
                let built = self.build_aggregate(state, &vec_ty, &[ptr, new_len, cap], span)?;
                self.builder.store(built, vec_addr);
                built
            }
            Rvalue::VecGet { vec, index } => {
                let (elem_ty, _addr, ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let ref_ty = MirTy::Ref {
                    mutable: false,
                    inner: Box::new(elem_ty.clone()),
                };
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![ref_ty],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "getslot");
                let idx = self.gen_use(state, *index, span)?;
                let idx64 = self.as_i64(state, idx, &state.func.local_ty(*index));
                let in_bounds = self.builder.icmp(ICMP_ULT, idx64, len, "in_bounds");
                let then_block = self.ctx.append_block(state.llvm_fn, "get.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "get.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "get.join");
                self.builder.cond_br(in_bounds, then_block, else_block);
                self.builder.position_at_end(then_block);
                let elem_llvm = self.ty(&elem_ty);
                let elem_ptr = self.builder.gep(elem_llvm, ptr, &[idx], "getelem");
                let some_val = self.build_variant(state, &whole, 0, &[elem_ptr], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "getresult")
            }
            Rvalue::ArenaVecNew { arena, elem } => {
                let vec_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "ArenaVec")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(6));
                let whole = MirTy::Adt {
                    id: vec_id,
                    name: "ArenaVec".to_string(),
                    args: vec![elem.clone()],
                };
                let i64t = self.ctx.int64();
                let ptr = self.ctx.ptr_ty();
                let arena_val = self.gen_use(state, *arena, span)?;
                self.build_aggregate(
                    state,
                    &whole,
                    &[
                        arena_val,
                        self.ctx.null_ptr(ptr),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                    ],
                    span,
                )?
            }
            Rvalue::ArenaVecPush { vec, value } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, vec_addr, arena, ptr, len, cap) =
                    self.arena_vec_parts(state, vec, span)?;
                let i64t = self.ctx.int64();
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let needed = self
                    .builder
                    .add(len, self.ctx.const_int(i64t, 1, false), "needed");
                let concrete = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                let full = self.builder.icmp(ICMP_ULT, cap, needed, "push.full");
                let grow_block = self.ctx.append_block(state.llvm_fn, "apush.grow");
                let fast_block = self.ctx.append_block(state.llvm_fn, "apush.fast");
                let join_block = self.ctx.append_block(state.llvm_fn, "apush.join");
                self.builder.cond_br(full, grow_block, fast_block);
                self.set_builder(state, grow_block);
                let out_cap = self.entry_alloca(state, i64t, "aveccap");
                let (callee, ty) = self.runtime.arena_vec_ensure;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[
                        arena,
                        ptr,
                        len,
                        cap,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                        needed,
                        out_cap,
                    ],
                    "avecensure",
                );
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                let elem_addr = self.builder.gep(elem_llvm, new_ptr, &[len], "apushslot");
                self.builder.store(concrete, elem_addr);
                let grown =
                    self.build_aggregate(state, &vec_ty, &[arena, new_ptr, needed, new_cap], span)?;
                self.builder.store(grown, vec_addr);
                self.builder.br(join_block);
                self.set_builder(state, fast_block);
                let elem_addr = self.builder.gep(elem_llvm, ptr, &[len], "apushslot.fast");
                self.builder.store(concrete, elem_addr);
                let fast =
                    self.build_aggregate(state, &vec_ty, &[arena, ptr, needed, cap], span)?;
                self.builder.store(fast, vec_addr);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                let vec_llvm = self.ty(&vec_ty);
                self.builder.load(vec_llvm, vec_addr, "apusched")
            }
            Rvalue::ArenaVecPop { vec } => {
                let (elem_ty, _addr, _arena, ptr, len, _cap) =
                    self.arena_vec_parts(state, vec, span)?;
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![elem_ty.clone()],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "apopslot");
                let i64t = self.ctx.int64();
                let has = self.builder.icmp(
                    ICMP_SGT,
                    len,
                    self.ctx.const_int(i64t, 0, false),
                    "has_elem",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "apop.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "apop.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "apop.join");
                self.builder.cond_br(has, then_block, else_block);
                self.builder.position_at_end(then_block);
                let last_index =
                    self.builder
                        .sub(len, self.ctx.const_int(i64t, 1, false), "last_index");
                let elem_llvm = self.ty(&elem_ty);
                let elem_addr = self.builder.gep(elem_llvm, ptr, &[last_index], "popelem");
                let loaded = self.builder.load(elem_llvm, elem_addr, "popped");
                let some_val = self.build_variant(state, &whole, 0, &[loaded], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "apopresult")
            }
            Rvalue::ArenaVecWithLen {
                vec,
                len,
                drop_removed,
            } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, vec_addr, arena, ptr, old_len, cap) =
                    self.arena_vec_parts(state, vec, span)?;
                let new_len = self.gen_use(state, *len, span)?;
                if *drop_removed {
                    self.gen_drop_range(state, &elem_ty, ptr, new_len, old_len, vec, span)?;
                }
                let built =
                    self.build_aggregate(state, &vec_ty, &[arena, ptr, new_len, cap], span)?;
                self.builder.store(built, vec_addr);
                built
            }
            Rvalue::ArenaVecGet { vec, index } => {
                let (elem_ty, _addr, _arena, ptr, len, _cap) =
                    self.arena_vec_parts(state, vec, span)?;
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let ref_ty = MirTy::Ref {
                    mutable: false,
                    inner: Box::new(elem_ty.clone()),
                };
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![ref_ty],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "agetSlot");
                let idx = self.gen_use(state, *index, span)?;
                let idx64 = self.as_i64(state, idx, &state.func.local_ty(*index));
                let in_bounds = self.builder.icmp(ICMP_ULT, idx64, len, "in_bounds");
                let then_block = self.ctx.append_block(state.llvm_fn, "aget.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "aget.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "aget.join");
                self.builder.cond_br(in_bounds, then_block, else_block);
                self.builder.position_at_end(then_block);
                let elem_llvm = self.ty(&elem_ty);
                let elem_ptr = self.builder.gep(elem_llvm, ptr, &[idx], "getelem");
                let some_val = self.build_variant(state, &whole, 0, &[elem_ptr], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "agetresult")
            }
            Rvalue::EnvArgs => {
                let i64t = self.ctx.int64();
                let ptr_t = self.ctx.ptr_ty();
                let vec_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Vec")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(2));
                let whole = MirTy::Adt {
                    id: vec_id,
                    name: "Vec".to_string(),
                    args: vec![MirTy::String],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "envargs.slot");
                let zero = self.ctx.const_int(i64t, 0, false);
                let empty = self.build_aggregate(
                    state,
                    &whole,
                    &[self.ctx.null_ptr(ptr_t), zero, zero],
                    span,
                )?;
                self.builder.store(empty, slot);
                let (argc_fn, argc_ty) = self.runtime.env_argc;
                let argc = self.builder.call(argc_ty, argc_fn, &[], "envargc");
                let idx_slot = self.entry_alloca(state, i64t, "envargs.i");
                self.builder.store(zero, idx_slot);
                let header = self.ctx.append_block(state.llvm_fn, "envargs.head");
                let body = self.ctx.append_block(state.llvm_fn, "envargs.body");
                let exit = self.ctx.append_block(state.llvm_fn, "envargs.exit");
                self.builder.br(header);
                self.set_builder(state, header);
                let i = self.builder.load(i64t, idx_slot, "envargs.iv");
                let has = self.builder.icmp(ICMP_SLT, i, argc, "envargs.has");
                self.builder.cond_br(has, body, exit);
                self.set_builder(state, body);
                let idx = self.builder.load(i64t, idx_slot, "envargs.idx");
                let (argv_fn, argv_ty) = self.runtime.env_argv;
                let arg_ptr = self.builder.call(argv_ty, argv_fn, &[idx], "envargv");
                let (clen_fn, clen_ty) = self.runtime.cstr_len;
                let arg_len = self
                    .builder
                    .call(clen_ty, clen_fn, &[arg_ptr], "envargvlen");
                let str_val =
                    self.build_aggregate(state, &MirTy::String, &[arg_ptr, arg_len, zero], span)?;
                // Append with zyl_vec_ensure (element = string fat).
                let cur = self.builder.load(whole_llvm, slot, "envargs.cur");
                let c_ptr = self.builder.extract_value(cur, 0, "envargs.ptr");
                let c_len = self.builder.extract_value(cur, 1, "envargs.len");
                let c_cap = self.builder.extract_value(cur, 2, "envargs.cap");
                let needed =
                    self.builder
                        .add(c_len, self.ctx.const_int(i64t, 1, false), "envargs.needed");
                let out_cap = self.entry_alloca(state, i64t, "envargs.capout");
                let (ensure_fn, ensure_ty) = self.runtime.vec_ensure;
                let new_ptr = self.builder.call(
                    ensure_ty,
                    ensure_fn,
                    &[
                        c_ptr,
                        c_len,
                        c_cap,
                        self.ctx.const_int(i64t, 24, false),
                        self.ctx.const_int(i64t, 8, false),
                        needed,
                        out_cap,
                    ],
                    "envargs.ensure",
                );
                let new_cap = self.builder.load(i64t, out_cap, "envargs.newcap");
                let str_llvm = self.ty(&MirTy::String);
                let elem_addr = self
                    .builder
                    .gep(str_llvm, new_ptr, &[c_len], "envargs.slot");
                self.builder.store(str_val, elem_addr);
                let grown =
                    self.build_aggregate(state, &whole, &[new_ptr, needed, new_cap], span)?;
                self.builder.store(grown, slot);
                let next =
                    self.builder
                        .add(idx, self.ctx.const_int(i64t, 1, false), "envargs.next");
                self.builder.store(next, idx_slot);
                self.builder.br(header);
                self.set_builder(state, exit);
                self.builder.load(whole_llvm, slot, "envargs.result")
            }
            Rvalue::EnvVar { name } => {
                let i64t = self.ctx.int64();
                let name_ty = state.func.local_ty(*name);
                let (name_ptr, name_len) = match &name_ty {
                    MirTy::Ref { inner, .. } => {
                        let addr = self.gen_use(state, *name, span)?;
                        let fat_ty = self.ty(inner);
                        let fat = self.builder.load(fat_ty, addr, "envvarname");
                        (
                            self.builder.extract_value(fat, 0, "envvarname.ptr"),
                            self.builder.extract_value(fat, 1, "envvarname.len"),
                        )
                    }
                    MirTy::String | MirTy::Str => {
                        let fat = self.gen_use(state, *name, span)?;
                        (
                            self.builder.extract_value(fat, 0, "envvarname.ptr"),
                            self.builder.extract_value(fat, 1, "envvarname.len"),
                        )
                    }
                    _ => (
                        self.ctx.null_ptr(self.ctx.ptr_ty()),
                        self.ctx.const_int(i64t, 0, false),
                    ),
                };
                let (var_fn, var_ty) = self.runtime.env_var;
                let res_ptr = self
                    .builder
                    .call(var_ty, var_fn, &[name_ptr, name_len], "envvar");
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![MirTy::String],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "envvarslot");
                let is_none = self.builder.icmp(
                    ICMP_EQ,
                    res_ptr,
                    self.ctx.null_ptr(self.ctx.ptr_ty()),
                    "envvar_none",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "envvar.none");
                let else_block = self.ctx.append_block(state.llvm_fn, "envvar.some");
                let join_block = self.ctx.append_block(state.llvm_fn, "envvar.join");
                self.builder.cond_br(is_none, then_block, else_block);
                self.builder.position_at_end(then_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let (clen_fn, clen_ty) = self.runtime.cstr_len;
                let res_len = self.builder.call(clen_ty, clen_fn, &[res_ptr], "envvarlen");
                let zero = self.ctx.const_int(i64t, 0, false);
                let string_val =
                    self.build_aggregate(state, &MirTy::String, &[res_ptr, res_len, zero], span)?;
                let some_val = self.build_variant(state, &whole, 0, &[string_val], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "envvarresult")
            }
            Rvalue::VecExtend { vec, src } => {
                let vec_ty = self.place_ty_of(state, vec);
                let (elem_ty, vec_addr, ptr, len, cap) = self.vec_parts(state, vec, span)?;
                let src_ty = state.func.local_ty(*src);
                let i64t = self.ctx.int64();
                let (src_ptr, src_len) = match &src_ty {
                    MirTy::Ref { inner, .. } => match &**inner {
                        MirTy::Array(_, count) => (
                            self.gen_use(state, *src, span)?,
                            self.ctx.const_int(i64t, *count as u128, false),
                        ),
                        MirTy::Slice(_) => {
                            // Reference to a slice temp: load through it.
                            let addr = self.gen_use(state, *src, span)?;
                            let slice_ty = self.ty(inner);
                            let slice_val = self.builder.load(slice_ty, addr, "srcslice");
                            (
                                self.builder.extract_value(slice_val, 0, "srcptr"),
                                self.builder.extract_value(slice_val, 1, "srclen"),
                            )
                        }
                        _ => (
                            self.ctx.null_ptr(self.ctx.ptr_ty()),
                            self.ctx.const_int(i64t, 0, false),
                        ),
                    },
                    MirTy::Slice(_) => {
                        let src_val = self.gen_use(state, *src, span)?;
                        (
                            self.builder.extract_value(src_val, 0, "srcptr"),
                            self.builder.extract_value(src_val, 1, "srclen"),
                        )
                    }
                    _ => (
                        self.ctx.null_ptr(self.ctx.ptr_ty()),
                        self.ctx.const_int(i64t, 0, false),
                    ),
                };
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let out_cap = self.entry_alloca(state, i64t, "veccap");
                let needed = self.builder.add(len, src_len, "needed");
                let (callee, ty) = self.runtime.vec_ensure;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[
                        ptr,
                        len,
                        cap,
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                        needed,
                        out_cap,
                    ],
                    "vecextend",
                );
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                let dst = self.builder.gep(elem_llvm, new_ptr, &[len], "extenddst");
                let bytes = self.builder.mul(
                    src_len,
                    self.ctx.const_int(i64t, size as u128, false),
                    "extendbytes",
                );
                let (memcpy_fn, memcpy_ty) = self.runtime.memcpy;
                self.builder
                    .call(memcpy_ty, memcpy_fn, &[dst, src_ptr, bytes], "");
                let built =
                    self.build_aggregate(state, &vec_ty, &[new_ptr, needed, new_cap], span)?;
                self.builder.store(built, vec_addr);
                built
            }
            Rvalue::VecMap { vec, closure } => {
                let (elem_ty, _addr, src_ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let closure_ty = state.func.local_ty(*closure);
                let out_ty = match &closure_ty {
                    MirTy::Fn(_, ret) => (**ret).clone(),
                    _ => MirTy::Error,
                };
                let obj = self.gen_use(state, *closure, span)?;
                let fn_ptr = self.closure_fnptr(state, *closure, span)?;
                let i64t = self.ctx.int64();
                let out_llvm = self.ty(&out_ty);
                let out_size = size_of_type(self.tm.data, out_llvm).max(1);
                let out_align = align_of_type(self.tm.data, out_llvm) as u64;
                let out_cap_slot = self.entry_alloca(state, i64t, "mapoutcap");
                let (ensure_fn, ensure_ty) = self.runtime.vec_ensure;

                let out_ptr = self.builder.call(
                    ensure_ty,
                    ensure_fn,
                    &[
                        self.ctx.null_ptr(self.ctx.ptr_ty()),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, (out_size) as u128, false),
                        self.ctx.const_int(i64t, (out_align) as u128, false),
                        len,
                        out_cap_slot,
                    ],
                    "mapensure",
                );
                let i_slot = self.entry_alloca(state, i64t, "mapi");
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), i_slot);
                let out_len_slot = self.entry_alloca(state, i64t, "mapoutlen");
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), out_len_slot);
                let header = self.ctx.append_block(state.llvm_fn, "map.header");
                let body = self.ctx.append_block(state.llvm_fn, "map.body");
                let exit = self.ctx.append_block(state.llvm_fn, "map.exit");
                self.builder.br(header);
                self.builder.position_at_end(header);
                let i_val = self.builder.load(i64t, i_slot, "map_i");
                let has_more = self.builder.icmp(ICMP_ULT, i_val, len, "map_more");
                self.builder.cond_br(has_more, body, exit);
                self.builder.position_at_end(body);
                let elem_llvm = self.ty(&elem_ty);
                let elem_ptr = self.builder.gep(elem_llvm, src_ptr, &[i_val], "mapelem");
                let elem = self.builder.load(elem_llvm, elem_ptr, "mapelemv");
                let call_ty = self.ctx.fn_ty(out_llvm, &[self.ctx.ptr_ty(), elem_llvm]);
                let mapped = self
                    .builder
                    .call_value(call_ty, fn_ptr, &[obj, elem], "mapcall");
                let out_len = self.builder.load(i64t, out_len_slot, "mapoutlenv");
                let dst = self.builder.gep(out_llvm, out_ptr, &[out_len], "mapdst");
                self.builder.store(mapped, dst);
                self.builder.store(
                    self.builder
                        .add(out_len, self.ctx.const_int(i64t, 1, false), "mapoutinc"),
                    out_len_slot,
                );
                self.builder.store(
                    self.builder
                        .add(i_val, self.ctx.const_int(i64t, 1, false), "mapinc"),
                    i_slot,
                );
                self.builder.br(header);
                self.set_builder(state, exit);
                let out_cap = self.builder.load(i64t, out_cap_slot, "mapcapv");
                let final_len = self.builder.load(i64t, out_len_slot, "mapfinal");
                let vec_ty = match self.place_ty_of(state, vec).deref_ref().clone() {
                    MirTy::Adt { id, name, .. } => MirTy::Adt {
                        id,
                        name,
                        args: vec![out_ty],
                    },
                    other => other,
                };
                self.build_aggregate(state, &vec_ty, &[out_ptr, final_len, out_cap], span)?
            }
            Rvalue::VecFilter { vec, closure } => {
                let (elem_ty, _addr, src_ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let obj = self.gen_use(state, *closure, span)?;
                let fn_ptr = self.closure_fnptr(state, *closure, span)?;
                let i64t = self.ctx.int64();
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let align = align_of_type(self.tm.data, elem_llvm) as u64;
                let out_cap_slot = self.entry_alloca(state, i64t, "filtercap");
                let (ensure_fn, ensure_ty) = self.runtime.vec_ensure;

                let out_ptr = self.builder.call(
                    ensure_ty,
                    ensure_fn,
                    &[
                        self.ctx.null_ptr(self.ctx.ptr_ty()),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, (size) as u128, false),
                        self.ctx.const_int(i64t, (align) as u128, false),
                        len,
                        out_cap_slot,
                    ],
                    "filterensure",
                );
                let i_slot = self.entry_alloca(state, i64t, "filteri");
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), i_slot);
                let out_len_slot = self.entry_alloca(state, i64t, "filteroutlen");
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), out_len_slot);
                let header = self.ctx.append_block(state.llvm_fn, "filter.header");
                let body = self.ctx.append_block(state.llvm_fn, "filter.body");
                let store_block = self.ctx.append_block(state.llvm_fn, "filter.store");
                let next_block = self.ctx.append_block(state.llvm_fn, "filter.next");
                let exit = self.ctx.append_block(state.llvm_fn, "filter.exit");
                self.builder.br(header);
                self.builder.position_at_end(header);
                let i_val = self.builder.load(i64t, i_slot, "filter_i");
                let has_more = self.builder.icmp(ICMP_ULT, i_val, len, "filter_more");
                self.builder.cond_br(has_more, body, exit);
                self.builder.position_at_end(body);
                let elem_ptr = self.builder.gep(elem_llvm, src_ptr, &[i_val], "filterelem");
                let elem = self.builder.load(elem_llvm, elem_ptr, "filterelemv");
                let call_ty = self
                    .ctx
                    .fn_ty(self.ctx.int1(), &[self.ctx.ptr_ty(), elem_llvm]);
                let keep = self
                    .builder
                    .call_value(call_ty, fn_ptr, &[obj, elem], "filtercall");
                self.builder.cond_br(keep, store_block, next_block);
                self.builder.position_at_end(store_block);
                let out_len = self.builder.load(i64t, out_len_slot, "filteroutlenv");
                let dst = self
                    .builder
                    .gep(elem_llvm, out_ptr, &[out_len], "filterdst");
                self.builder.store(elem, dst);
                self.builder.store(
                    self.builder
                        .add(out_len, self.ctx.const_int(i64t, 1, false), "filterinc"),
                    out_len_slot,
                );
                self.builder.br(next_block);
                self.builder.position_at_end(next_block);
                self.builder.store(
                    self.builder
                        .add(i_val, self.ctx.const_int(i64t, 1, false), "filteriinc"),
                    i_slot,
                );
                self.builder.br(header);
                self.set_builder(state, exit);
                let out_cap = self.builder.load(i64t, out_cap_slot, "filtercapv");
                let final_len = self.builder.load(i64t, out_len_slot, "filterfinal");
                let vec_ty = self.place_ty_of(state, vec).deref_ref().clone();
                self.build_aggregate(state, &vec_ty, &[out_ptr, final_len, out_cap], span)?
            }
            Rvalue::VecFold { vec, closure, init } => {
                let (elem_ty, _addr, src_ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let closure_ty = state.func.local_ty(*closure);
                let acc_ty = state.func.local_ty(*init);
                let obj = self.gen_use(state, *closure, span)?;
                let fn_ptr = self.closure_fnptr(state, *closure, span)?;
                let i64t = self.ctx.int64();

                let acc_llvm0 = self.ty(&acc_ty);
                let acc_slot = self.entry_alloca(state, acc_llvm0, "foldacc");
                let init_val = self.gen_use(state, *init, span)?;
                self.cleanup_remove_local(state, *init);
                self.builder.store(init_val, acc_slot);
                let i_slot = self.entry_alloca(state, i64t, "foldi");
                self.builder
                    .store(self.ctx.const_int(i64t, 0, false), i_slot);
                let header = self.ctx.append_block(state.llvm_fn, "fold.header");
                let body = self.ctx.append_block(state.llvm_fn, "fold.body");
                let exit = self.ctx.append_block(state.llvm_fn, "fold.exit");
                self.builder.br(header);
                self.builder.position_at_end(header);
                let i_val = self.builder.load(i64t, i_slot, "fold_i");
                let has_more = self.builder.icmp(ICMP_ULT, i_val, len, "fold_more");
                self.builder.cond_br(has_more, body, exit);
                self.builder.position_at_end(body);
                let elem_llvm = self.ty(&elem_ty);
                let acc_llvm = self.ty(&acc_ty);
                let elem_ptr = self.builder.gep(elem_llvm, src_ptr, &[i_val], "foldelem");
                let elem = self.builder.load(elem_llvm, elem_ptr, "foldelemv");
                let acc = self.builder.load(acc_llvm, acc_slot, "foldaccv");
                let call_ty = self
                    .ctx
                    .fn_ty(acc_llvm, &[self.ctx.ptr_ty(), acc_llvm, elem_llvm]);
                let next = self
                    .builder
                    .call_value(call_ty, fn_ptr, &[obj, acc, elem], "foldcall");
                self.builder.store(next, acc_slot);
                self.builder.store(
                    self.builder
                        .add(i_val, self.ctx.const_int(i64t, 1, false), "foldinc"),
                    i_slot,
                );
                self.builder.br(header);
                self.set_builder(state, exit);
                let _ = closure_ty;
                self.builder.load(acc_llvm, acc_slot, "foldresult")
            }
            Rvalue::VecSortBy { vec, closure } => {
                let (elem_ty, _addr, ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let closure_ty = state.func.local_ty(*closure);
                let obj = self.gen_use(state, *closure, span)?;
                let (wrapper, wrapper_ty) = self.sort_by_wrapper(state, &elem_ty, &closure_ty)?;
                let i64t = self.ctx.int64();
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let (callee, ty) = self.runtime.vec_sort_ctx;
                self.builder.call(
                    ty,
                    callee,
                    &[
                        ptr,
                        len,
                        self.ctx.const_int(i64t, size as u128, false),
                        wrapper.as_value(),
                        obj,
                    ],
                    "",
                );
                let _ = wrapper_ty;
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::VecSort { vec, cmp_fn } => {
                let (elem_ty, _addr, ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let i64t = self.ctx.int64();
                let elem_llvm = self.ty(&elem_ty);
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                let (cmp_fn_val, _cmp_ty) = self.ord_cmp(state, &elem_ty, *cmp_fn)?;
                let (callee, ty) = self.runtime.vec_sort;
                self.builder.call(
                    ty,
                    callee,
                    &[
                        ptr,
                        len,
                        self.ctx.const_int(i64t, size as u128, false),
                        cmp_fn_val.as_value(),
                    ],
                    "",
                );
                self.ctx.undef(self.ctx.struct_ty(&[]))
            }
            Rvalue::VecSlice { vec } => {
                let vec_ty = self.place_ty_of(state, vec);
                let elem_ty = match &vec_ty {
                    MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
                let (_e, _addr, ptr, len, _cap) = self.vec_parts(state, vec, span)?;
                let slice_ty = MirTy::Slice(Box::new(elem_ty));
                let slice_llvm = self.ty(&slice_ty);
                let slot = self.fat_slot(state, slice_llvm);
                let slice_val = self.build_aggregate(state, &slice_ty, &[ptr, len], span)?;
                self.builder.store(slice_val, slot);
                slot
            }
            Rvalue::StrPushChar { string, ch } => {
                let (str_addr, ptr, len, cap) = self.str_parts(state, string, span)?;
                let i64t = self.ctx.int64();
                let ch_val = self.gen_use(state, *ch, span)?;
                let cp = self.builder.zext(ch_val, i64t, "cp");
                let c128 = self.ctx.const_int(i64t, 128, false);
                let c2048 = self.ctx.const_int(i64t, 2048, false);
                let c65536 = self.ctx.const_int(i64t, 65536, false);
                let g1 =
                    self.builder
                        .zext(self.builder.icmp(ICMP_UGE, cp, c128, "g1"), i64t, "g1x");
                let g2 =
                    self.builder
                        .zext(self.builder.icmp(ICMP_UGE, cp, c2048, "g2"), i64t, "g2x");
                let g3 =
                    self.builder
                        .zext(self.builder.icmp(ICMP_UGE, cp, c65536, "g3"), i64t, "g3x");
                let enc = self
                    .builder
                    .add(self.builder.add(g1, g2, "enc.a"), g3, "enc.b");
                let enc = self
                    .builder
                    .add(enc, self.ctx.const_int(i64t, 1, false), "enc");
                let needed = self.builder.add(len, enc, "needed");
                let full = self.builder.icmp(ICMP_ULT, cap, needed, "pushchar.full");
                let grow_block = self.ctx.append_block(state.llvm_fn, "pushchar.grow");
                let fast_block = self.ctx.append_block(state.llvm_fn, "pushchar.fast");
                let join_block = self.ctx.append_block(state.llvm_fn, "pushchar.join");
                self.builder.cond_br(full, grow_block, fast_block);
                self.set_builder(state, grow_block);
                let out_cap = self.entry_alloca(state, i64t, "strcap");
                let out_len = self.entry_alloca(state, i64t, "strlen");
                let (callee, ty) = self.runtime.str_push_char;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[ptr, len, cap, ch_val, out_cap, out_len],
                    "strpushchar",
                );
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                let new_len = self.builder.load(i64t, out_len, "newlen");
                let built = self.build_aggregate(
                    state,
                    &MirTy::String,
                    &[new_ptr, new_len, new_cap],
                    span,
                )?;
                self.builder.store(built, str_addr);
                self.builder.br(join_block);
                self.set_builder(state, fast_block);
                let c6 = self.ctx.const_int(i64t, 6, false);
                let c12 = self.ctx.const_int(i64t, 12, false);
                let c18 = self.ctx.const_int(i64t, 18, false);
                let p6 = self.builder.lshr(cp, c6, "p6");
                let p12 = self.builder.lshr(cp, c12, "p12");
                let p18 = self.builder.lshr(cp, c18, "p18");
                let m63 = self.ctx.const_int(i64t, 63, false);
                let e1 = self.ctx.const_int(i64t, 1, false);
                let e2 = self.ctx.const_int(i64t, 2, false);
                let e3 = self.ctx.const_int(i64t, 3, false);
                let c80 = self.ctx.const_int(i64t, 0x80, false);
                let b0 = {
                    let v4 = self
                        .builder
                        .or(self.ctx.const_int(i64t, 0xF0, false), p18, "b0.4");
                    let v3 = self
                        .builder
                        .or(self.ctx.const_int(i64t, 0xE0, false), p12, "b0.3");
                    let v2 = self
                        .builder
                        .or(self.ctx.const_int(i64t, 0xC0, false), p6, "b0.2");
                    let s3 = self.builder.select(
                        self.builder.icmp(ICMP_EQ, enc, e3, "e3"),
                        v3,
                        v4,
                        "b0.s3",
                    );
                    let s2 = self.builder.select(
                        self.builder.icmp(ICMP_EQ, enc, e2, "e2"),
                        v2,
                        s3,
                        "b0.s2",
                    );
                    self.builder
                        .select(self.builder.icmp(ICMP_EQ, enc, e1, "e1"), cp, s2, "b0.s1")
                };
                let tail = self.builder.and(cp, m63, "tail");
                let b1 = {
                    let v2 = self.builder.or(c80, tail, "b1.2");
                    let v3 = self
                        .builder
                        .or(c80, self.builder.and(p6, m63, "b1.3a"), "b1.3");
                    let v4 = self
                        .builder
                        .or(c80, self.builder.and(p12, m63, "b1.4a"), "b1.4");
                    let s3 = self.builder.select(
                        self.builder.icmp(ICMP_EQ, enc, e3, "e3b"),
                        v3,
                        v4,
                        "b1.s3",
                    );
                    self.builder
                        .select(self.builder.icmp(ICMP_EQ, enc, e2, "e2b"), v2, s3, "b1.s2")
                };
                let b2 = {
                    let v3 = self.builder.or(c80, tail, "b2.3");
                    let v4 = self
                        .builder
                        .or(c80, self.builder.and(p6, m63, "b2.4a"), "b2.4");
                    self.builder
                        .select(self.builder.icmp(ICMP_EQ, enc, e3, "e3c"), v3, v4, "b2.s")
                };
                let b3 = self.builder.or(c80, tail, "b3");
                let i8t = self.ctx.int8();
                let put = |this: &mut Self, byte: Value, at: Value| {
                    let addr = this.builder.gep(i8t, ptr, &[at], "utf8");
                    let truncated = this.builder.trunc(byte, i8t, "utf8b");
                    this.builder.store(truncated, addr);
                };
                put(self, b0, len);
                let done_block = self.ctx.append_block(state.llvm_fn, "pushchar.done");
                let mut tail_block = fast_block;
                for (k, byte) in [(1u128, b1), (2, b2), (3, b3)] {
                    let _ = tail_block;
                    let store_block = self.ctx.append_block(state.llvm_fn, "pushchar.byte");
                    let check_block = self.ctx.append_block(state.llvm_fn, "pushchar.check");
                    let at = self
                        .builder
                        .add(len, self.ctx.const_int(i64t, k, false), "utf8at");
                    let cond = self.builder.icmp(
                        ICMP_UGT,
                        enc,
                        self.ctx.const_int(i64t, k, false),
                        "utf8more",
                    );
                    self.builder.cond_br(cond, store_block, done_block);
                    self.set_builder(state, store_block);
                    put(self, byte, at);
                    self.builder.br(check_block);
                    self.set_builder(state, check_block);
                    tail_block = check_block;
                }
                let _ = tail_block;
                self.builder.br(done_block);
                self.set_builder(state, done_block);
                let built =
                    self.build_aggregate(state, &MirTy::String, &[ptr, needed, cap], span)?;
                self.builder.store(built, str_addr);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                let str_llvm = self.ty(&MirTy::String);
                self.builder.load(str_llvm, str_addr, "pushedchar")
            }
            Rvalue::StrPushStr { string, src } => {
                let (str_addr, ptr, len, cap) = self.str_parts(state, string, span)?;
                let (src_ptr, src_len) = self.str_arg_parts(state, *src, span)?;
                let i64t = self.ctx.int64();
                let needed = self.builder.add(len, src_len, "needed");
                let full = self.builder.icmp(ICMP_ULT, cap, needed, "pushstr.full");
                let grow_block = self.ctx.append_block(state.llvm_fn, "pushstr.grow");
                let fast_block = self.ctx.append_block(state.llvm_fn, "pushstr.fast");
                let join_block = self.ctx.append_block(state.llvm_fn, "pushstr.join");
                self.builder.cond_br(full, grow_block, fast_block);
                self.set_builder(state, grow_block);
                let out_cap = self.entry_alloca(state, i64t, "strcap");
                let (callee, ty) = self.runtime.str_push_str;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[ptr, len, cap, src_ptr, src_len, out_cap],
                    "strpushstr",
                );
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                let built =
                    self.build_aggregate(state, &MirTy::String, &[new_ptr, needed, new_cap], span)?;
                self.builder.store(built, str_addr);
                self.builder.br(join_block);
                self.set_builder(state, fast_block);
                let dst = self
                    .builder
                    .gep(self.ctx.int8(), ptr, &[len], "pushstr.dst");
                let (memcpy_fn, memcpy_ty) = self.runtime.memcpy;
                self.builder.call(
                    memcpy_ty,
                    memcpy_fn,
                    &[dst, src_ptr, src_len],
                    "pushstr.copy",
                );
                let built =
                    self.build_aggregate(state, &MirTy::String, &[ptr, needed, cap], span)?;
                self.builder.store(built, str_addr);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                let str_llvm = self.ty(&MirTy::String);
                self.builder.load(str_llvm, str_addr, "pushedstr")
            }
            Rvalue::StrChars { string } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let i64t = self.ctx.int64();
                let out_ptr = self.entry_alloca(state, self.ctx.ptr_ty(), "charsptr");
                let out_len = self.entry_alloca(state, i64t, "charslen");
                let out_cap = self.entry_alloca(state, i64t, "charscap");
                let (callee, ty) = self.runtime.str_chars;
                self.builder.call(
                    ty,
                    callee,
                    &[ptr, len, out_ptr, out_len, out_cap],
                    "strchars",
                );
                let buf = self.builder.load(self.ctx.ptr_ty(), out_ptr, "charsbuf");
                let out_len_v = self.builder.load(i64t, out_len, "charslen");
                let out_cap_v = self.builder.load(i64t, out_cap, "charscap");
                let vec_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Vec")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(2));
                self.build_aggregate(
                    state,
                    &MirTy::Adt {
                        id: vec_id,
                        name: "Vec".to_string(),
                        args: vec![MirTy::Char],
                    },
                    &[buf, out_len_v, out_cap_v],
                    span,
                )?
            }
            Rvalue::StrBytes { string } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let slice_ty = MirTy::Slice(Box::new(MirTy::U8));
                let slice_llvm = self.ty(&slice_ty);
                let slot = self.fat_slot(state, slice_llvm);
                let slice_val = self.build_aggregate(state, &slice_ty, &[ptr, len], span)?;
                self.builder.store(slice_val, slot);
                slot
            }
            Rvalue::StrSplit { string, sep } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let (sep_ptr, sep_len) = self.str_arg_parts(state, *sep, span)?;
                let i64t = self.ctx.int64();
                let out_ptr = self.entry_alloca(state, self.ctx.ptr_ty(), "splitptr");
                let out_len = self.entry_alloca(state, i64t, "splitlen");
                let out_cap = self.entry_alloca(state, i64t, "splitcap");
                let (callee, ty) = self.runtime.str_split;
                self.builder.call(
                    ty,
                    callee,
                    &[ptr, len, sep_ptr, sep_len, out_ptr, out_len, out_cap],
                    "strsplit",
                );
                let buf = self.builder.load(self.ctx.ptr_ty(), out_ptr, "splitbuf");
                let out_len_v = self.builder.load(i64t, out_len, "splitlen");
                let out_cap_v = self.builder.load(i64t, out_cap, "splitcap");
                let vec_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Vec")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(2));
                self.build_aggregate(
                    state,
                    &MirTy::Adt {
                        id: vec_id,
                        name: "Vec".to_string(),
                        args: vec![MirTy::String],
                    },
                    &[buf, out_len_v, out_cap_v],
                    span,
                )?
            }
            Rvalue::StrTrim { string } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let out_ptr = self.entry_alloca(state, self.ctx.ptr_ty(), "trimptr");
                let out_len = self.entry_alloca(state, self.ctx.int64(), "trimlen");
                let (callee, ty) = self.runtime.str_trim;
                self.builder
                    .call(ty, callee, &[ptr, len, out_ptr, out_len], "");
                let t_ptr = self.builder.load(self.ctx.ptr_ty(), out_ptr, "trimmedptr");
                let t_len = self.builder.load(self.ctx.int64(), out_len, "trimmedlen");
                let str_llvm = self.ty(&MirTy::Str);
                let slot = self.fat_slot(state, str_llvm);
                let fat = self.build_aggregate(state, &MirTy::Str, &[t_ptr, t_len], span)?;
                self.builder.store(fat, slot);
                slot
            }
            Rvalue::StrFind { string, needle } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let (n_ptr, n_len) = self.str_arg_parts(state, *needle, span)?;
                let (callee, ty) = self.runtime.str_find;
                let idx = self
                    .builder
                    .call(ty, callee, &[ptr, len, n_ptr, n_len], "strfind");
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![MirTy::Int],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "findslot");
                let i64t = self.ctx.int64();
                let found =
                    self.builder
                        .icmp(ICMP_SGE, idx, self.ctx.const_int(i64t, 0, false), "found");
                let then_block = self.ctx.append_block(state.llvm_fn, "find.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "find.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "find.join");
                self.builder.cond_br(found, then_block, else_block);
                self.builder.position_at_end(then_block);
                let some_val = self.build_variant(state, &whole, 0, &[idx], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "findresult")
            }
            Rvalue::StrReplace { string, from, to } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let (from_ptr, from_len) = self.str_arg_parts(state, *from, span)?;
                let (to_ptr, to_len) = self.str_arg_parts(state, *to, span)?;
                let i64t = self.ctx.int64();
                let out_len = self.entry_alloca(state, i64t, "replacelen");
                let out_cap = self.entry_alloca(state, i64t, "replacecap");
                let (callee, ty) = self.runtime.str_replace;
                let new_ptr = self.builder.call(
                    ty,
                    callee,
                    &[
                        ptr, len, from_ptr, from_len, to_ptr, to_len, out_len, out_cap,
                    ],
                    "strreplace",
                );
                let new_len = self.builder.load(i64t, out_len, "newlen");
                let new_cap = self.builder.load(i64t, out_cap, "newcap");
                self.build_aggregate(state, &MirTy::String, &[new_ptr, new_len, new_cap], span)?
            }
            Rvalue::ClosureCap { obj, index, fields } => {
                let obj_ptr = self.gen_use(state, *obj, span)?;
                let field_tys: Vec<Type> = fields.iter().map(|field| self.ty(field)).collect();
                let struct_ty = self.ctx.struct_ty(&field_tys);
                let loaded = self.builder.load(struct_ty, obj_ptr, "closureload");
                self.builder
                    .extract_value(loaded, *index as u32, "closurecap")
            }
            Rvalue::MakeClosure { func, captures } => {
                let cap_tys: Vec<Type> = captures
                    .iter()
                    .map(|cap| self.ty(&state.func.local_ty(*cap)))
                    .collect();
                let mut field_tys = vec![self.ctx.ptr_ty()];
                field_tys.extend(cap_tys.iter().copied());
                let struct_ty = self.ctx.struct_ty(&field_tys);
                let size = size_of_type(self.tm.data, struct_ty);
                let align = align_of_type(self.tm.data, struct_ty) as u64;
                let i64t = self.ctx.int64();
                let (callee, ty) = self.runtime.alloc;
                let obj = self.builder.call(
                    ty,
                    callee,
                    &[
                        self.ctx.const_int(i64t, size as u128, false),
                        self.ctx.const_int(i64t, align as u128, false),
                    ],
                    "closureobj",
                );
                let (target, _, _) = self.functions[*func].clone();
                let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                let fn_slot = self.builder.gep(struct_ty, obj, &[zero, zero], "closurefn");
                self.builder.store(target.as_value(), fn_slot);
                for (index, cap) in captures.iter().enumerate() {
                    let field_ty = field_tys[index + 1];
                    let field = self.builder.gep(
                        struct_ty,
                        obj,
                        &[
                            zero,
                            self.ctx
                                .const_int(self.ctx.int32(), (index + 1) as u128, false),
                        ],
                        "closurecap",
                    );
                    let v = self.gen_use(state, *cap, span)?;
                    let _ = field_ty;
                    self.builder.store(v, field);
                }
                obj
            }
            Rvalue::ToString { value } => {
                let operand_ty = state.func.local_ty(*value);
                let derefed = operand_ty.deref_ref().clone();
                let mut raw = self.gen_use(state, *value, span)?;
                // `str`/`string` operands copy their bytes out owned
                // (the format helpers below only cover scalars). Fat
                // references are passed by value, so `raw` already is
                // the fat struct — the generic ref-load below must
                // not run for them (it would reinterpret the bytes).
                if matches!(derefed, MirTy::Str | MirTy::String) {
                    let i64t0 = self.ctx.int64();
                    let src_ptr = self.builder.extract_value(raw, 0, "tostrptr");
                    let src_len = self.builder.extract_value(raw, 1, "tostrlen");
                    let out_len = self.entry_alloca(state, i64t0, "tostrlenout");
                    let out_cap = self.entry_alloca(state, i64t0, "tostrcapout");
                    let (callee, ty) = self.runtime.str_from_bytes;
                    let new_ptr = self.builder.call(
                        ty,
                        callee,
                        &[src_ptr, src_len, out_len, out_cap],
                        "tostr",
                    );
                    let new_len = self.builder.load(i64t0, out_len, "tostrnewlen");
                    let new_cap = self.builder.load(i64t0, out_cap, "tostrnewcap");
                    return self.build_aggregate(
                        state,
                        &MirTy::String,
                        &[new_ptr, new_len, new_cap],
                        span,
                    );
                }
                if matches!(operand_ty, MirTy::Ref { .. }) {
                    let pointee_ty = self.ty(&derefed);
                    raw = self.builder.load(pointee_ty, raw, "tostringderef");
                }
                let slice_ret = self.ctx.struct_ty(&[self.ctx.ptr_ty(), self.ctx.int64()]);
                let slot = self.entry_alloca(state, slice_ret, "fmtout");
                let i64t = self.ctx.int64();
                match &derefed {
                    MirTy::Bool => {
                        let extended = self.builder.zext(raw, self.ctx.int32(), "fmtbool");
                        let (callee, ty) = self.runtime.format_bool;
                        self.builder.call(ty, callee, &[slot, extended], "");
                    }
                    MirTy::Float | MirTy::F32 => {
                        let v = if matches!(derefed, MirTy::F32) {
                            self.builder.fpext(raw, self.ctx.double_ty(), "fmtf32")
                        } else {
                            raw
                        };
                        let (callee, ty) = self.runtime.format_float;
                        self.builder.call(ty, callee, &[slot, v], "");
                    }
                    MirTy::Char => {
                        let (callee, ty) = self.runtime.format_char;
                        self.builder.call(ty, callee, &[slot, raw], "");
                    }
                    ty if ty.is_signed() => {
                        let widened = if ty.bits() < 64 {
                            self.builder.sext(raw, i64t, "fmtint")
                        } else if ty.bits() > 64 {
                            self.builder.trunc(raw, i64t, "fmtint")
                        } else {
                            raw
                        };
                        let (callee, fty) = self.runtime.format_int;
                        self.builder.call(fty, callee, &[slot, widened], "");
                    }
                    ty if ty.is_integral_no_char() => {
                        let widened = if ty.bits() < 64 {
                            self.builder.zext(raw, i64t, "fmtuint")
                        } else if ty.bits() > 64 {
                            self.builder.trunc(raw, i64t, "fmtuint")
                        } else {
                            raw
                        };
                        let (callee, fty) = self.runtime.format_uint;
                        self.builder.call(fty, callee, &[slot, widened], "");
                    }
                    _ => {}
                }
                let result = self.builder.load(slice_ret, slot, "fmtload");
                let ptr = self.builder.extract_value(result, 0, "fmtptr");
                let len = self.builder.extract_value(result, 1, "fmtlen");
                self.build_aggregate(state, &MirTy::String, &[ptr, len, len], span)?
            }
            Rvalue::SizeOf { ty } => {
                let llvm_ty = self.ty(ty);
                let size = size_of_type(self.tm.data, llvm_ty);
                self.ctx.const_int(self.ctx.int64(), size as u128, false)
            }
            Rvalue::AlignOf { ty } => {
                let llvm_ty = self.ty(ty);
                let align = align_of_type(self.tm.data, llvm_ty);
                self.ctx.const_int(self.ctx.int64(), align as u128, false)
            }
            Rvalue::StrAsStr { string } => {
                let (_addr, ptr, len, _cap) = self.str_parts(state, string, span)?;
                let str_llvm = self.ty(&MirTy::Str);
                let slot = self.fat_slot(state, str_llvm);
                let fat = self.build_aggregate(state, &MirTy::Str, &[ptr, len], span)?;
                self.builder.store(fat, slot);
                slot
            }
            Rvalue::StrFromBytes { src } => {
                let (ptr, len) = self.slice_arg_parts(state, *src, span)?;
                let i64t = self.ctx.int64();
                let out_len = self.entry_alloca(state, i64t, "fb_len");
                let out_cap = self.entry_alloca(state, i64t, "fb_cap");
                let (callee, ty) = self.runtime.str_from_bytes;
                let new_ptr =
                    self.builder
                        .call(ty, callee, &[ptr, len, out_len, out_cap], "frombytes");
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![MirTy::String],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "fbslot");
                let is_none = self.builder.icmp(
                    ICMP_EQ,
                    new_ptr,
                    self.ctx.null_ptr(self.ctx.ptr_ty()),
                    "fb_none",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "fb.none");
                let else_block = self.ctx.append_block(state.llvm_fn, "fb.some");
                let join_block = self.ctx.append_block(state.llvm_fn, "fb.join");
                self.builder.cond_br(is_none, then_block, else_block);
                self.builder.position_at_end(then_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let fb_len = self.builder.load(i64t, out_len, "fblen");
                let fb_cap = self.builder.load(i64t, out_cap, "fbcap");
                let string_val =
                    self.build_aggregate(state, &MirTy::String, &[new_ptr, fb_len, fb_cap], span)?;
                let some_val = self.build_variant(state, &whole, 0, &[string_val], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "fbresult")
            }
            Rvalue::MapNew { key, val } => {
                let map_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Map")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(3));
                let whole = MirTy::Adt {
                    id: map_id,
                    name: "Map".to_string(),
                    args: vec![key.clone(), val.clone()],
                };
                let i64t = self.ctx.int64();
                let ptr = self.ctx.ptr_ty();
                self.build_aggregate(
                    state,
                    &whole,
                    &[
                        self.ctx.null_ptr(ptr),
                        self.ctx.null_ptr(ptr),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.null_ptr(ptr),
                        self.ctx.null_ptr(ptr),
                        self.ctx.null_ptr(ptr),
                        self.ctx.const_int(i64t, 0, false),
                        self.ctx.const_int(i64t, 0, false),
                    ],
                    span,
                )?
            }
            Rvalue::MapInsert { map, key, value } => {
                let (key_ty, val_ty, map_addr) = self.map_header(state, map, span)?;
                let i64t = self.ctx.int64();
                let key_llvm = self.ty(&key_ty);
                let val_llvm = self.ty(&val_ty);
                let key_size = size_of_type(self.tm.data, key_llvm);
                let key_align = align_of_type(self.tm.data, key_llvm) as u64;
                let val_size = size_of_type(self.tm.data, val_llvm);
                let val_align = align_of_type(self.tm.data, val_llvm) as u64;
                let key_slot = self.entry_alloca(state, key_llvm, "mapkey");
                let key_val = self.gen_use(state, *key, span)?;
                self.cleanup_remove_local(state, *key);
                self.builder.store(key_val, key_slot);
                let val_slot = self.entry_alloca(state, val_llvm, "mapval");
                let value_val = self.gen_use(state, *value, span)?;
                self.cleanup_remove_local(state, *value);
                self.builder.store(value_val, val_slot);
                let (hash_fn, _hash_ty) = self.map_hash(state, &key_ty)?;
                let (cmp_fn, _cmp_ty) = self.map_cmp(state, &key_ty)?;
                let out_replaced = self.entry_alloca(state, self.ctx.int8(), "mapreplaced");
                let out_old = self.entry_alloca(state, val_llvm, "mapold");
                let const64 = |v: u64| self.ctx.const_int(i64t, v as u128, false);
                let (callee, ty) = self.runtime.map_insert;
                self.builder.call(
                    ty,
                    callee,
                    &[
                        map_addr,
                        const64(key_size),
                        const64(key_align),
                        const64(val_size),
                        const64(val_align),
                        key_slot,
                        val_slot,
                        hash_fn.as_value(),
                        cmp_fn.as_value(),
                        out_replaced,
                        out_old,
                    ],
                    "mapinsert",
                );
                let replaced = self.builder.load(self.ctx.int8(), out_replaced, "replaced");
                let was = self.builder.icmp(
                    ICMP_NE,
                    replaced,
                    self.ctx.const_int(self.ctx.int8(), 0, false),
                    "was_replaced",
                );
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![val_ty.clone()],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "insertslot");
                let then_block = self.ctx.append_block(state.llvm_fn, "insert.old");
                let else_block = self.ctx.append_block(state.llvm_fn, "insert.new");
                let join_block = self.ctx.append_block(state.llvm_fn, "insert.join");
                self.builder.cond_br(was, then_block, else_block);
                self.builder.position_at_end(then_block);
                let old_val = self.builder.load(val_llvm, out_old, "oldval");
                let some_val = self.build_variant(state, &whole, 0, &[old_val], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "insertresult")
            }
            Rvalue::MapGet { map, key } => {
                let (key_ty, val_ty, map_addr) = self.map_header(state, map, span)?;
                let i64t = self.ctx.int64();
                let key_llvm = self.ty(&key_ty);
                let val_llvm = self.ty(&val_ty);
                let key_size = size_of_type(self.tm.data, key_llvm);
                let val_size = size_of_type(self.tm.data, val_llvm);
                let key_slot = self.entry_alloca(state, key_llvm, "mapkey");
                let key_val = self.gen_use(state, *key, span)?;
                self.builder.store(key_val, key_slot);
                let (hash_fn, _hash_ty) = self.map_hash(state, &key_ty)?;
                let (cmp_fn, _cmp_ty) = self.map_cmp(state, &key_ty)?;
                let const64 = |v: u64| self.ctx.const_int(i64t, v as u128, false);
                let (callee, ty) = self.runtime.map_get;
                let found_ptr = self.builder.call(
                    ty,
                    callee,
                    &[
                        map_addr,
                        const64(key_size),
                        const64(val_size),
                        key_slot,
                        hash_fn.as_value(),
                        cmp_fn.as_value(),
                    ],
                    "mapget",
                );
                let null = self.ctx.null_ptr(self.ctx.ptr_ty());
                let is_none = self.builder.icmp(ICMP_EQ, found_ptr, null, "mapmiss");
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let ref_ty = MirTy::Ref {
                    mutable: false,
                    inner: Box::new(val_ty.clone()),
                };
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![ref_ty],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "getslot");
                let then_block = self.ctx.append_block(state.llvm_fn, "get.none");
                let else_block = self.ctx.append_block(state.llvm_fn, "get.some");
                let join_block = self.ctx.append_block(state.llvm_fn, "get.join");
                self.builder.cond_br(is_none, then_block, else_block);
                self.builder.position_at_end(then_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let some_val = self.build_variant(state, &whole, 0, &[found_ptr], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "getresult")
            }
            Rvalue::MapRemove { map, key } => {
                let (key_ty, val_ty, map_addr) = self.map_header(state, map, span)?;
                let i64t = self.ctx.int64();
                let key_llvm = self.ty(&key_ty);
                let val_llvm = self.ty(&val_ty);
                let key_size = size_of_type(self.tm.data, key_llvm);
                let val_size = size_of_type(self.tm.data, val_llvm);
                let key_slot = self.entry_alloca(state, key_llvm, "mapkey");
                let key_val = self.gen_use(state, *key, span)?;
                self.cleanup_remove_local(state, *key);
                self.builder.store(key_val, key_slot);
                let (hash_fn, _hash_ty) = self.map_hash(state, &key_ty)?;
                let (cmp_fn, _cmp_ty) = self.map_cmp(state, &key_ty)?;
                let out_old = self.entry_alloca(state, val_llvm, "mapold");
                let const64 = |v: u64| self.ctx.const_int(i64t, v as u128, false);
                let (callee, ty) = self.runtime.map_remove;
                let found = self.builder.call(
                    ty,
                    callee,
                    &[
                        map_addr,
                        const64(key_size),
                        const64(val_size),
                        key_slot,
                        hash_fn.as_value(),
                        cmp_fn.as_value(),
                        out_old,
                    ],
                    "mapremove",
                );
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![val_ty.clone()],
                };
                let whole_llvm = self.ty(&whole);
                let slot = self.entry_alloca(state, whole_llvm, "removeslot");
                let was = self.builder.icmp(
                    ICMP_NE,
                    found,
                    self.ctx.const_int(self.ctx.int32(), 0, false),
                    "removed",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "remove.some");
                let else_block = self.ctx.append_block(state.llvm_fn, "remove.none");
                let join_block = self.ctx.append_block(state.llvm_fn, "remove.join");
                self.builder.cond_br(was, then_block, else_block);
                self.builder.position_at_end(then_block);
                let old_val = self.builder.load(val_llvm, out_old, "oldval");
                let some_val = self.build_variant(state, &whole, 0, &[old_val], span)?;
                self.builder.store(some_val, slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                self.builder.load(whole_llvm, slot, "removeresult")
            }
            Rvalue::DynCast { operand, vtable } => {
                self.gen_dyn_cast(state, *operand, *vtable, span)?
            }
            Rvalue::BoxCast {
                operand,
                vtable,
                self_ty,
                ty,
            } => self.gen_box_cast(state, *operand, *vtable, self_ty, ty, span)?,
            Rvalue::CallDyn {
                recv,
                slot,
                args,
                ty,
            } => self.gen_dyn_call(state, *recv, *slot, args, ty, span)?,
            Rvalue::Tuple(elems) => {
                let values: Vec<Value> = elems
                    .iter()
                    .map(|local| self.gen_use(state, *local, span))
                    .collect::<Result<Vec<_>, _>>()?;
                self.cleanup_remove_consumed_args(state, elems);
                let elem_tys: Vec<MirTy> = elems
                    .iter()
                    .map(|local| state.func.local_ty(*local))
                    .collect();
                self.build_aggregate(state, &MirTy::Tuple(elem_tys), &values, span)?
            }
            Rvalue::Array(elems) => {
                let elem_ty = elems
                    .first()
                    .map(|local| state.func.local_ty(*local))
                    .unwrap_or(MirTy::Error);
                let ty = MirTy::Array(Box::new(elem_ty.clone()), elems.len() as u64);
                // Repeated-element arrays (`[0; N]`) fill via a loop at
                // codegen level: N stores crash the O2 optimizer.
                let repeated = !elems.is_empty() && elems.iter().all(|local| *local == elems[0]);
                if repeated && elems.len() > 16 {
                    let value = self.gen_use(state, elems[0], span)?;
                    self.cleanup_remove_consumed_args(state, elems);
                    self.build_array_repeat(state, &ty, &elem_ty, value, elems.len(), span)?
                } else {
                    let values: Vec<Value> = elems
                        .iter()
                        .map(|local| self.gen_use(state, *local, span))
                        .collect::<Result<Vec<_>, _>>()?;
                    self.cleanup_remove_consumed_args(state, elems);
                    self.build_aggregate(state, &ty, &values, span)?
                }
            }
            Rvalue::Struct { ty, fields, .. } => {
                let values: Vec<Value> = fields
                    .iter()
                    .map(|local| self.gen_use(state, *local, span))
                    .collect::<Result<Vec<_>, _>>()?;
                self.cleanup_remove_consumed_args(state, fields);
                self.build_aggregate(state, ty, &values, span)?
            }
            Rvalue::Variant {
                ty: whole,
                variant,
                fields,
                ..
            } => {
                let values: Vec<Value> = fields
                    .iter()
                    .map(|local| self.gen_use(state, *local, span))
                    .collect::<Result<Vec<_>, _>>()?;
                self.cleanup_remove_consumed_args(state, fields);
                self.build_variant(state, whole, *variant, &values, span)?
            }
            Rvalue::Range {
                start,
                end,
                inclusive,
                elem,
            } => {
                let start_value = self.gen_use(state, *start, span)?;
                let end_value = self.gen_use(state, *end, span)?;
                let _ = inclusive;
                let range_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Range")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(4));
                let whole = MirTy::Adt {
                    id: range_id,
                    name: "Range".to_string(),
                    args: vec![elem.clone()],
                };
                self.build_aggregate(state, &whole, &[start_value, end_value], span)?
            }
        })
    }

    fn gen_const(
        &mut self,
        state: &mut FnState,
        constant: &Constant,
        _span: Span,
        dest_ty: Option<&MirTy>,
    ) -> Result<Value, String> {
        Ok(match constant {
            Constant::Bool(value) => self
                .ctx
                .const_int(self.ctx.int1(), u128::from(*value), false),
            Constant::Int { value, ty } => self.const_like(ty, *value),
            Constant::Float(value) => {
                let ty = match dest_ty {
                    Some(MirTy::F32) => self.ctx.float_ty(),
                    _ => self.ctx.double_ty(),
                };
                self.ctx.const_real(ty, *value)
            }
            Constant::Char(value) => self.ctx.const_int(self.ctx.int32(), *value as u128, false),
            Constant::Str(text) => {
                // `&str` destinations get the fat (ptr, len) form; the
                // alloca is sized by the destination type.
                let ty = match dest_ty {
                    Some(MirTy::Str) => MirTy::Str,
                    _ => MirTy::String,
                };
                self.build_string_value(state, text, &ty)?
            }
            Constant::Unit => self.ctx.undef(self.ctx.struct_ty(&[])),
        })
    }

    fn build_string_value(
        &mut self,
        _state: &mut FnState,
        text: &str,
        ty: &MirTy,
    ) -> Result<Value, String> {
        let bytes = text.as_bytes();
        let global = self.string_global(bytes);
        let ptr = const_bitcast(global, self.ctx.ptr_ty());
        let len = self
            .ctx
            .const_int(self.ctx.int64(), bytes.len() as u128, false);
        let struct_ty = self.ty(ty);
        let mut value = self.ctx.undef(struct_ty);
        value = self.builder.insert_value(value, ptr, 0, "str0");
        value = self.builder.insert_value(value, len, 1, "str1");
        if matches!(ty, MirTy::String) {
            // Capacity 0 marks a static literal buffer: growth copies
            // out of it without freeing (zyl_vec_ensure's cap==0 path).
            let zero = self.ctx.const_int(self.ctx.int64(), 0, false);
            value = self.builder.insert_value(value, zero, 2, "str2");
        }
        Ok(value)
    }

    fn build_aggregate(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        values: &[Value],
        _span: Span,
    ) -> Result<Value, String> {
        let agg_ty = self.ty(ty);
        let slot = self.entry_alloca(state, agg_ty, "agg");
        let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
        for (index, value) in values.iter().enumerate() {
            let idx = self.ctx.const_int(self.ctx.int32(), index as u128, false);
            let field_ptr = self.builder.gep(agg_ty, slot, &[zero, idx], "aggf");
            self.builder.store(*value, field_ptr);
        }
        Ok(self.builder.load(agg_ty, slot, "aggload"))
    }

    fn build_array_repeat(
        &mut self,
        state: &mut FnState,
        ty: &MirTy,
        elem_ty: &MirTy,
        value: Value,
        count: usize,
        _span: Span,
    ) -> Result<Value, String> {
        // Byte-sized elements fill with one memset (the O3 optimizer
        // chokes on per-element stores for large repeats).
        if matches!(elem_ty, MirTy::U8 | MirTy::I8 | MirTy::Bool) {
            let agg_ty = self.ty(ty);
            let slot = self.entry_alloca(state, agg_ty, "aggmemset");
            let byte = if matches!(elem_ty, MirTy::Bool) {
                self.builder.zext(value, self.ctx.int8(), "msbyte")
            } else {
                value
            };
            let ptr_ty = self.ctx.ptr_ty();
            let i64t = self.ctx.int64();
            let key = "llvm.memset".to_string();
            let (func, fn_ty) = if let Some(entry) = self.intrinsics.get(&key) {
                *entry
            } else {
                let func = self.module.intrinsic("llvm.memset", &[ptr_ty, i64t])?;
                let declared_ty = self.ctx.fn_ty(
                    self.ctx.void_ty(),
                    &[ptr_ty, self.ctx.int8(), i64t, self.ctx.int1()],
                );
                self.intrinsics.insert(key, (func, declared_ty));
                (func, declared_ty)
            };
            let len = self.ctx.const_int(i64t, count as u128, false);
            let false_ty = self.ctx.const_int(self.ctx.int1(), 0, false);
            self.builder
                .call(fn_ty, func, &[slot, byte, len, false_ty], "memset");
            return Ok(self.builder.load(agg_ty, slot, "aggmemset.load"));
        }
        let agg_ty = self.ty(ty);
        let elem_llvm_ty = self.ty(elem_ty);
        let slot = self.entry_alloca(state, agg_ty, "aggrepeat");
        let elem_slot = self.entry_alloca(state, elem_llvm_ty, "aggrepeat.elem");
        self.builder.store(value, elem_slot);
        let i32t = self.ctx.int32();
        let counter = self.entry_alloca(state, i32t, "aggrepeat.i");
        self.builder
            .store(self.ctx.const_int(i32t, 0, false), counter);
        let header = self.ctx.append_block(state.llvm_fn, "aggrepeat.head");
        let body = self.ctx.append_block(state.llvm_fn, "aggrepeat.body");
        let exit = self.ctx.append_block(state.llvm_fn, "aggrepeat.exit");
        self.builder.br(header);
        self.set_builder(state, header);
        let i = self.builder.load(i32t, counter, "aggrepeat.i");
        let limit = self.ctx.const_int(i32t, count as u128, false);
        let cond = self.builder.icmp(ICMP_SLT, i, limit, "aggrepeat.lt");
        self.builder.cond_br(cond, body, exit);
        self.set_builder(state, body);
        let i = self.builder.load(i32t, counter, "aggrepeat.i");
        let elem = self.builder.load(elem_llvm_ty, elem_slot, "aggrepeat.e");
        let zero = self.ctx.const_int(i32t, 0, false);
        let field_ptr = self.builder.gep(agg_ty, slot, &[zero, i], "aggrepeat.f");
        self.builder.store(elem, field_ptr);
        let next = self
            .builder
            .add(i, self.ctx.const_int(i32t, 1, false), "aggrepeat.next");
        self.builder.store(next, counter);
        self.builder.br(header);
        self.set_builder(state, exit);
        Ok(self.builder.load(agg_ty, slot, "aggrepeat.load"))
    }

    fn build_variant(
        &mut self,
        state: &mut FnState,
        whole: &MirTy,
        variant: usize,
        values: &[Value],
        span: Span,
    ) -> Result<Value, String> {
        let (adt, args) = whole.adt().expect("variant whole type");
        let def = self.program.adt(adt).ok_or("missing adt")?;
        let enum_ty = self.ty(whole);
        let slot = self.entry_alloca(state, enum_ty, "enumslot");
        let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
        let one = self.ctx.const_int(self.ctx.int32(), 1, false);
        let tag_ptr = self.builder.gep(enum_ty, slot, &[zero, zero], "tagptr");
        self.builder.store(
            self.ctx.const_int(self.ctx.int8(), variant as u128, false),
            tag_ptr,
        );
        if !values.is_empty() {
            let field_tys = self.variant_field_tys(adt, args, variant);
            let payload_ty = MirTy::Tuple(field_tys);
            let payload_value = self.build_aggregate(state, &payload_ty, values, span)?;
            let payload_ptr = self.builder.gep(enum_ty, slot, &[zero, one], "payptr");
            self.builder.store(payload_value, payload_ptr);
        }
        let _ = def;
        Ok(self.builder.load(enum_ty, slot, "enumload"))
    }

    fn variant_field_tys(&self, adt: AdtId, args: &[MirTy], variant: usize) -> Vec<MirTy> {
        let Some(def) = self.program.adt(adt) else {
            return Vec::new();
        };
        let Some(variant_def) = def.variants.get(variant) else {
            return Vec::new();
        };
        Program::instantiate(&variant_def.fields, args)
    }

    fn struct_field_tys(&self, whole: &MirTy) -> Vec<MirTy> {
        let Some((adt, args)) = whole.adt() else {
            return Vec::new();
        };
        let Some(def) = self.program.adt(adt) else {
            return Vec::new();
        };
        Program::instantiate(&def.fields, args)
    }

    fn field_ty_of(&self, base_ty: &MirTy, index: usize) -> MirTy {
        match base_ty.deref_ref() {
            MirTy::Tuple(elems) => elems.get(index).cloned().unwrap_or(MirTy::Error),
            MirTy::Adt { .. } => self
                .struct_field_tys(base_ty.deref_ref())
                .get(index)
                .cloned()
                .unwrap_or(MirTy::Error),
            _ => MirTy::Error,
        }
    }

    fn place_ty_of(&self, state: &FnState, place: &Place) -> MirTy {
        match place {
            Place::Local(id) => state.func.local_ty(*id),
            Place::Deref(base) => {
                let base_ty = self.place_ty_of(state, base);
                match &base_ty {
                    // `Place::Deref` over a `Box<Concrete>` reads the pointee.
                    MirTy::Adt { name, args, .. } if name == "Box" && args.len() == 1 => {
                        args[0].clone()
                    }
                    _ => base_ty.deref_ref().clone(),
                }
            }
            Place::Field(base, index) => {
                let base_ty = self.place_ty_of(state, base);
                self.field_ty_of(&base_ty, *index)
            }
            Place::Index(base, _) => {
                let base_ty = self.place_ty_of(state, base);
                index_elem_ty(&base_ty)
            }
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty_of(state, base);
                match base_ty.deref_ref() {
                    MirTy::Adt { id, args, .. } => self
                        .variant_field_tys(*id, args, *variant)
                        .get(*index)
                        .cloned()
                        .unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                }
            }
        }
    }

    fn gen_place_addr(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<Value, String> {
        match place {
            Place::Local(id) => Ok(state.allocas[id]),
            Place::Deref(base) => {
                let base_addr = self.gen_place_addr(state, base, span)?;
                let base_ty = self.place_ty_of(state, base);
                let _ = base_ty;
                Ok(self.builder.load(self.ctx.ptr_ty(), base_addr, "derefaddr"))
            }
            Place::Field(base, index) => self.gen_place_addr_field(state, base, *index, span),
            Place::Index(base, index) => self.gen_place_addr_index(state, base, *index, span),
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty_of(state, base);
                let (adt, args) = match base_ty.deref_ref() {
                    MirTy::Adt { id, args, .. } => (*id, args.clone()),
                    other => return Err(format!("payload place on `{other}`")),
                };
                let base_addr = self.gen_place_addr(state, base, span)?;
                // Through a reference: load through it first.
                let base_addr = if matches!(base_ty, MirTy::Ref { .. }) {
                    self.builder
                        .load(self.ctx.ptr_ty(), base_addr, "payloadbase")
                } else {
                    base_addr
                };
                let enum_ty = self.ty(&MirTy::Adt {
                    id: adt,
                    name: String::new(),
                    args: args.clone(),
                });
                let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                let one = self.ctx.const_int(self.ctx.int32(), 1, false);
                let payload_ptr = self
                    .builder
                    .gep(enum_ty, base_addr, &[zero, one], "payloadptr");
                let payload_tys = self.variant_field_tys(adt, &args, *variant);
                let payload_struct_ty = self.ty(&MirTy::Tuple(payload_tys));
                Ok(self.builder.gep(
                    payload_struct_ty,
                    payload_ptr,
                    &[
                        zero,
                        self.ctx.const_int(self.ctx.int32(), *index as u128, false),
                    ],
                    "payloadfield",
                ))
            }
        }
    }

    fn aggregate_addr(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<(Value, MirTy), String> {
        // Address of an aggregate value, dereferencing references.
        let ty = self.place_ty_of(state, place);
        if matches!(ty, MirTy::Ref { .. } | MirTy::RawPtr { .. }) {
            let addr = self.gen_place_addr(state, &Place::Deref(Box::new(place.clone())), span)?;
            return Ok((addr, ty.deref_ref().clone()));
        }
        let addr = self.gen_place_addr(state, place, span)?;
        Ok((addr, ty))
    }

    fn gen_place_addr_field(
        &mut self,
        state: &mut FnState,
        base: &Place,
        index: usize,
        span: Span,
    ) -> Result<Value, String> {
        let (addr, base_ty) = self.aggregate_addr(state, base, span)?;
        let agg_ty = self.ty(&base_ty);
        let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
        let idx = self.ctx.const_int(self.ctx.int32(), index as u128, false);
        Ok(self.builder.gep(agg_ty, addr, &[zero, idx], "field"))
    }

    fn gen_place_addr_index(
        &mut self,
        state: &mut FnState,
        base: &Place,
        index_local: LocalId,
        span: Span,
    ) -> Result<Value, String> {
        // Raw-pointer bases index by the pointer value itself;
        // `aggregate_addr` would dereference it to the pointee.
        let base_ty0 = self.place_ty_of(state, base);
        if let MirTy::RawPtr { inner, .. } = base_ty0.clone() {
            let idx = self.gen_use(state, index_local, span)?;
            let base_addr = self.gen_place_addr(state, base, span)?;
            let ptr = self.builder.load(self.ctx.ptr_ty(), base_addr, "rawptr");
            let elem_llvm_ty = self.ty(&inner);
            return Ok(self.builder.gep(elem_llvm_ty, ptr, &[idx], "rawindex"));
        }
        let (addr, base_ty) = self.aggregate_addr(state, base, span)?;
        let idx = self.gen_use(state, index_local, span)?;
        match base_ty.clone() {
            MirTy::Array(_elem, count) => {
                // Bounds-check against the constant length (optimizer
                // removes it when the index is provably in range).
                let len = self.ctx.const_int(self.ctx.int64(), count as u128, false);
                let idx64 = self.as_i64(state, idx, &state.func.local_ty(index_local));
                self.check_bounds(state, idx64, len, span);
                let agg_ty = self.ty(&base_ty);
                let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                Ok(self.builder.gep(agg_ty, addr, &[zero, idx], "index"))
            }
            MirTy::Adt { name, args, .. } if name == "Vec" => {
                let agg_ty = self.ty(&base_ty);
                let vec_value = self.builder.load(agg_ty, addr, "vec");
                let ptr = self.builder.extract_value(vec_value, 0, "vecptr");
                let len = self.builder.extract_value(vec_value, 1, "veclen");
                let idx64 = self.as_i64(state, idx, &state.func.local_ty(index_local));
                self.check_bounds(state, idx64, len, span);
                let elem_ty = args.first().cloned().unwrap_or(MirTy::Error);
                let elem_llvm_ty = self.ty(&elem_ty);
                Ok(self.builder.gep(elem_llvm_ty, ptr, &[idx], "index"))
            }
            MirTy::Slice(_) | MirTy::Str | MirTy::String => {
                let agg_ty = self.ty(&base_ty);
                let slice_value = self.builder.load(agg_ty, addr, "slice");
                let ptr = self.builder.extract_value(slice_value, 0, "sliceptr");
                let len = self.builder.extract_value(slice_value, 1, "slicelen");
                let idx64 = self.as_i64(state, idx, &state.func.local_ty(index_local));
                self.check_bounds(state, idx64, len, span);
                let elem_ty = index_elem_ty(&base_ty);
                let elem_llvm_ty = self.ty(&elem_ty);
                Ok(self.builder.gep(elem_llvm_ty, ptr, &[idx], "index"))
            }
            MirTy::RawPtr { inner, .. } => {
                // Raw-pointer indexing (unsafe in source): no bounds
                // check — the caller owns the invariant, like `*p`.
                let elem_llvm_ty = self.ty(&inner);
                let ptr = self.builder.load(self.ctx.ptr_ty(), addr, "rawptr");
                Ok(self.builder.gep(elem_llvm_ty, ptr, &[idx], "rawindex"))
            }
            _ => Err(format!("cannot index type `{base_ty}`")),
        }
    }

    fn as_i64(&mut self, _state: &FnState, value: Value, from: &MirTy) -> Value {
        let i64t = self.ctx.int64();
        match from {
            MirTy::Int | MirTy::U64 => value,
            MirTy::Bool => self.builder.zext(value, i64t, "to64"),
            ty if ty.is_signed() => self.builder.sext(value, i64t, "to64"),
            ty if ty.is_integral() => self.builder.zext(value, i64t, "to64"),
            _ => value,
        }
    }

    fn gen_len(&mut self, state: &mut FnState, place: &Place, span: Span) -> Result<Value, String> {
        let ty = self.place_ty_of(state, place);
        match ty.deref_ref().clone() {
            MirTy::Array(_, count) => {
                Ok(self.ctx.const_int(self.ctx.int64(), count as u128, false))
            }
            MirTy::Slice(_) | MirTy::Str | MirTy::String => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let agg_ty = self.ty(&base_ty);
                let loaded = self.builder.load(agg_ty, addr, "lenagg");
                Ok(self.builder.extract_value(loaded, 1, "len"))
            }
            MirTy::Adt { name, .. } if name == "ArenaVec" => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let agg_ty = self.ty(&base_ty);
                let loaded = self.builder.load(agg_ty, addr, "lenagg");
                Ok(self.builder.extract_value(loaded, 2, "len"))
            }
            MirTy::Adt { name, .. } if name == "Vec" => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let agg_ty = self.ty(&base_ty);
                let loaded = self.builder.load(agg_ty, addr, "lenagg");
                Ok(self.builder.extract_value(loaded, 1, "len"))
            }
            MirTy::Adt { name, .. } if name == "Map" => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let agg_ty = self.ty(&base_ty);
                let loaded = self.builder.load(agg_ty, addr, "lenagg");
                Ok(self.builder.extract_value(loaded, 2, "len"))
            }
            MirTy::Adt { name, .. } if name == "Range" => {
                let (addr, base_ty) = self.aggregate_addr(state, place, span)?;
                let agg_ty = self.ty(&base_ty);
                let start_ptr = {
                    let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                    let idx = self.ctx.const_int(self.ctx.int32(), 0, false);
                    self.builder.gep(agg_ty, addr, &[zero, idx], "rangestart")
                };
                let end_ptr = {
                    let zero = self.ctx.const_int(self.ctx.int32(), 0, false);
                    let idx = self.ctx.const_int(self.ctx.int32(), 1, false);
                    self.builder.gep(agg_ty, addr, &[zero, idx], "rangeend")
                };
                let elem = self
                    .struct_field_tys(&base_ty)
                    .into_iter()
                    .next()
                    .unwrap_or(MirTy::Int);
                let elem_ty = self.ty(&elem);
                let start = self.builder.load(elem_ty, start_ptr, "start");
                let end = self.builder.load(elem_ty, end_ptr, "end");
                let start64 = self.as_i64(state, start, &elem);
                let end64 = self.as_i64(state, end, &elem);
                let diff = self.builder.sub(end64, start64, "rangelen");
                Ok(diff)
            }
            _ => Err(format!("type `{ty}` has no length")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn gen_binary(
        &mut self,
        state: &mut FnState,
        op: BinOp,
        lhs_local: LocalId,
        rhs_local: LocalId,
        checked: bool,
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        let lhs = self.gen_use(state, lhs_local, span)?;
        let rhs = self.gen_use(state, rhs_local, span)?;
        let lhs_ty = state.func.local_ty(lhs_local);
        // Raw-pointer arithmetic (unsafe in source): `p ± i` is a GEP
        // by element, `p - q` the element distance.
        let lhs_raw_inner = match lhs_ty.clone() {
            MirTy::RawPtr { inner, .. } => Some(*inner),
            _ => match lhs_ty.deref_ref().clone() {
                MirTy::RawPtr { inner, .. } => Some(*inner),
                _ => None,
            },
        };
        if let Some(inner) = lhs_raw_inner
            && matches!(op, BinOp::Add | BinOp::Sub)
        {
            let i64t = self.ctx.int64();
            let elem_llvm = self.ty(&inner);
            let rhs_ty = state.func.local_ty(rhs_local);
            if matches!(rhs_ty, MirTy::RawPtr { .. })
                || matches!(rhs_ty.deref_ref(), MirTy::RawPtr { .. })
            {
                let li = self.builder.ptrtoint(lhs, i64t, "ptrdiff.l");
                let ri = self.builder.ptrtoint(rhs, i64t, "ptrdiff.r");
                let d = self.builder.sub(li, ri, "ptrdiff");
                let size = size_of_type(self.tm.data, elem_llvm).max(1);
                return Ok(self.builder.sdiv(
                    d,
                    self.ctx.const_int(i64t, size as u128, false),
                    "ptrdiff.n",
                ));
            }
            let idx = self.as_i64(state, rhs, &rhs_ty);
            let idx = if matches!(op, BinOp::Sub) {
                self.builder
                    .sub(self.ctx.const_int(i64t, 0, false), idx, "ptrneg")
            } else {
                idx
            };
            return Ok(self.builder.gep(elem_llvm, lhs, &[idx], "ptradd"));
        }
        // String equality: aggregates cannot icmp. Compare lengths,
        // then bytes via the runtime helper (guarded so a shorter
        // operand is never over-read).
        if matches!(lhs_ty.deref_ref(), MirTy::String | MirTy::Str)
            && matches!(op, BinOp::Eq | BinOp::Ne)
        {
            // `&str` operands arrive as a pointer to the fat struct;
            // load through it before extracting ptr/len.
            let rhs_ty = state.func.local_ty(rhs_local);
            let load_str = |this: &mut Self, value: Value, ty: &MirTy| {
                if matches!(ty, MirTy::Ref { .. }) {
                    let inner = ty.deref_ref().clone();
                    let agg_ty = this.ty(&inner);
                    this.builder.load(agg_ty, value, "strref")
                } else {
                    value
                }
            };
            let lhs = load_str(self, lhs, &lhs_ty);
            let rhs = load_str(self, rhs, &rhs_ty);
            let l_ptr = self.builder.extract_value(lhs, 0, "strlptr");
            let l_len = self.builder.extract_value(lhs, 1, "strllen");
            let r_ptr = self.builder.extract_value(rhs, 0, "strrptr");
            let r_len = self.builder.extract_value(rhs, 1, "strrlen");
            let len_eq = self.builder.icmp(ICMP_EQ, l_len, r_len, "strlen.eq");
            let result_slot = self.entry_alloca(state, self.ctx.int1(), "streq");
            let call_block = self.ctx.append_block(state.llvm_fn, "streq.bytes");
            let false_block = self.ctx.append_block(state.llvm_fn, "streq.len");
            let join_block = self.ctx.append_block(state.llvm_fn, "streq.join");
            self.builder.cond_br(len_eq, call_block, false_block);
            self.set_builder(state, call_block);
            let (callee, ty) = self.runtime.bytes_eq;
            let bytes = self
                .builder
                .call(ty, callee, &[l_ptr, r_ptr, l_len], "streq.call");
            let is_eq = self.builder.icmp(
                ICMP_NE,
                bytes,
                self.ctx.const_int(self.ctx.int32(), 0, false),
                "streq.ne0",
            );
            let value = if op == BinOp::Eq {
                is_eq
            } else {
                self.builder.icmp(
                    ICMP_EQ,
                    is_eq,
                    self.ctx.const_int(self.ctx.int1(), 0, false),
                    "streq.not",
                )
            };
            self.builder.store(value, result_slot);
            self.builder.br(join_block);
            self.set_builder(state, false_block);
            let ne_const = self
                .ctx
                .const_int(self.ctx.int1(), u128::from(op == BinOp::Ne), false);
            self.builder.store(ne_const, result_slot);
            self.builder.br(join_block);
            self.set_builder(state, join_block);
            return Ok(self
                .builder
                .load(self.ctx.int1(), result_slot, "streq.result"));
        }
        if lhs_ty.is_float() {
            return Ok(match op {
                BinOp::Add => self.builder.fadd(lhs, rhs, "fadd"),
                BinOp::Sub => self.builder.fsub(lhs, rhs, "fsub"),
                BinOp::Mul => self.builder.fmul(lhs, rhs, "fmul"),
                BinOp::Div => self.builder.fdiv(lhs, rhs, "fdiv"),
                BinOp::Rem => self.builder.frem(lhs, rhs, "frem"),
                BinOp::Eq => self.builder.fcmp(OEQ, lhs, rhs, "fcmp"),
                BinOp::Ne => self.builder.fcmp(ONE, lhs, rhs, "fcmp"),
                BinOp::Lt => self.builder.fcmp(OLT, lhs, rhs, "fcmp"),
                BinOp::Le => self.builder.fcmp(OLE, lhs, rhs, "fcmp"),
                BinOp::Gt => self.builder.fcmp(OGT, lhs, rhs, "fcmp"),
                BinOp::Ge => self.builder.fcmp(OGE, lhs, rhs, "fcmp"),
                _ => lhs,
            });
        }
        if matches!(lhs_ty, MirTy::Bool) {
            return Ok(match op {
                BinOp::Eq => self.builder.icmp(ICMP_EQ, lhs, rhs, "cmpeq"),
                BinOp::Ne => self.builder.icmp(ICMP_NE, lhs, rhs, "cmpne"),
                _ => lhs,
            });
        }
        // Integer comparisons.
        let signed = lhs_ty.is_signed();
        if op.is_comparison() {
            let pred = match (signed, op) {
                (true, BinOp::Eq) | (false, BinOp::Eq) => ICMP_EQ,
                (true, BinOp::Ne) | (false, BinOp::Ne) => ICMP_NE,
                (true, BinOp::Lt) => ICMP_SLT,
                (true, BinOp::Le) => ICMP_SLE,
                (true, BinOp::Gt) => ICMP_SGT,
                (true, BinOp::Ge) => ICMP_SGE,
                (false, BinOp::Lt) => ICMP_ULT,
                (false, BinOp::Le) => ICMP_ULE,
                (false, BinOp::Gt) => ICMP_UGT,
                (false, BinOp::Ge) => ICMP_UGE,
                _ => ICMP_EQ,
            };
            return Ok(self.builder.icmp(pred, lhs, rhs, "icmp"));
        }
        match op {
            BinOp::SatAdd | BinOp::SatSub | BinOp::SatMul => {
                let name = match op {
                    BinOp::SatAdd => "add",
                    BinOp::SatSub => "sub",
                    _ => "mul",
                };
                self.gen_saturating_arith(state, name, lhs, rhs, ty, span)
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                if checked {
                    let name = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        _ => "mul",
                    };
                    self.gen_checked_arith_op(state, name, lhs, rhs, ty, span)
                } else {
                    Ok(match op {
                        BinOp::Add => self.builder.add(lhs, rhs, "add"),
                        BinOp::Sub => self.builder.sub(lhs, rhs, "sub"),
                        _ => self.builder.mul(lhs, rhs, "mul"),
                    })
                }
            }
            BinOp::Div | BinOp::Rem => {
                let op_name = if op == BinOp::Div { "/" } else { "%" };
                let zero = self.const_like(ty, 0);
                let is_zero = self.builder.icmp(ICMP_EQ, rhs, zero, "divzero");
                let panic_zero = self.panic_block_static(
                    state,
                    &format!("division by zero in `{op_name}`"),
                    span,
                );
                let ok_block = self.ctx.append_block(state.llvm_fn, "div.ok");
                self.builder.cond_br(is_zero, panic_zero, ok_block);
                self.set_builder(state, ok_block);
                // The `MIN / -1` overflow branch is the only part of
                // division `checked` governs (division by zero panics
                // unconditionally, matching the interpreter). Range
                // elision flips `checked` off only where the pair is
                // proven impossible, so the poison case is unreachable.
                if ty.is_signed() && checked {
                    let (min, _) = ty.int_range().expect("signed range");
                    let min_value = self.const_like(ty, min as u128);
                    let neg_one = self.const_like(ty, u128::MAX);
                    let is_min = self.builder.icmp(ICMP_EQ, lhs, min_value, "ismin");
                    let is_neg_one = self.builder.icmp(ICMP_EQ, rhs, neg_one, "isnegone");
                    let bad = self.builder.and(is_min, is_neg_one, "divbad");
                    let panic_ovf = self.panic_block_static(
                        state,
                        &format!("integer overflow in `{op_name}`"),
                        span,
                    );
                    let ok2 = self.ctx.append_block(state.llvm_fn, "div.ok2");
                    self.builder.cond_br(bad, panic_ovf, ok2);
                    self.set_builder(state, ok2);
                }
                Ok(if ty.is_signed() {
                    if op == BinOp::Div {
                        self.builder.sdiv(lhs, rhs, "sdiv")
                    } else {
                        self.builder.srem(lhs, rhs, "srem")
                    }
                } else if op == BinOp::Div {
                    self.builder.udiv(lhs, rhs, "udiv")
                } else {
                    self.builder.urem(lhs, rhs, "urem")
                })
            }
            BinOp::Shl => Ok(self.builder.shl(lhs, rhs, "shl")),
            BinOp::Shr => Ok(if ty.is_signed() {
                self.builder.ashr(lhs, rhs, "ashr")
            } else {
                self.builder.lshr(lhs, rhs, "lshr")
            }),
            BinOp::BitAnd => Ok(self.builder.and(lhs, rhs, "and")),
            BinOp::BitOr => Ok(self.builder.or(lhs, rhs, "or")),
            BinOp::BitXor => Ok(self.builder.xor(lhs, rhs, "xor")),
            _ => Ok(lhs),
        }
    }

    fn gen_checked_arith(
        &mut self,
        state: &mut FnState,
        op: &str,
        lhs: Value,
        rhs: Value,
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        self.gen_checked_arith_op(state, op, lhs, rhs, ty, span)
    }

    fn gen_checked_arith_op(
        &mut self,
        state: &mut FnState,
        op: &str,
        lhs: Value,
        rhs: Value,
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        let signed = ty.is_signed();
        let intrinsic_name = match (signed, op) {
            (true, "add") => "llvm.sadd.with.overflow",
            (true, "sub") => "llvm.ssub.with.overflow",
            (true, "mul") => "llvm.smul.with.overflow",
            (false, "add") => "llvm.uadd.with.overflow",
            (false, "sub") => "llvm.usub.with.overflow",
            (false, "mul") => "llvm.umul.with.overflow",
            _ => "llvm.sadd.with.overflow",
        };
        let ty_llvm = self.ty(ty);
        let key = format!("{intrinsic_name}|{}", ty);
        let (func, fn_ty) = if let Some(entry) = self.intrinsics.get(&key) {
            *entry
        } else {
            let result_ty = self.ctx.struct_ty(&[ty_llvm, self.ctx.int1()]);
            let func = self.module.intrinsic(intrinsic_name, &[ty_llvm])?;
            let declared_ty = self.ctx.fn_ty(result_ty, &[ty_llvm, ty_llvm]);
            self.intrinsics.insert(key.clone(), (func, declared_ty));
            (func, declared_ty)
        };
        let result = self.builder.call(fn_ty, func, &[lhs, rhs], "checked");
        let value = self.builder.extract_value(result, 0, "checkedres");
        let overflow = self.builder.extract_value(result, 1, "checkedovf");
        let symbol = match op {
            "add" => "+",
            "sub" => "-",
            _ => "*",
        };
        let panic_block =
            self.panic_block_static(state, &format!("integer overflow in `{symbol}`"), span);
        let merge = self.ctx.append_block(state.llvm_fn, "checked.ok");
        self.builder.cond_br(overflow, panic_block, merge);
        self.set_builder(state, merge);
        Ok(value)
    }

    /// Saturating arithmetic: compute through the corresponding
    /// `llvm.*.with.overflow` intrinsic, then select the clamp on
    /// overflow (unsigned sub underflows to 0; signed results clamp
    /// by operand signs).
    fn gen_saturating_arith(
        &mut self,
        _state: &mut FnState,
        op: &str,
        lhs: Value,
        rhs: Value,
        ty: &MirTy,
        _span: Span,
    ) -> Result<Value, String> {
        let signed = ty.is_signed();
        let intrinsic_name = match (signed, op) {
            (true, "add") => "llvm.sadd.with.overflow",
            (true, "sub") => "llvm.ssub.with.overflow",
            (true, "mul") => "llvm.smul.with.overflow",
            (false, "add") => "llvm.uadd.with.overflow",
            (false, "sub") => "llvm.usub.with.overflow",
            (false, "mul") => "llvm.umul.with.overflow",
            _ => "llvm.sadd.with.overflow",
        };
        let ty_llvm = self.ty(ty);
        let key = format!("{intrinsic_name}|{ty}");
        let (func, fn_ty) = if let Some(entry) = self.intrinsics.get(&key) {
            *entry
        } else {
            let result_ty = self.ctx.struct_ty(&[ty_llvm, self.ctx.int1()]);
            let func = self.module.intrinsic(intrinsic_name, &[ty_llvm])?;
            let declared_ty = self.ctx.fn_ty(result_ty, &[ty_llvm, ty_llvm]);
            self.intrinsics.insert(key.clone(), (func, declared_ty));
            (func, declared_ty)
        };
        let result = self.builder.call(fn_ty, func, &[lhs, rhs], "satchecked");
        let value = self.builder.extract_value(result, 0, "satres");
        let overflow = self.builder.extract_value(result, 1, "satovf");
        let bits = ty.bits().max(1);
        let (min_v, max_v): (u128, u128) = if signed {
            if bits >= 128 {
                (i128::MIN as u128, i128::MAX as u128)
            } else {
                (
                    (-(1i128 << (bits - 1))) as u128,
                    ((1i128 << (bits - 1)) - 1) as u128,
                )
            }
        } else if bits >= 128 {
            (0, u128::MAX)
        } else {
            (0, (1u128 << bits) - 1)
        };
        let min_c = self.const_like(ty, min_v);
        let max_c = self.const_like(ty, max_v);
        let zero = self.const_like(ty, 0);
        let clamped = match (signed, op) {
            (false, "sub") => min_c,
            (false, _) => max_c,
            (true, "mul") => {
                let lneg = self.builder.icmp(ICMP_SLT, lhs, zero, "sat.lneg");
                let rneg = self.builder.icmp(ICMP_SLT, rhs, zero, "sat.rneg");
                let differ = self.builder.xor(lneg, rneg, "sat.signs");
                self.builder.select(differ, min_c, max_c, "sat.clamp")
            }
            (true, _) => {
                let nonneg = self.builder.icmp(ICMP_SGE, lhs, zero, "sat.nonneg");
                self.builder.select(nonneg, max_c, min_c, "sat.clamp")
            }
        };
        Ok(self.builder.select(overflow, clamped, value, "sat"))
    }

    fn gen_cast(&mut self, value: Value, from: &MirTy, to: &MirTy) -> Result<Value, String> {
        if from == to {
            return Ok(value);
        }
        let to_ty = self.ty(to);
        if matches!(
            (from.deref_ref(), to.deref_ref()),
            (
                MirTy::Ref { .. } | MirTy::RawPtr { .. },
                MirTy::Ref { .. } | MirTy::RawPtr { .. }
            )
        ) {
            return Ok(self.builder.bitcast(value, to_ty, "castptr"));
        }
        if matches!(to, MirTy::RawPtr { .. }) && from.is_integral() {
            let from_bits = from.bits();
            let widened = if from_bits < 64 {
                self.builder.zext(value, self.ctx.int64(), "castptr")
            } else if from_bits > 64 {
                self.builder.trunc(value, self.ctx.int64(), "castptr")
            } else {
                value
            };
            return Ok(self.builder.inttoptr(widened, to_ty, "castptr"));
        }
        if matches!(from, MirTy::RawPtr { .. }) && to.is_integral() {
            let as_int = self.builder.ptrtoint(value, self.ctx.int64(), "castptr");
            let to_bits = to.bits();
            return Ok(if to_bits < 64 {
                self.builder.trunc(as_int, to_ty, "castptr")
            } else {
                as_int
            });
        }
        if to.is_float() {
            return Ok(if matches!(from, MirTy::Float | MirTy::F32) {
                if matches!(to, MirTy::Float) {
                    self.builder.fpext(value, to_ty, "cast")
                } else {
                    self.builder.fptrunc(value, to_ty, "cast")
                }
            } else if from.is_signed() {
                self.builder.sitofp(value, to_ty, "cast")
            } else {
                self.builder.uitofp(value, to_ty, "cast")
            });
        }
        if from.is_float() {
            return Ok(if to.is_signed() {
                self.builder.fptosi(value, to_ty, "cast")
            } else {
                self.builder.fptoui(value, to_ty, "cast")
            });
        }
        if to.is_integral() || matches!(to, MirTy::Bool) {
            let from_bits = from.bits();
            let to_bits = to.bits();
            return Ok(if to_bits > from_bits {
                if from.is_signed() {
                    self.builder.sext(value, to_ty, "cast")
                } else {
                    self.builder.zext(value, to_ty, "cast")
                }
            } else if to_bits < from_bits {
                self.builder.trunc(value, to_ty, "cast")
            } else {
                value
            });
        }
        Ok(value)
    }

    /// The global array for vtable `index`, created on first use: an
    /// `[N x ptr]` constant of the slot functions, bitcast to `ptr`.
    fn vtable_global(&mut self, index: usize) -> Value {
        if let Some(existing) = self.vtable_globals.get(&index) {
            return *existing;
        }
        let def = &self.program.vtables[index];
        let ptr = self.ctx.ptr_ty();
        // Header first: [drop_fn|null, size, align, methods...]. The
        // drop site reads slots 0..=2 through the fat pointer's vtable
        // without knowing the concrete type; method slots shift by 3.
        let arr_ty = self.ctx.array_ty(ptr, (def.slots.len() + 3) as u64);
        let name = format!("zytv{}", sanitize(&def.self_ty.to_string()));
        let global = self.module.declare_global(arr_ty, &name);
        let self_llvm = self.ty(&def.self_ty);
        let self_size = size_of_type(self.tm.data, self_llvm);
        let self_align = align_of_type(self.tm.data, self_llvm);
        let mut values: Vec<Value> = vec![
            match def.drop_fn {
                Some(fn_index) => const_bitcast(self.functions[fn_index].0.as_value(), ptr),
                None => self.ctx.null_ptr(ptr),
            },
            self.ctx.const_int_to_ptr(ptr, self_size as u128),
            self.ctx.const_int_to_ptr(ptr, self_align as u128),
        ];
        values.extend(
            def.slots
                .iter()
                .map(|fn_index| const_bitcast(self.functions[*fn_index].0.as_value(), ptr)),
        );
        let init = self.ctx.const_array(ptr, &values);
        self.module.set_initializer(global, init);
        self.vtable_globals.insert(index, global);
        global
    }

    fn gen_dyn_cast(
        &mut self,
        state: &mut FnState,
        operand: LocalId,
        vtable: usize,
        span: Span,
    ) -> Result<Value, String> {
        let data = self.gen_use(state, operand, span)?;
        let vtable_ptr = self.vtable_global(vtable);
        let def = &self.program.vtables[vtable];
        let dyn_ty = MirTy::Dyn {
            trait_id: def.trait_id,
            name: def.trait_name.clone(),
            args: Vec::new(),
        };
        self.build_aggregate(state, &dyn_ty, &[data, vtable_ptr], span)
    }

    /// Resolve a `Map` place to `(key_ty, val_ty, header_addr)`, following
    /// `&Map`/`&mut Map` references through `aggregate_addr`.
    fn map_header(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<(MirTy, MirTy, Value), String> {
        let map_ty = self.place_ty_of(state, place);
        let deref = map_ty.deref_ref().clone();
        let (key_ty, val_ty) = match &deref {
            MirTy::Adt { name, args, .. } if name == "Map" && args.len() >= 2 => {
                (args[0].clone(), args[1].clone())
            }
            _ => return Err(format!("type `{map_ty}` is not a Map")),
        };
        let (addr, _) = self.aggregate_addr(state, place, span)?;
        Ok((key_ty, val_ty, addr))
    }

    #[allow(clippy::too_many_arguments)]
    /// Load the `(ptr, len, cap)` triple of a `Vec<T>` place,
    /// returning the place address too (for in-place store-backs).
    /// `Map` uses `map_header` instead.
    fn vec_parts(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<(MirTy, Value, Value, Value, Value), String> {
        let vec_ty = self.place_ty_of(state, place);
        let elem_ty = match &vec_ty.deref_ref() {
            MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
            _ => MirTy::Error,
        };
        let addr = self.gen_place_addr(state, place, span)?;
        let agg_ty = self.ty(&vec_ty.deref_ref().clone());
        let value = self.builder.load(agg_ty, addr, "vecagg");
        let ptr = self.builder.extract_value(value, 0, "vecptr");
        let len = self.builder.extract_value(value, 1, "veclen");
        let cap = self.builder.extract_value(value, 2, "veccap");
        Ok((elem_ty, addr, ptr, len, cap))
    }

    #[allow(clippy::too_many_arguments)]
    /// Load the `(arena, ptr, len, cap)` fields of an `ArenaVec<T>` place.
    fn arena_vec_parts(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<(MirTy, Value, Value, Value, Value, Value), String> {
        let vec_ty = self.place_ty_of(state, place);
        let elem_ty = match &vec_ty.deref_ref() {
            MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
            _ => MirTy::Error,
        };
        let addr = self.gen_place_addr(state, place, span)?;
        let agg_ty = self.ty(&vec_ty.deref_ref().clone());
        let value = self.builder.load(agg_ty, addr, "avecagg");
        let arena = self.builder.extract_value(value, 0, "avecarena");
        let ptr = self.builder.extract_value(value, 1, "avecptr");
        let len = self.builder.extract_value(value, 2, "aveclen");
        let cap = self.builder.extract_value(value, 3, "aveccap");
        Ok((elem_ty, addr, arena, ptr, len, cap))
    }

    /// Generate (once per key type) the `key == key -> i32` comparator
    /// passed to the runtime's map scans: typed equality for scalars,
    /// byte equality otherwise.
    fn map_cmp(&mut self, state: &mut FnState, key_ty: &MirTy) -> Result<(Function, Type), String> {
        let key = key_ty.to_string();
        if let Some(found) = self.map_cmps.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_cmps.len();
        let name = format!("zylmapcmp{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let i32t = self.ctx.int32();
        let fn_ty = self.ctx.fn_ty(i32t, &[ptr, ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let key_llvm = self.ty(key_ty);
        let size = size_of_type(self.tm.data, key_llvm);
        let result = if key_ty.is_float() {
            let a = self.builder.load(key_llvm, params[0], "keya");
            let b = self.builder.load(key_llvm, params[1], "keyb");
            let eq = self.builder.fcmp(OEQ, a, b, "keyeq");
            self.builder.zext(eq, i32t, "keyeq32")
        } else if matches!(key_ty.deref_ref(), MirTy::Str | MirTy::String) {
            // String keys own or borrow a buffer: comparing the inline
            // header bytes would compare pointers/capacities and miss
            // equal content built separately. Compare lengths first,
            // then the bytes; an empty equal-length pair matches even
            // when the buffers differ.
            let fat_ty = self.ty(&key_ty.deref_ref().clone());
            let fat_a = if matches!(key_ty, MirTy::Ref { .. } | MirTy::RawPtr { .. }) {
                let ptr = self.builder.load(self.ctx.ptr_ty(), params[0], "keyaref");
                self.builder.load(fat_ty, ptr, "keya")
            } else {
                self.builder.load(fat_ty, params[0], "keya")
            };
            let fat_b = if matches!(key_ty, MirTy::Ref { .. } | MirTy::RawPtr { .. }) {
                let ptr = self.builder.load(self.ctx.ptr_ty(), params[1], "keybref");
                self.builder.load(fat_ty, ptr, "keyb")
            } else {
                self.builder.load(fat_ty, params[1], "keyb")
            };
            let a_ptr = self.builder.extract_value(fat_a, 0, "keyaptr");
            let a_len = self.builder.extract_value(fat_a, 1, "keyalen");
            let b_ptr = self.builder.extract_value(fat_b, 0, "keybptr");
            let b_len = self.builder.extract_value(fat_b, 1, "keyblen");
            let i64t = self.ctx.int64();
            let zero = self.ctx.const_int(i64t, 0, false);
            let len_eq = self.builder.icmp(ICMP_EQ, a_len, b_len, "keyleneq");
            let cmp_len = self.builder.select(len_eq, a_len, zero, "keycmplen");
            let (callee, ty) = self.runtime.bytes_eq;
            let bytes = self
                .builder
                .call(ty, callee, &[a_ptr, b_ptr, cmp_len], "keybytes");
            let bytes_ok = self.builder.icmp(
                ICMP_NE,
                bytes,
                self.ctx.const_int(i32t, 0, false),
                "keybytesok",
            );
            let empty = self.builder.icmp(ICMP_EQ, cmp_len, zero, "keyempty");
            let content_ok = self.builder.or(empty, bytes_ok, "keycontentok");
            let eq = self.builder.and(len_eq, content_ok, "keyeq");
            self.builder.zext(eq, i32t, "keyeq32")
        } else if key_ty.is_integral()
            || matches!(key_ty, MirTy::Bool)
            || matches!(key_ty, MirTy::Char)
        {
            let a = self.builder.load(key_llvm, params[0], "keya");
            let b = self.builder.load(key_llvm, params[1], "keyb");
            let eq = self.builder.icmp(ICMP_EQ, a, b, "keyeq");
            self.builder.zext(eq, i32t, "keyeq32")
        } else {
            let (callee, ty) = self.runtime.bytes_eq;
            let i64t = self.ctx.int64();
            self.builder.call(
                ty,
                callee,
                &[
                    params[0],
                    params[1],
                    self.ctx.const_int(i64t, size as u128, false),
                ],
                "keybytes",
            )
        };
        self.builder.ret(result);
        self.builder.position_at_end(saved);
        self.map_cmps.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    /// Generate (once per key type) the `key -> u64` hasher passed to
    /// the runtime's map probe/insert paths.
    fn map_hash(
        &mut self,
        state: &mut FnState,
        key_ty: &MirTy,
    ) -> Result<(Function, Type), String> {
        let key = key_ty.to_string();
        if let Some(found) = self.map_hashes.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_hashes.len();
        let name = format!("zylmaphash{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let i64t = self.ctx.int64();
        let fn_ty = self.ctx.fn_ty(i64t, &[ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let key_llvm = self.ty(key_ty);
        let result = if key_ty.is_float() {
            let i32t = self.ctx.int32();
            let key_val = self.builder.load(key_llvm, params[0], "hashkey");
            let zero = self.ctx.const_real(key_llvm, 0.0);
            let is_zero = self.builder.fcmp(OEQ, key_val, zero, "hashzero");
            let canonical = self.builder.select(is_zero, zero, key_val, "hashcanon");
            let bits = if matches!(key_ty, MirTy::F32) {
                let bits32 = self.builder.bitcast(canonical, i32t, "hashbits32");
                self.builder.zext(bits32, i64t, "hashbits")
            } else {
                self.builder.bitcast(canonical, i64t, "hashbits")
            };
            let (callee, ty) = self.runtime.map_hash_u64;
            self.builder.call(ty, callee, &[bits], "keyhash")
        } else if matches!(key_ty.deref_ref(), MirTy::Str | MirTy::String) {
            let fat_ty = self.ty(&key_ty.deref_ref().clone());
            let fat = if matches!(key_ty, MirTy::Ref { .. } | MirTy::RawPtr { .. }) {
                let ref_ptr = self.builder.load(self.ctx.ptr_ty(), params[0], "hashkeyref");
                self.builder.load(fat_ty, ref_ptr, "hashkey")
            } else {
                self.builder.load(fat_ty, params[0], "hashkey")
            };
            let key_ptr = self.builder.extract_value(fat, 0, "hashkeyptr");
            let key_len = self.builder.extract_value(fat, 1, "hashkeylen");
            let (callee, ty) = self.runtime.map_hash_bytes;
            self.builder.call(ty, callee, &[key_ptr, key_len], "keyhash")
        } else if key_ty.is_integral()
            || matches!(key_ty, MirTy::Bool)
            || matches!(key_ty, MirTy::Char)
        {
            let loaded = self.builder.load(key_llvm, params[0], "hashkey");
            let bits = if matches!(key_ty, MirTy::Int | MirTy::U64) {
                loaded
            } else if matches!(key_ty, MirTy::I128 | MirTy::U128) {
                self.builder.trunc(loaded, i64t, "hashbits")
            } else {
                self.builder.zext(loaded, i64t, "hashbits")
            };
            let (callee, ty) = self.runtime.map_hash_u64;
            self.builder.call(ty, callee, &[bits], "keyhash")
        } else {
            let size = size_of_type(self.tm.data, key_llvm);
            let (callee, ty) = self.runtime.map_hash_bytes;
            self.builder.call(
                ty,
                callee,
                &[params[0], self.ctx.const_int(i64t, size as u128, false)],
                "keyhash",
            )
        };
        self.builder.ret(result);
        self.builder.position_at_end(saved);
        self.map_hashes.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    /// Load the `(ptr, len, cap)` triple of a `string`/`&str` place,
    /// returning the place address too (for in-place store-backs).
    fn str_parts(
        &mut self,
        state: &mut FnState,
        place: &Place,
        span: Span,
    ) -> Result<(Value, Value, Value, Value), String> {
        let ty = self.place_ty_of(state, place);
        let mut addr = self.gen_place_addr(state, place, span)?;
        // Reference places hold a pointer: load through it first.
        if matches!(ty, MirTy::Ref { .. }) {
            addr = self.builder.load(self.ctx.ptr_ty(), addr, "strrefaddr");
        }
        let agg_ty = self.ty(&ty.deref_ref().clone());
        let value = self.builder.load(agg_ty, addr, "stragg");
        let ptr = self.builder.extract_value(value, 0, "strptr");
        let len = self.builder.extract_value(value, 1, "strlen");
        // `&str` fats have no capacity word: report len (push ops are
        // rejected for &str receivers in sema, so cap is unread there).
        let cap = if matches!(ty.deref_ref(), MirTy::Str) {
            len
        } else {
            self.builder.extract_value(value, 2, "strcap")
        };
        Ok((addr, ptr, len, cap))
    }

    /// `(ptr, len)` of an `&str` argument local (fat value or ref to it).
    fn str_arg_parts(
        &mut self,
        state: &mut FnState,
        local: LocalId,
        span: Span,
    ) -> Result<(Value, Value), String> {
        let ty = state.func.local_ty(local);
        match &ty {
            MirTy::Str | MirTy::String => {
                let value = self.gen_use(state, local, span)?;
                Ok((
                    self.builder.extract_value(value, 0, "argptr"),
                    self.builder.extract_value(value, 1, "arglen"),
                ))
            }
            MirTy::Ref { inner, .. } if matches!(&**inner, MirTy::Str) => {
                let addr = self.gen_use(state, local, span)?;
                let fat_ty = self.ty(inner);
                let value = self.builder.load(fat_ty, addr, "argfat");
                Ok((
                    self.builder.extract_value(value, 0, "argptr"),
                    self.builder.extract_value(value, 1, "arglen"),
                ))
            }
            _ => Err(format!("expected `&str` argument, found `{ty}`")),
        }
    }

    /// `(ptr, len)` of a slice-shaped argument local: slice value,
    /// reference to a slice temp, or reference to an array.
    fn slice_arg_parts(
        &mut self,
        state: &mut FnState,
        local: LocalId,
        span: Span,
    ) -> Result<(Value, Value), String> {
        let ty = state.func.local_ty(local);
        let i64t = self.ctx.int64();
        match &ty {
            MirTy::Slice(_) => {
                let value = self.gen_use(state, local, span)?;
                Ok((
                    self.builder.extract_value(value, 0, "argptr"),
                    self.builder.extract_value(value, 1, "arglen"),
                ))
            }
            MirTy::Ref { inner, .. } => match &**inner {
                MirTy::Slice(_) => {
                    let addr = self.gen_use(state, local, span)?;
                    let fat_ty = self.ty(inner);
                    let value = self.builder.load(fat_ty, addr, "argfat");
                    Ok((
                        self.builder.extract_value(value, 0, "argptr"),
                        self.builder.extract_value(value, 1, "arglen"),
                    ))
                }
                MirTy::Array(_, count) => {
                    let ptr = self.gen_use(state, local, span)?;
                    Ok((ptr, self.ctx.const_int(i64t, *count as u128, false)))
                }
                _ => Err(format!("expected slice argument, found `{ty}`")),
            },
            _ => Err(format!("expected slice argument, found `{ty}`")),
        }
    }

    /// Heap slot for a fat `&str`/`&[T]` view temp. These temps can
    /// escape their frame (returned from `as_str()`/`trim()`), so they
    /// cannot be stack allocas; the allocation leaks (process-lifetime,
    /// like other documented interim leaks).
    fn fat_slot(&mut self, state: &FnState, ty: Type) -> Value {
        if state.fat_stack_ok {
            return self.entry_alloca(state, ty, "fatslot");
        }
        let size = size_of_type(self.tm.data, ty);
        let align = align_of_type(self.tm.data, ty) as u64;
        let i64t = self.ctx.int64();
        let (callee, fn_ty) = self.runtime.alloc;
        self.builder.call(
            fn_ty,
            callee,
            &[
                self.ctx.const_int(i64t, size as u128, false),
                self.ctx.const_int(i64t, align as u128, false),
            ],
            "fatslot",
        )
    }

    /// `(ptr, ptr) -> i32` Ord comparator for `Vec::sort`: wraps the
    /// instantiated `Ord::cmp` method for ADT elements, or generates
    /// typed scalar/string ordering otherwise.
    fn ord_cmp(
        &mut self,
        state: &mut FnState,
        elem_ty: &MirTy,
        cmp_slot: Option<usize>,
    ) -> Result<(Function, Type), String> {
        let key = format!("ord|{elem_ty}|{cmp_slot:?}");
        if let Some(found) = self.map_cmps.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_cmps.len();
        let name = format!("zylordcmp{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let i32t = self.ctx.int32();
        let fn_ty = self.ctx.fn_ty(i32t, &[ptr, ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let result = if let Some(slot) = cmp_slot {
            let (method, method_ty, _) = self.functions[slot];
            let ret = self
                .builder
                .call(method_ty, method, &[params[0], params[1]], "ordcall");
            self.builder.trunc(ret, i32t, "ord32")
        } else if matches!(elem_ty, MirTy::String) {
            let elem_llvm = self.ty(elem_ty);
            let load_triple = |p: Value| {
                let loaded = self.builder.load(elem_llvm, p, "ordstr");
                (
                    self.builder.extract_value(loaded, 0, "ordptr"),
                    self.builder.extract_value(loaded, 1, "ordlen"),
                )
            };
            let (a_ptr, a_len) = load_triple(params[0]);
            let (b_ptr, b_len) = load_triple(params[1]);
            let (callee, ty) = self.runtime.bytes_cmp;
            self.builder
                .call(ty, callee, &[a_ptr, a_len, b_ptr, b_len], "ordstr")
        } else {
            let elem_llvm = self.ty(elem_ty);
            let a = self.builder.load(elem_llvm, params[0], "orda");
            let b = self.builder.load(elem_llvm, params[1], "ordb");
            if elem_ty.is_float() {
                let lt = self.builder.fcmp(OLT, a, b, "ordlt");
                let gt = self.builder.fcmp(OGT, a, b, "ordgt");
                let lt32 = self.builder.zext(lt, i32t, "ordlt32");
                let gt32 = self.builder.zext(gt, i32t, "ordgt32");
                self.builder.sub(gt32, lt32, "orddiff")
            } else {
                let signed = elem_ty.is_signed() || matches!(elem_ty, MirTy::Bool | MirTy::Char);
                let (lt_kind, gt_kind) = if signed {
                    (ICMP_SLT, ICMP_SGT)
                } else {
                    (ICMP_ULT, ICMP_UGT)
                };
                let lt = self.builder.icmp(lt_kind, a, b, "ordlt");
                let gt = self.builder.icmp(gt_kind, a, b, "ordgt");
                let lt32 = self.builder.zext(lt, i32t, "ordlt32");
                let gt32 = self.builder.zext(gt, i32t, "ordgt32");
                self.builder.sub(gt32, lt32, "orddiff")
            }
        };
        self.builder.ret(result);
        self.builder.position_at_end(saved);
        self.map_cmps.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    /// Load a closure object's fn pointer for direct calls.
    fn closure_fnptr(
        &mut self,
        state: &mut FnState,
        local: LocalId,
        span: Span,
    ) -> Result<Value, String> {
        let obj = self.gen_use(state, local, span)?;
        let head_ty = self.ctx.struct_ty(&[self.ctx.ptr_ty()]);
        let loaded = self.builder.load(head_ty, obj, "closureload");
        Ok(self.builder.extract_value(loaded, 0, "closurefn"))
    }

    /// `(ptr, ptr) -> i32` Ord comparator for `Vec::sort_by`: adapts a
    /// comparator closure (obj, T, T) -> int to the runtime's ctx form.
    fn sort_by_wrapper(
        &mut self,
        state: &mut FnState,
        elem_ty: &MirTy,
        closure_ty: &MirTy,
    ) -> Result<(Function, Type), String> {
        let key = format!("sortby|{elem_ty}|{closure_ty}");
        if let Some(found) = self.map_cmps.get(&key) {
            return Ok(*found);
        }
        let ordinal = self.map_cmps.len();
        let name = format!("zylsortby{ordinal}_{}", sanitize(&key));
        let ptr = self.ctx.ptr_ty();
        let i32t = self.ctx.int32();
        let fn_ty = self.ctx.fn_ty(i32t, &[ptr, ptr, ptr]);
        let (func, params) = self.module.add_function(&name, fn_ty)?;
        let saved = state.current;
        let entry = self.ctx.append_block(func, "entry");
        self.builder.position_at_end(entry);
        let head_ty = self.ctx.struct_ty(&[ptr]);
        let loaded = self.builder.load(head_ty, params[0], "sortbyobj");
        let fn_ptr = self.builder.extract_value(loaded, 0, "sortbyfn");
        let elem_llvm = self.ty(elem_ty);
        let a = self.builder.load(elem_llvm, params[1], "sortbya");
        let b = self.builder.load(elem_llvm, params[2], "sortbyb");
        let (ret_ty, param_tys) = match closure_ty {
            MirTy::Fn(_params, ret) => (self.ty(ret), vec![ptr, elem_llvm, elem_llvm]),
            _ => (self.ctx.int64(), vec![ptr, elem_llvm, elem_llvm]),
        };
        let _ = param_tys;
        let call_ty = self.ctx.fn_ty(ret_ty, &[ptr, elem_llvm, elem_llvm]);
        let ret = self
            .builder
            .call_value(call_ty, fn_ptr, &[params[0], a, b], "sortbycall");
        let result = self.builder.trunc(ret, i32t, "sortby32");
        self.builder.ret(result);
        self.builder.position_at_end(saved);
        self.map_cmps.insert(key, (func, fn_ty));
        Ok((func, fn_ty))
    }

    fn gen_box_cast(
        &mut self,
        state: &mut FnState,
        operand: LocalId,
        vtable: Option<usize>,
        self_ty: &MirTy,
        dest_ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        let value = self.gen_use(state, operand, span)?;
        self.cleanup_remove_local(state, operand);
        let self_llvm_ty = self.ty(self_ty);
        let size = size_of_type(self.tm.data, self_llvm_ty);
        let i64t = self.ctx.int64();
        let size_val = self.ctx.const_int(i64t, size as u128, false);
        let align_val = self.ctx.const_int(i64t, 16, false);
        let (alloc_fn, alloc_ty) = self.runtime.alloc;
        let heap = self
            .builder
            .call(alloc_ty, alloc_fn, &[size_val, align_val], "boxalloc");
        self.builder.store(value, heap);
        let ptr = self.ctx.ptr_ty();
        match vtable {
            Some(vtable) => {
                let vtable_ptr = self.vtable_global(vtable);
                self.build_aggregate(state, dest_ty, &[heap, vtable_ptr], span)
            }
            None => {
                let data = self.builder.bitcast(heap, ptr, "boxptr");
                self.build_aggregate(state, dest_ty, &[data], span)
            }
        }
    }

    fn gen_dyn_call(
        &mut self,
        state: &mut FnState,
        recv: LocalId,
        slot: u32,
        args: &[LocalId],
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        let fat = self.gen_use(state, recv, span)?;
        let data = self.builder.extract_value(fat, 0, "dyndata");
        let vtable = self.builder.extract_value(fat, 1, "dynvt");
        let ptr = self.ctx.ptr_ty();
        // Method slots follow the 3-word header (drop, size, align).
        let slot_index = self
            .ctx
            .const_int(self.ctx.int64(), slot as u128 + 3, false);
        let slot_addr = self.builder.gep(ptr, vtable, &[slot_index], "dynslotaddr");
        let fn_ptr = self.builder.load(ptr, slot_addr, "dynfn");
        let ret_ty = self.ty(ty);
        let mut param_tys: Vec<Type> = vec![ptr];
        for local in args {
            param_tys.push(self.ty(&state.func.local_ty(*local)));
        }
        let fn_ty = self.ctx.fn_ty(ret_ty, &param_tys);
        let mut values: Vec<Value> = vec![data];
        for local in args {
            values.push(self.gen_use(state, *local, span)?);
        }
        self.cleanup_remove_consumed_args(state, args);
        Ok(self.builder.call_value(fn_ty, fn_ptr, &values, "dyncall"))
    }

    fn gen_call(
        &mut self,
        state: &mut FnState,
        callee: &Callee,
        args: &[LocalId],
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, String> {
        match callee {
            Callee::Fn(index) => {
                let (func, fn_ty, _) = self.functions[*index];
                let values: Vec<Value> = args
                    .iter()
                    .map(|local| self.gen_use(state, *local, span))
                    .collect::<Result<Vec<_>, _>>()?;
                self.cleanup_remove_consumed_args(state, args);
                Ok(self.builder.call(fn_ty, func, &values, "call"))
            }
            Callee::Local(callee_local) => {
                // Closure call: the local holds a heap closure object
                // `{fnptr, captures...}`; the synthetic function takes
                // the object as its hidden first argument.
                let callee_ty = state.func.local_ty(*callee_local);
                let (params, ret_ty) = match &callee_ty {
                    MirTy::Fn(params, ret) => (params.clone(), (**ret).clone()),
                    _ => (Vec::new(), ty.clone()),
                };
                let obj = self.gen_use(state, *callee_local, span)?;
                let head_ty = self.ctx.struct_ty(&[self.ctx.ptr_ty()]);
                let loaded = self.builder.load(head_ty, obj, "closureload");
                let fn_ptr = self.builder.extract_value(loaded, 0, "closurefn");
                let mut values: Vec<Value> = vec![obj];
                for arg in args {
                    values.push(self.gen_use(state, *arg, span)?);
                }
                self.cleanup_remove_consumed_args(state, args);
                let mut call_param_tys = vec![self.ctx.ptr_ty()];
                call_param_tys.extend(params.iter().map(|param| self.ty(param)));
                let ret_llvm = self.ty(&ret_ty);
                let fn_ty = self.ctx.fn_ty(ret_llvm, &call_param_tys);
                Ok(self
                    .builder
                    .call_value(fn_ty, fn_ptr, &values, "closurecall"))
            }
            Callee::Print => {
                let Some(arg_local) = args.first().copied() else {
                    return Ok(self.ctx.undef(self.ctx.struct_ty(&[])));
                };
                let arg_ty = state.func.local_ty(arg_local);
                let value = self.gen_use(state, arg_local, span)?;
                self.gen_print(state, value, &arg_ty, span, false);
                Ok(self.ctx.undef(self.ctx.struct_ty(&[])))
            }
            Callee::Eprint => {
                let Some(arg_local) = args.first().copied() else {
                    return Ok(self.ctx.undef(self.ctx.struct_ty(&[])));
                };
                let arg_ty = state.func.local_ty(arg_local);
                let value = self.gen_use(state, arg_local, span)?;
                self.gen_print(state, value, &arg_ty, span, true);
                Ok(self.ctx.undef(self.ctx.struct_ty(&[])))
            }
            Callee::ReadInts | Callee::ReadBytes => {
                let (func, fn_ty) = match callee {
                    Callee::ReadInts => self.runtime.read_ints,
                    _ => self.runtime.read_bytes,
                };
                let slice_ret = self.ctx.struct_ty(&[self.ctx.ptr_ty(), self.ctx.int64()]);
                let slot = self.entry_alloca(state, slice_ret, "readslot");
                self.builder.call(fn_ty, func, &[slot], "read");
                let result = self.builder.load(slice_ret, slot, "readload");
                let slice_ty = self.ty(ty);
                let mut slice = self.ctx.undef(slice_ty);
                let ptr = self.builder.extract_value(result, 0, "readptr");
                let len = self.builder.extract_value(result, 1, "readlen");
                let elem_ptr_ty = self.ctx.ptr_ty();
                let casted = self.builder.bitcast(ptr, elem_ptr_ty, "readcast");
                slice = self.builder.insert_value(slice, casted, 0, "read0");
                slice = self.builder.insert_value(slice, len, 1, "read1");
                Ok(slice)
            }
            Callee::ReadText => {
                let (func, fn_ty) = self.runtime.read_text;
                let slice_ret = self.ctx.struct_ty(&[self.ctx.ptr_ty(), self.ctx.int64()]);
                let slot = self.entry_alloca(state, slice_ret, "readslot");
                self.builder.call(fn_ty, func, &[slot], "readtext");
                let result = self.builder.load(slice_ret, slot, "readload");
                let string_ty = self.ty(ty);
                let mut string = self.ctx.undef(string_ty);
                let ptr = self.builder.extract_value(result, 0, "readptr");
                let len = self.builder.extract_value(result, 1, "readlen");
                let casted = self.builder.bitcast(ptr, self.ctx.ptr_ty(), "readcast");
                string = self.builder.insert_value(string, casted, 0, "rt0");
                string = self.builder.insert_value(string, len, 1, "rt1");
                string = self.builder.insert_value(string, len, 2, "rt2");
                Ok(string)
            }
            Callee::ReadLine => {
                let (func, fn_ty) = self.runtime.read_line;
                let slice_ret = self.ctx.struct_ty(&[self.ctx.ptr_ty(), self.ctx.int64()]);
                let slot = self.entry_alloca(state, slice_ret, "readlineslot");
                self.builder.call(fn_ty, func, &[slot], "readline");
                let result = self.builder.load(slice_ret, slot, "readload");
                let ptr = self.builder.extract_value(result, 0, "lineptr");
                let len = self.builder.extract_value(result, 1, "linelen");
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(AdtId(0));
                let whole = MirTy::Adt {
                    id: option_id,
                    name: "Option".to_string(),
                    args: vec![MirTy::String],
                };
                let whole_llvm = self.ty(&whole);
                let opt_slot = self.entry_alloca(state, whole_llvm, "lineoptslot");
                let is_none = self.builder.icmp(
                    ICMP_EQ,
                    ptr,
                    self.ctx.null_ptr(self.ctx.ptr_ty()),
                    "line_eof",
                );
                let then_block = self.ctx.append_block(state.llvm_fn, "line.none");
                let else_block = self.ctx.append_block(state.llvm_fn, "line.some");
                let join_block = self.ctx.append_block(state.llvm_fn, "line.join");
                self.builder.cond_br(is_none, then_block, else_block);
                self.builder.position_at_end(then_block);
                let none_val = self.build_variant(state, &whole, 1, &[], span)?;
                self.builder.store(none_val, opt_slot);
                self.builder.br(join_block);
                self.builder.position_at_end(else_block);
                let string_val =
                    self.build_aggregate(state, &MirTy::String, &[ptr, len, len], span)?;
                let some_val = self.build_variant(state, &whole, 0, &[string_val], span)?;
                self.builder.store(some_val, opt_slot);
                self.builder.br(join_block);
                self.set_builder(state, join_block);
                Ok(self.builder.load(whole_llvm, opt_slot, "lineresult"))
            }
        }
    }

    fn gen_print(&mut self, _state: &mut FnState, value: Value, ty: &MirTy, span: Span, err: bool) {
        let _ = span;
        // References print through: load the pointee first (the
        // `deref_ref` match below would extract from the pointer).
        if let MirTy::Ref { inner, .. } = ty {
            let inner_ty = self.ty(inner);
            let loaded = self.builder.load(inner_ty, value, "printderef");
            self.gen_print(_state, loaded, inner, span, err);
            return;
        }
        match ty.deref_ref() {
            MirTy::Bool => {
                let i32t = self.ctx.int32();
                let extended = self.builder.zext(value, i32t, "printbool");
                let (func, fn_ty) = if err {
                    self.runtime.eprint_bool
                } else {
                    self.runtime.print_bool
                };
                self.builder.call(fn_ty, func, &[extended], "print");
            }
            MirTy::Float => {
                let (func, fn_ty) = if err {
                    self.runtime.eprint_float
                } else {
                    self.runtime.print_float
                };
                self.builder.call(fn_ty, func, &[value], "print");
            }
            MirTy::F32 => {
                let double = self.ctx.double_ty();
                let extended = self.builder.fpext(value, double, "printf32");
                let (func, fn_ty) = if err {
                    self.runtime.eprint_float
                } else {
                    self.runtime.print_float
                };
                self.builder.call(fn_ty, func, &[extended], "print");
            }
            MirTy::Char => {
                let (func, fn_ty) = if err {
                    self.runtime.eprint_char
                } else {
                    self.runtime.print_char
                };
                self.builder.call(fn_ty, func, &[value], "print");
            }
            MirTy::Str | MirTy::String => {
                let ptr = self.builder.extract_value(value, 0, "printptr");
                let len = self.builder.extract_value(value, 1, "printlen");
                let (func, fn_ty) = if err {
                    self.runtime.eprint_str
                } else {
                    self.runtime.print_str
                };
                self.builder.call(fn_ty, func, &[ptr, len], "print");
            }
            MirTy::Ref { inner, .. } => {
                let inner_ty = self.ty(inner);
                let loaded = self.builder.load(inner_ty, value, "printderef");
                self.gen_print(_state, loaded, inner, span, err);
            }
            MirTy::Unit | MirTy::Never => {}
            ty if ty.is_integral_no_char() => {
                let i64t = self.ctx.int64();
                let converted = if ty.bits() < 64 {
                    if ty.is_signed() {
                        self.builder.sext(value, i64t, "printi64")
                    } else {
                        self.builder.zext(value, i64t, "printi64")
                    }
                } else if ty.bits() > 64 {
                    self.builder.trunc(value, i64t, "printi64")
                } else {
                    value
                };
                let (func, fn_ty) = if err && ty.is_signed() {
                    self.runtime.eprint_int
                } else if err {
                    self.runtime.eprint_uint
                } else if ty.is_signed() {
                    self.runtime.print_int
                } else {
                    self.runtime.print_uint
                };
                self.builder.call(fn_ty, func, &[converted], "print");
            }
            _ => {}
        }
    }
}

/// Mirrors `zyl_mir::lower::mir_is_copy`: places of Copy types are
/// duplicated by projections rather than moved out of their root.
fn ty_is_copy(ty: &MirTy) -> bool {
    match ty {
        MirTy::Bool
        | MirTy::I8
        | MirTy::I16
        | MirTy::I32
        | MirTy::Int
        | MirTy::I128
        | MirTy::U8
        | MirTy::U16
        | MirTy::U32
        | MirTy::U64
        | MirTy::U128
        | MirTy::Float
        | MirTy::F32
        | MirTy::Char
        | MirTy::Unit
        | MirTy::Never
        | MirTy::Error => true,
        MirTy::Ref { .. } | MirTy::RawPtr { .. } => true,
        MirTy::Tuple(elems) => elems.iter().all(ty_is_copy),
        _ => false,
    }
}

fn index_elem_ty(base_ty: &MirTy) -> MirTy {
    if let MirTy::RawPtr { inner, .. } = base_ty {
        return (**inner).clone();
    }
    match base_ty.deref_ref() {
        MirTy::Slice(elem) => (**elem).clone(),
        MirTy::RawPtr { inner, .. } => (**inner).clone(),
        MirTy::Array(elem, _) => (**elem).clone(),
        MirTy::Str | MirTy::String => MirTy::U8,
        MirTy::Adt { name, args, .. } if name == "Vec" => {
            args.first().cloned().unwrap_or(MirTy::Error)
        }
        _ => MirTy::Error,
    }
}

fn sanitize(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}
