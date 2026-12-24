//! Safe-ish wrappers over the LLVM C API.
//!
//! Ownership: `Context` owns the LLVM context; `Module` and `Builder`
//! borrow it and must be dropped before it. `TargetMachine` owns its data
//! layout. `Type`, `Value`, `Function` and `BasicBlock` are copyable
//! handles into a live module/context — they never outlive the session
//! that created them (the emit driver enforces this by construction).

#![allow(non_snake_case)]

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::sync::OnceLock;

pub type Raw = *mut c_void;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Type(pub Raw);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Value(pub Raw);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Function(pub Raw);

impl Function {
    /// The same raw value as a plain `Value` (for indirect calls and
    /// constant tables such as vtables).
    pub fn as_value(&self) -> Value {
        Value(self.0)
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BasicBlock(pub Raw);

pub struct Context(pub Raw);
impl Drop for Context {
    fn drop(&mut self) {
        unsafe { ffi::LLVMContextDispose(self.0) }
    }
}

pub struct Module {
    pub raw: Raw,
    ctx: Raw,
}
impl Drop for Module {
    fn drop(&mut self) {
        unsafe { ffi::LLVMDisposeModule(self.raw) };
        let _ = self.ctx;
    }
}

pub struct Builder(pub Raw);
impl Drop for Builder {
    fn drop(&mut self) {
        unsafe { ffi::LLVMDisposeBuilder(self.0) }
    }
}

/// DWARF source language for Zyl compile units. `LLVMDWARFSourceLanguageC99`
/// is a stable enumerator value across LLVM versions (new languages append).
const DW_LANG_C99: c_uint = 11;
/// `LLVMDWARFEmissionFull`.
const DW_ENCODE_FULL: c_uint = 1;

pub struct DiBuilder(pub Raw);
#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl DiBuilder {
    pub fn new(module: &Module) -> Self {
        DiBuilder(unsafe { ffi::LLVMCreateDIBuilder(module.raw) })
    }

    pub fn create_file(&self, filename: &str, directory: &str) -> Raw {
        unsafe {
            ffi::LLVMDIBuilderCreateFile(
                self.0,
                filename.as_ptr() as *const c_char,
                filename.len(),
                directory.as_ptr() as *const c_char,
                directory.len(),
            )
        }
    }

    pub fn create_compile_unit(&self, file: Raw, producer: &str, optimized: bool) -> Raw {
        unsafe {
            ffi::LLVMDIBuilderCreateCompileUnit(
                self.0,
                DW_LANG_C99,
                file,
                producer.as_ptr() as *const c_char,
                producer.len(),
                c_int::from(optimized),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                0,
                DW_ENCODE_FULL,
                0,
                0,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            )
        }
    }

    pub fn create_subroutine_type(&self, file: Raw) -> Raw {
        unsafe { ffi::LLVMDIBuilderCreateSubroutineType(self.0, file, std::ptr::null_mut(), 0, 0) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_function(
        &self,
        scope: Raw,
        name: &str,
        linkage_name: &str,
        file: Raw,
        line: u32,
        ty: Raw,
        optimized: bool,
    ) -> Raw {
        unsafe {
            ffi::LLVMDIBuilderCreateFunction(
                self.0,
                scope,
                name.as_ptr() as *const c_char,
                name.len(),
                linkage_name.as_ptr() as *const c_char,
                linkage_name.len(),
                file,
                line,
                ty,
                0,
                1,
                line,
                0,
                c_int::from(optimized),
            )
        }
    }

    pub fn create_debug_location(&self, ctx: Raw, line: u32, column: u32, scope: Raw) -> Raw {
        unsafe {
            ffi::LLVMDIBuilderCreateDebugLocation(ctx, line, column, scope, std::ptr::null_mut())
        }
    }

    pub fn finalize(&self) {
        unsafe { ffi::LLVMDIBuilderFinalize(self.0) }
    }
}
impl Drop for DiBuilder {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ffi::LLVMDisposeDIBuilder(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn set_subprogram(func: Function, subprogram: Raw) {
    unsafe { ffi::LLVMSetSubprogram(func.0, subprogram) }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn builder_set_debug_location(builder: &Builder, loc: Raw) {
    unsafe { ffi::LLVMSetCurrentDebugLocation2(builder.0, loc) }
}

/// The terminator instruction of a basic block.
pub fn basic_block_terminator(block: BasicBlock) -> Value {
    Value(unsafe { ffi::LLVMGetBasicBlockTerminator(block.0) })
}

/// The first instruction of a basic block (null when empty).
pub fn basic_block_first_instruction(block: BasicBlock) -> Value {
    Value(unsafe { ffi::LLVMGetFirstInstruction(block.0) })
}

/// Attach `!prof` branch-weight metadata (`weights` in successor order)
/// to a terminator instruction.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn set_branch_weights(ctx: &Context, instr: Value, weights: &[u32]) {
    if weights.is_empty() || instr.0.is_null() {
        return;
    }
    unsafe {
        let kind = ffi::LLVMGetMDKindIDInContext(ctx.0, b"prof".as_ptr() as *const c_char, 4);
        let weights_name = b"branch_weights";
        let name_md = ffi::LLVMMDStringInContext2(
            ctx.0,
            weights_name.as_ptr() as *const c_char,
            weights_name.len(),
        );
        let mut operands: Vec<Raw> = Vec::with_capacity(weights.len() + 1);
        operands.push(name_md);
        let i32t = ffi::LLVMInt32TypeInContext(ctx.0);
        for weight in weights {
            let value = ffi::LLVMConstInt(i32t, u64::from(*weight), 0);
            operands.push(ffi::LLVMValueAsMetadata(value));
        }
        let node_md = ffi::LLVMMDNodeInContext2(ctx.0, operands.as_mut_ptr(), operands.len());
        if !node_md.is_null() {
            let node = ffi::LLVMMetadataAsValue(ctx.0, node_md);
            ffi::LLVMSetMetadata(instr.0, kind, node);
        }
    }
}

/// `LLVMOrcCSymbolMapPair` / `LLVMJITEvaluatedSymbol` layout.
#[repr(C)]
pub struct OrcCSymbolMapPair {
    pub name: Raw,
    pub address: u64,
    pub flags: OrcSymbolFlags,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OrcSymbolFlags {
    pub generic: u8,
    pub target: u8,
}

fn orc_check(error: Raw) -> Result<(), String> {
    if error.is_null() {
        return Ok(());
    }
    unsafe {
        let msg = ffi::LLVMGetErrorMessage(error);
        let text = if msg.is_null() {
            "ORC JIT error".to_string()
        } else {
            let out = CStr::from_ptr(msg).to_string_lossy().into_owned();
            ffi::LLVMDisposeErrorMessage(msg);
            out
        };
        Err(text)
    }
}

/// Run a compiled object buffer in-process under ORC LLJIT and invoke
/// its `zyl_main` entry, returning the program's exit code. Runtime
/// symbols are supplied as host absolute symbols; process-wide library
/// symbols (libc) resolve through a dynamic search generator.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn jit_run_object(object: &[u8], runtime_symbols: &[(&str, usize)]) -> Result<i32, String> {
    init_targets();
    unsafe {
        let mut jtmb: Raw = std::ptr::null_mut();
        orc_check(ffi::LLVMOrcJITTargetMachineBuilderDetectHost(&mut jtmb))?;
        let builder = ffi::LLVMOrcCreateLLJITBuilder();
        ffi::LLVMOrcLLJITBuilderSetJITTargetMachineBuilder(builder, jtmb);
        let mut jit: Raw = std::ptr::null_mut();
        orc_check(ffi::LLVMOrcCreateLLJIT(&mut jit, builder))?;
        let result = jit_run_object_inner(jit, object, runtime_symbols);
        let dispose = ffi::LLVMOrcDisposeLLJIT(jit);
        if let Err(error) = result {
            return Err(error);
        }
        orc_check(dispose)?;
        result
    }
}

fn jit_run_object_inner(
    jit: Raw,
    object: &[u8],
    runtime_symbols: &[(&str, usize)],
) -> Result<i32, String> {
    unsafe {
        let main_dylib = ffi::LLVMOrcLLJITGetMainJITDylib(jit);
        // Absolute runtime symbols.
        let mut pairs: Vec<OrcCSymbolMapPair> = Vec::with_capacity(runtime_symbols.len());
        for (name, address) in runtime_symbols {
            let cname = CString::new(*name).map_err(|_| "symbol name contains NUL".to_string())?;
            let entry = ffi::LLVMOrcLLJITMangleAndIntern(jit, cname.as_ptr());
            pairs.push(OrcCSymbolMapPair {
                name: entry,
                address: *address as u64,
                // Exported | Callable.
                flags: OrcSymbolFlags {
                    generic: 0b0101,
                    target: 0,
                },
            });
        }
        let mu = ffi::LLVMOrcAbsoluteSymbols(pairs.as_mut_ptr(), pairs.len());
        orc_check(ffi::LLVMOrcJITDylibDefine(main_dylib, mu))?;
        // Process library symbols (memcpy, ...) as a fallback.
        let mut generator: Raw = std::ptr::null_mut();
        orc_check(ffi::LLVMOrcCreateDynamicLibrarySearchGeneratorForProcess(
            &mut generator,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ))?;
        ffi::LLVMOrcJITDylibAddGenerator(main_dylib, generator);
        // The object buffer (copied; ownership transfers to the JIT).
        let buffer_name = CString::new("zyl-jit-object").expect("static name");
        let buffer = ffi::LLVMCreateMemoryBufferWithMemoryRangeCopy(
            object.as_ptr() as *const c_void,
            object.len(),
            buffer_name.as_ptr(),
        );
        if buffer.is_null() {
            return Err("could not create JIT object buffer".to_string());
        }
        orc_check(ffi::LLVMOrcLLJITAddObjectFile(jit, main_dylib, buffer))?;
        let entry_name = CString::new("zyl_main").expect("static name");
        let mut address: u64 = 0;
        orc_check(ffi::LLVMOrcLLJITLookup(
            jit,
            &mut address,
            entry_name.as_ptr(),
        ))?;
        if address == 0 {
            return Err("JIT entry `zyl_main` resolved to null".to_string());
        }
        let entry: extern "C" fn() -> c_int = std::mem::transmute(address as usize);
        Ok(entry())
    }
}

pub struct TargetMachine {
    pub raw: Raw,
    pub data: Raw,
}
impl Drop for TargetMachine {
    fn drop(&mut self) {
        if !self.data.is_null() {
            unsafe { ffi::LLVMDisposeTargetData(self.data) };
        }
        unsafe { ffi::LLVMDisposeTargetMachine(self.raw) };
    }
}

pub fn init_targets() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            ffi::LLVMInitializeX86TargetInfo();
            ffi::LLVMInitializeX86Target();
            ffi::LLVMInitializeX86TargetMC();
            ffi::LLVMInitializeX86AsmPrinter();
        }
        #[cfg(target_arch = "aarch64")]
        {
            ffi::LLVMInitializeAArch64TargetInfo();
            ffi::LLVMInitializeAArch64Target();
            ffi::LLVMInitializeAArch64TargetMC();
            ffi::LLVMInitializeAArch64AsmPrinter();
        }
    });
}

pub fn default_triple() -> Result<String, String> {
    init_targets();
    unsafe {
        let raw = ffi::LLVMGetDefaultTargetTriple();
        if raw.is_null() {
            return Err("LLVMGetDefaultTargetTriple returned null".to_string());
        }
        let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
        ffi::LLVMDisposeMessage(raw);
        Ok(text)
    }
}

pub fn create_target_machine(triple: &str, opt_level: OptLevel) -> Result<TargetMachine, String> {
    init_targets();
    let triple_c = CString::new(triple).map_err(|_| "triple contains NUL".to_string())?;
    unsafe {
        let mut target: Raw = std::ptr::null_mut();
        let mut error: *mut c_char = std::ptr::null_mut();
        if ffi::LLVMGetTargetFromTriple(triple_c.as_ptr(), &mut target, &mut error) != 0 {
            return Err(format!(
                "no LLVM target for `{triple}`: {}",
                take_message(error)
            ));
        }
        let cpu = CString::new("generic").unwrap();
        let features = CString::new("").unwrap();
        let machine = ffi::LLVMCreateTargetMachine(
            target,
            triple_c.as_ptr(),
            cpu.as_ptr(),
            features.as_ptr(),
            opt_level.codegen(),
            ffi::LLVM_RELOC_PIC,
            ffi::LLVM_CODE_MODEL_LARGE,
        );
        if machine.is_null() {
            return Err(format!("could not create target machine for `{triple}`"));
        }
        let data = ffi::LLVMCreateTargetDataLayout(machine);
        Ok(TargetMachine { raw: machine, data })
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn data_layout_string(data: Raw) -> String {
    if data.is_null() {
        return String::new();
    }
    unsafe {
        let raw = ffi::LLVMCopyStringRepOfTargetData(data);

        if raw.is_null() {
            String::new()
        } else {
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            ffi::LLVMDisposeMessage(raw);
            text
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OptLevel {
    O0,
    O2,
    O3,
}

impl OptLevel {
    pub fn codegen(self) -> c_int {
        match self {
            OptLevel::O0 => 0,
            OptLevel::O2 => 2,
            OptLevel::O3 => 3,
        }
    }

    pub fn pipeline(self) -> &'static str {
        match self {
            OptLevel::O0 => "default<O0>",
            OptLevel::O2 => "default<O2>",
            OptLevel::O3 => "default<O3>",
        }
    }
}

unsafe fn take_message(error: *mut c_char) -> String {
    if error.is_null() {
        return "no message".to_string();
    }
    unsafe {
        let text = CStr::from_ptr(error).to_string_lossy().into_owned();
        ffi::LLVMDisposeMessage(error);
        text
    }
}

impl Context {
    pub fn new() -> Self {
        init_targets();
        Context(unsafe { ffi::LLVMContextCreate() })
    }

    pub fn module(&self, name: &str) -> Result<Module, String> {
        let cname = CString::new(name).map_err(|_| "module name contains NUL".to_string())?;
        let raw = unsafe { ffi::LLVMModuleCreateWithNameInContext(cname.as_ptr(), self.0) };
        if raw.is_null() {
            return Err("LLVMModuleCreateWithNameInContext returned null".to_string());
        }
        Ok(Module { raw, ctx: self.0 })
    }

    pub fn builder(&self) -> Builder {
        Builder(unsafe { ffi::LLVMCreateBuilderInContext(self.0) })
    }

    pub fn append_block(&self, func: Function, name: &str) -> BasicBlock {
        let cname = CString::new(name).unwrap_or_else(|_| CString::new("bb").unwrap());
        BasicBlock(unsafe { ffi::LLVMAppendBasicBlockInContext(self.0, func.0, cname.as_ptr()) })
    }

    pub fn void_ty(&self) -> Type {
        Type(unsafe { ffi::LLVMVoidTypeInContext(self.0) })
    }
    pub fn int1(&self) -> Type {
        Type(unsafe { ffi::LLVMInt1TypeInContext(self.0) })
    }
    pub fn int8(&self) -> Type {
        Type(unsafe { ffi::LLVMInt8TypeInContext(self.0) })
    }
    pub fn int16(&self) -> Type {
        Type(unsafe { ffi::LLVMInt16TypeInContext(self.0) })
    }
    pub fn int32(&self) -> Type {
        Type(unsafe { ffi::LLVMInt32TypeInContext(self.0) })
    }
    pub fn int64(&self) -> Type {
        Type(unsafe { ffi::LLVMInt64TypeInContext(self.0) })
    }
    pub fn int128(&self) -> Type {
        Type(unsafe { ffi::LLVMInt128TypeInContext(self.0) })
    }
    pub fn float_ty(&self) -> Type {
        Type(unsafe { ffi::LLVMFloatTypeInContext(self.0) })
    }
    pub fn double_ty(&self) -> Type {
        Type(unsafe { ffi::LLVMDoubleTypeInContext(self.0) })
    }
    pub fn ptr_ty(&self) -> Type {
        Type(unsafe { ffi::LLVMPointerTypeInContext(self.0, 0) })
    }
    pub fn int_ty(&self, bits: u32) -> Type {
        Type(unsafe { ffi::LLVMIntTypeInContext(self.0, bits) })
    }
    pub fn array_ty(&self, elem: Type, count: u64) -> Type {
        Type(unsafe { ffi::LLVMArrayType2(elem.0, count) })
    }
    pub fn struct_ty(&self, elems: &[Type]) -> Type {
        Type(unsafe {
            ffi::LLVMStructTypeInContext(
                self.0,
                elems.as_ptr() as *const Raw,
                elems.len() as c_int,
                0,
            )
        })
    }
    pub fn named_struct(&self, name: &str) -> Type {
        let cname = CString::new(name).map_err(|_| "struct name contains NUL".to_string());
        match cname {
            Ok(cname) => Type(unsafe { ffi::LLVMStructCreateNamed(self.0, cname.as_ptr()) }),
            Err(_) => Type(unsafe { ffi::LLVMStructCreateNamed(self.0, c"anon".as_ptr()) }),
        }
    }
    pub fn fn_ty(&self, ret: Type, params: &[Type]) -> Type {
        Type(unsafe {
            ffi::LLVMFunctionType(
                ret.0,
                params.as_ptr() as *const Raw,
                params.len() as c_int,
                0,
            )
        })
    }
    pub fn const_int(&self, ty: Type, value: u128, signed: bool) -> Value {
        let _ = signed;
        if ty_bits_hint(ty) > 64 {
            let words = [value as u64, (value >> 64) as u64];
            return Value(unsafe {
                ffi::LLVMConstIntOfArbitraryPrecision(ty.0, 2, words.as_ptr())
            });
        }
        Value(unsafe { ffi::LLVMConstInt(ty.0, value as u64, signed as c_int) })
    }
    pub fn const_real(&self, ty: Type, value: f64) -> Value {
        Value(unsafe { ffi::LLVMConstReal(ty.0, value) })
    }
    /// `LLVMConstIntToPtr`: an integer constant reinterpreted as a
    /// pointer (vtable header slots carry sizes that way; a bitcast
    /// between differing widths is invalid IR).
    pub fn const_int_to_ptr(&self, ty: Type, value: u128) -> Value {
        let int = self.const_int(self.int64(), value, false);
        Value(unsafe { ffi::LLVMConstIntToPtr(int.0, ty.0) })
    }
    pub fn const_array(&self, elem_ty: Type, values: &[Value]) -> Value {
        let raw: Vec<*mut c_void> = values.iter().map(|value| value.0).collect();
        Value(unsafe {
            ffi::LLVMConstArray(elem_ty.0, raw.as_ptr(), raw.len() as std::ffi::c_uint)
        })
    }
    pub fn const_string(&self, bytes: &[u8]) -> Value {
        Value(unsafe {
            ffi::LLVMConstStringInContext(
                self.0,
                bytes.as_ptr() as *const c_char,
                bytes.len() as c_int,
                1,
            )
        })
    }
    pub fn undef(&self, ty: Type) -> Value {
        Value(unsafe { ffi::LLVMGetUndef(ty.0) })
    }
    pub fn null_ptr(&self, ty: Type) -> Value {
        Value(unsafe { ffi::LLVMConstPointerNull(ty.0) })
    }
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

fn ty_bits_hint(_ty: Type) -> u32 {
    // Only used to route >64-bit constants; the caller passes the real width
    // via dedicated helpers in emit.rs when needed.
    128
}

impl Module {
    pub fn set_target(&self, triple: &str) {
        if let Ok(c) = CString::new(triple) {
            unsafe { ffi::LLVMSetTarget(self.raw, c.as_ptr()) };
        }
    }
    pub fn set_data_layout_str(&self, layout: &str) {
        if let Ok(c) = CString::new(layout) {
            unsafe { ffi::LLVMSetDataLayout(self.raw, c.as_ptr()) };
        }
    }
    pub fn add_function(&self, name: &str, ty: Type) -> Result<(Function, Vec<Value>), String> {
        let cname = CString::new(name).map_err(|_| "function name contains NUL".to_string())?;
        let func = unsafe { ffi::LLVMAddFunction(self.raw, cname.as_ptr(), ty.0) };
        if func.is_null() {
            return Err(format!("LLVMAddFunction({name}) returned null"));
        }
        let count = unsafe { ffi::LLVMCountParams(func) };
        let mut params = Vec::new();
        for index in 0..count {
            let value = unsafe { ffi::LLVMGetParam(func, index) };
            params.push(Value(value));
        }
        Ok((Function(func), params))
    }
    pub fn declare_global(&self, ty: Type, name: &str) -> Value {
        let cname = CString::new(name).unwrap_or_else(|_| CString::new("g").unwrap());
        Value(unsafe { ffi::LLVMAddGlobal(self.raw, ty.0, cname.as_ptr()) })
    }
    pub fn set_initializer(&self, global: Value, value: Value) {
        unsafe {
            // Internal (not private) linkage keeps COFF global accesses
            // RIP-relative under the MinGW model; private globals take
            // absolute relocations that truncate at the default image base.
            ffi::LLVMSetLinkage(global.0, 8); // internal
            ffi::LLVMSetInitializer(global.0, value.0);
        }
    }
    pub fn verify(&self) -> Result<(), String> {
        unsafe {
            let mut error: *mut c_char = std::ptr::null_mut();
            let failed = ffi::LLVMVerifyModule(self.raw, 1, &mut error);
            if failed != 0 {
                return Err(format!("LLVM verification failed: {}", take_message(error)));
            }
            Ok(())
        }
    }
    pub fn print_to_string(&self) -> Result<String, String> {
        unsafe {
            let raw = ffi::LLVMPrintModuleToString(self.raw);
            if raw.is_null() {
                return Err("LLVMPrintModuleToString returned null".to_string());
            }
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            ffi::LLVMDisposeMessage(raw);
            Ok(text)
        }
    }
    pub fn print_to_file(&self, path: &str) -> Result<(), String> {
        let cpath = CString::new(path).map_err(|_| "path contains NUL".to_string())?;
        unsafe {
            let mut error: *mut c_char = std::ptr::null_mut();
            if ffi::LLVMPrintModuleToFile(self.raw, cpath.as_ptr(), &mut error) != 0 {
                return Err(take_message(error));
            }
            Ok(())
        }
    }
    pub fn emit_object(&self, tm: &TargetMachine, path: &str) -> Result<(), String> {
        let cpath = CString::new(path).map_err(|_| "path contains NUL".to_string())?;
        unsafe {
            let mut error: *mut c_char = std::ptr::null_mut();
            // LLVMObjectFile = 1 (0 is assembly text)
            if ffi::LLVMTargetMachineEmitToFile(tm.raw, self.raw, cpath.as_ptr(), 1, &mut error)
                != 0
            {
                return Err(take_message(error));
            }
            Ok(())
        }
    }
    pub fn run_pipeline(&self, tm: &TargetMachine, level: OptLevel) -> Result<(), String> {
        unsafe {
            let opts = ffi::LLVMCreatePassBuilderOptions();
            let pipeline = CString::new(level.pipeline()).unwrap();
            let error = ffi::LLVMRunPasses(self.raw, pipeline.as_ptr(), tm.raw, opts);
            ffi::LLVMDisposePassBuilderOptions(opts);
            if !error.is_null() {
                return Err(take_message(error));
            }
            Ok(())
        }
    }
    pub fn intrinsic(&self, name: &str, param_tys: &[Type]) -> Result<Function, String> {
        let cname = CString::new(name).map_err(|_| "intrinsic name contains NUL".to_string())?;
        unsafe {
            let id = ffi::LLVMLookupIntrinsicID(cname.as_ptr(), name.len());
            if id == 0 {
                return Err(format!("unknown intrinsic `{name}`"));
            }
            let func = ffi::LLVMGetIntrinsicDeclaration(
                self.raw,
                id,
                param_tys.as_ptr() as *const Raw,
                param_tys.len(),
            );
            if func.is_null() {
                return Err(format!("could not declare intrinsic `{name}`"));
            }
            Ok(Function(func))
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn size_of_type(data: Raw, ty: Type) -> u64 {
    if data.is_null() {
        return 0;
    }
    unsafe { ffi::LLVMABISizeOfType(data, ty.0) }
}
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn align_of_type(data: Raw, ty: Type) -> u32 {
    if data.is_null() {
        return 1;
    }
    unsafe { ffi::LLVMABIAlignmentOfType(data, ty.0) }
}
pub fn struct_set_body(ty: Type, elems: &[Type]) {
    unsafe { ffi::LLVMStructSetBody(ty.0, elems.as_ptr() as *const Raw, elems.len() as c_int, 0) }
}
pub fn const_bitcast(value: Value, ty: Type) -> Value {
    Value(unsafe { ffi::LLVMConstBitCast(value.0, ty.0) })
}

macro_rules! builder_binop {
    ($name:ident, $ffi:ident) => {
        pub fn $name(&self, lhs: Value, rhs: Value, label: &str) -> Value {
            Value(unsafe {
                ffi::$ffi(
                    self.0,
                    lhs.0,
                    rhs.0,
                    CString::new(label)
                        .unwrap_or_else(|_| CString::new("").unwrap())
                        .as_ptr(),
                )
            })
        }
    };
}

impl Builder {
    pub fn position_at_end(&self, block: BasicBlock) {
        unsafe { ffi::LLVMPositionBuilderAtEnd(self.0, block.0) }
    }
    pub fn position_before(&self, instr: Value) {
        unsafe { ffi::LLVMPositionBuilderBefore(self.0, instr.0) }
    }
    fn label_ptr(label: &str) -> CString {
        CString::new(label).unwrap_or_else(|_| CString::new("").unwrap())
    }
    pub fn alloca(&self, ty: Type, label: &str) -> Value {
        Value(unsafe { ffi::LLVMBuildAlloca(self.0, ty.0, Self::label_ptr(label).as_ptr()) })
    }
    pub fn load(&self, ty: Type, ptr: Value, label: &str) -> Value {
        Value(unsafe { ffi::LLVMBuildLoad2(self.0, ty.0, ptr.0, Self::label_ptr(label).as_ptr()) })
    }
    pub fn store(&self, value: Value, ptr: Value) {
        unsafe { ffi::LLVMBuildStore(self.0, value.0, ptr.0) };
    }
    pub fn gep(&self, ty: Type, base: Value, indices: &[Value], label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildGEP2(
                self.0,
                ty.0,
                base.0,
                indices.as_ptr() as *const Raw,
                indices.len() as c_int,
                Self::label_ptr(label).as_ptr(),
            )
        })
    }
    pub fn icmp(&self, pred: i32, lhs: Value, rhs: Value, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildICmp(self.0, pred, lhs.0, rhs.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fcmp(&self, pred: i32, lhs: Value, rhs: Value, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildFCmp(self.0, pred, lhs.0, rhs.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn br(&self, block: BasicBlock) {
        unsafe {
            ffi::LLVMBuildBr(self.0, block.0);
        }
    }
    pub fn cond_br(&self, cond: Value, then_block: BasicBlock, else_block: BasicBlock) {
        unsafe { ffi::LLVMBuildCondBr(self.0, cond.0, then_block.0, else_block.0) };
    }
    pub fn switch(&self, value: Value, default: BasicBlock) -> Value {
        Value(unsafe { ffi::LLVMBuildSwitch(self.0, value.0, default.0, 0) })
    }
    pub fn add_case(&self, switch: Value, case: Value, block: BasicBlock) {
        unsafe { ffi::LLVMAddCase(switch.0, case.0, block.0) };
    }
    pub fn ret(&self, value: Value) {
        unsafe {
            ffi::LLVMBuildRet(self.0, value.0);
        }
    }
    pub fn ret_void(&self) {
        unsafe {
            ffi::LLVMBuildRetVoid(self.0);
        }
    }
    pub fn unreachable(&self) {
        unsafe {
            ffi::LLVMBuildUnreachable(self.0);
        }
    }
    pub fn call(&self, ty: Type, func: Function, args: &[Value], label: &str) -> Value {
        self.call_value(ty, func.as_value(), args, label)
    }
    /// Indirect call through a function-pointer `Value` (vtable dispatch).
    pub fn call_value(&self, ty: Type, func: Value, args: &[Value], label: &str) -> Value {
        // Void calls must not carry a result name.
        let is_void = unsafe {
            let ret = ffi::LLVMGetReturnType(ty.0);
            !ret.is_null() && ffi::LLVMGetTypeKind(ret) == 0
        };
        let name = if is_void { "" } else { label };
        Value(unsafe {
            ffi::LLVMBuildCall2(
                self.0,
                ty.0,
                func.0,
                args.as_ptr() as *const Raw,
                args.len() as c_int,
                Self::label_ptr(name).as_ptr(),
            )
        })
    }
    pub fn extract_value(&self, value: Value, index: u32, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildExtractValue(self.0, value.0, index, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn select(&self, cond: Value, then_value: Value, else_value: Value, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildSelect(
                self.0,
                cond.0,
                then_value.0,
                else_value.0,
                Self::label_ptr(label).as_ptr(),
            )
        })
    }
    pub fn insert_value(&self, value: Value, elem: Value, index: u32, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildInsertValue(
                self.0,
                value.0,
                elem.0,
                index,
                Self::label_ptr(label).as_ptr(),
            )
        })
    }
    pub fn sext(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe { ffi::LLVMBuildSExt(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr()) })
    }
    pub fn zext(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe { ffi::LLVMBuildZExt(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr()) })
    }
    pub fn trunc(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildTrunc(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fpext(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildFPExt(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fptrunc(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildFPTrunc(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fptosi(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildFPToSI(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fptoui(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildFPToUI(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn sitofp(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildSIToFP(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn uitofp(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildUIToFP(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn fneg(&self, value: Value, label: &str) -> Value {
        Value(unsafe { ffi::LLVMBuildFNeg(self.0, value.0, Self::label_ptr(label).as_ptr()) })
    }
    pub fn bitcast(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildBitCast(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn ptrtoint(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildPtrToInt(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }
    pub fn inttoptr(&self, value: Value, ty: Type, label: &str) -> Value {
        Value(unsafe {
            ffi::LLVMBuildIntToPtr(self.0, value.0, ty.0, Self::label_ptr(label).as_ptr())
        })
    }

    builder_binop!(add, LLVMBuildAdd);
    builder_binop!(sub, LLVMBuildSub);
    builder_binop!(mul, LLVMBuildMul);
    builder_binop!(udiv, LLVMBuildUDiv);
    builder_binop!(sdiv, LLVMBuildSDiv);
    builder_binop!(urem, LLVMBuildURem);
    builder_binop!(srem, LLVMBuildSRem);
    builder_binop!(fadd, LLVMBuildFAdd);
    builder_binop!(fsub, LLVMBuildFSub);
    builder_binop!(fmul, LLVMBuildFMul);
    builder_binop!(fdiv, LLVMBuildFDiv);
    builder_binop!(frem, LLVMBuildFRem);
    builder_binop!(shl, LLVMBuildShl);
    builder_binop!(lshr, LLVMBuildLShr);
    builder_binop!(ashr, LLVMBuildAShr);
    builder_binop!(and, LLVMBuildAnd);
    builder_binop!(or, LLVMBuildOr);
    builder_binop!(xor, LLVMBuildXor);
}

pub const ICMP_EQ: c_int = 32;
pub const ICMP_NE: c_int = 33;
pub const ICMP_UGT: c_int = 34;
pub const ICMP_UGE: c_int = 35;
pub const ICMP_ULT: c_int = 36;
pub const ICMP_ULE: c_int = 37;
pub const ICMP_SGT: c_int = 38;
pub const ICMP_SGE: c_int = 39;
pub const ICMP_SLT: c_int = 40;
pub const ICMP_SLE: c_int = 41;

pub const OEQ: c_int = 1;
pub const OGT: c_int = 2;
pub const OGE: c_int = 3;
pub const OLT: c_int = 4;
pub const OLE: c_int = 5;
pub const ONE: c_int = 6;

#[cfg(feature = "llvm")]
mod ffi {
    use std::ffi::{c_char, c_int, c_uint, c_void};

    use super::OrcCSymbolMapPair;

    pub const LLVM_RELOC_PIC: c_int = 2;
    pub const LLVM_CODE_MODEL_LARGE: c_int = 5;

    unsafe extern "C" {
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86TargetInfo();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86Target();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86TargetMC();
        #[cfg(target_arch = "x86_64")]
        pub fn LLVMInitializeX86AsmPrinter();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64TargetInfo();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64Target();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64TargetMC();
        #[cfg(target_arch = "aarch64")]
        pub fn LLVMInitializeAArch64AsmPrinter();

        pub fn LLVMContextCreate() -> *mut c_void;
        pub fn LLVMContextDispose(ctx: *mut c_void);
        pub fn LLVMModuleCreateWithNameInContext(
            name: *const c_char,
            ctx: *mut c_void,
        ) -> *mut c_void;
        pub fn LLVMDisposeModule(m: *mut c_void);
        pub fn LLVMSetTarget(m: *mut c_void, triple: *const c_char);
        pub fn LLVMSetDataLayout(m: *mut c_void, layout: *const c_char);
        pub fn LLVMCreateBuilderInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMDisposeBuilder(b: *mut c_void);
        // Debug info (DIBuilder).
        pub fn LLVMCreateDIBuilder(m: *mut c_void) -> *mut c_void;
        pub fn LLVMDIBuilderFinalize(b: *mut c_void);
        pub fn LLVMDisposeDIBuilder(b: *mut c_void);
        pub fn LLVMDIBuilderCreateFile(
            b: *mut c_void,
            filename: *const c_char,
            filename_len: usize,
            directory: *const c_char,
            directory_len: usize,
        ) -> *mut c_void;
        pub fn LLVMDIBuilderCreateCompileUnit(
            b: *mut c_void,
            lang: c_uint,
            file: *mut c_void,
            producer: *const c_char,
            producer_len: usize,
            is_optimized: c_int,
            flags: *const c_char,
            flags_len: usize,
            runtime_ver: c_uint,
            split_name: *const c_char,
            split_name_len: usize,
            kind: c_uint,
            dwo_id: c_uint,
            split_debug_inlining: c_int,
            debug_info_for_profiling: c_int,
            sys_root: *const c_char,
            sys_root_len: usize,
            sdk: *const c_char,
            sdk_len: usize,
        ) -> *mut c_void;
        pub fn LLVMDIBuilderCreateSubroutineType(
            b: *mut c_void,
            file: *mut c_void,
            param_types: *mut *mut c_void,
            num_param_types: c_uint,
            flags: c_uint,
        ) -> *mut c_void;
        pub fn LLVMDIBuilderCreateFunction(
            b: *mut c_void,
            scope: *mut c_void,
            name: *const c_char,
            name_len: usize,
            linkage_name: *const c_char,
            linkage_name_len: usize,
            file: *mut c_void,
            line_no: c_uint,
            ty: *mut c_void,
            is_local_to_unit: c_int,
            is_definition: c_int,
            scope_line: c_uint,
            flags: c_uint,
            is_optimized: c_int,
        ) -> *mut c_void;
        pub fn LLVMDIBuilderCreateDebugLocation(
            ctx: *mut c_void,
            line: c_uint,
            column: c_uint,
            scope: *mut c_void,
            inlined_at: *mut c_void,
        ) -> *mut c_void;
        pub fn LLVMSetSubprogram(func: *mut c_void, subprogram: *mut c_void);
        pub fn LLVMSetCurrentDebugLocation2(b: *mut c_void, loc: *mut c_void);
        pub fn LLVMGetMDKindIDInContext(
            ctx: *mut c_void,
            name: *const c_char,
            name_len: usize,
        ) -> c_uint;
        pub fn LLVMMDStringInContext2(
            ctx: *mut c_void,
            text: *const c_char,
            len: usize,
        ) -> *mut c_void;
        pub fn LLVMMDNodeInContext2(
            ctx: *mut c_void,
            operands: *mut *mut c_void,
            count: usize,
        ) -> *mut c_void;
        pub fn LLVMMetadataAsValue(ctx: *mut c_void, metadata: *mut c_void) -> *mut c_void;
        pub fn LLVMValueAsMetadata(val: *mut c_void) -> *mut c_void;
        pub fn LLVMSetMetadata(instr: *mut c_void, kind: c_uint, node: *mut c_void);
        pub fn LLVMGetBasicBlockTerminator(block: *mut c_void) -> *mut c_void;
        pub fn LLVMGetFirstInstruction(block: *mut c_void) -> *mut c_void;
        // ORC LLJIT.
        pub fn LLVMOrcCreateLLJITBuilder() -> *mut c_void;
        pub fn LLVMOrcLLJITBuilderSetJITTargetMachineBuilder(b: *mut c_void, jtmb: *mut c_void);
        pub fn LLVMOrcCreateLLJIT(result: *mut *mut c_void, b: *mut c_void) -> *mut c_void;
        pub fn LLVMOrcDisposeLLJIT(j: *mut c_void) -> *mut c_void;
        pub fn LLVMOrcLLJITGetMainJITDylib(j: *mut c_void) -> *mut c_void;
        pub fn LLVMOrcLLJITMangleAndIntern(j: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn LLVMOrcAbsoluteSymbols(
            syms: *mut OrcCSymbolMapPair,
            num_pairs: usize,
        ) -> *mut c_void;
        pub fn LLVMOrcJITDylibDefine(jd: *mut c_void, mu: *mut c_void) -> *mut c_void;
        pub fn LLVMOrcCreateDynamicLibrarySearchGeneratorForProcess(
            result: *mut *mut c_void,
            global_prefix: c_char,
            filter: *mut c_void,
            filter_ctx: *mut c_void,
        ) -> *mut c_void;
        pub fn LLVMOrcJITDylibAddGenerator(jd: *mut c_void, dg: *mut c_void);
        pub fn LLVMOrcLLJITAddObjectFile(
            j: *mut c_void,
            jd: *mut c_void,
            buffer: *mut c_void,
        ) -> *mut c_void;
        pub fn LLVMOrcLLJITLookup(
            j: *mut c_void,
            result: *mut u64,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMOrcJITTargetMachineBuilderDetectHost(result: *mut *mut c_void) -> *mut c_void;
        pub fn LLVMCreateMemoryBufferWithMemoryRangeCopy(
            input: *const c_void,
            length: usize,
            buffer_name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMGetErrorMessage(err: *mut c_void) -> *mut c_char;
        pub fn LLVMDisposeErrorMessage(msg: *mut c_char);
        pub fn LLVMPositionBuilderAtEnd(b: *mut c_void, block: *mut c_void);
        pub fn LLVMPositionBuilderBefore(b: *mut c_void, instr: *mut c_void);
        pub fn LLVMAppendBasicBlockInContext(
            ctx: *mut c_void,
            func: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;

        pub fn LLVMGetDefaultTargetTriple() -> *mut c_char;
        pub fn LLVMGetTargetFromTriple(
            triple: *const c_char,
            target: *mut *mut c_void,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn LLVMCreateTargetMachine(
            target: *mut c_void,
            triple: *const c_char,
            cpu: *const c_char,
            features: *const c_char,
            level: c_int,
            reloc: c_int,
            model: c_int,
        ) -> *mut c_void;
        pub fn LLVMCreateTargetDataLayout(tm: *mut c_void) -> *mut c_void;
        pub fn LLVMDisposeTargetData(data: *mut c_void);
        pub fn LLVMDisposeTargetMachine(tm: *mut c_void);
        pub fn LLVMCopyStringRepOfTargetData(data: *mut c_void) -> *mut c_char;
        pub fn LLVMTargetMachineEmitToFile(
            tm: *mut c_void,
            m: *mut c_void,
            filename: *const c_char,
            codegenfiletype: c_int,
            error: *mut *mut c_char,
        ) -> c_int;
        pub fn LLVMDisposeMessage(msg: *mut c_char);

        pub fn LLVMVoidTypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt1TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt8TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt16TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt32TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt64TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMInt128TypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMIntTypeInContext(ctx: *mut c_void, num_bits: c_uint) -> *mut c_void;
        pub fn LLVMFloatTypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMDoubleTypeInContext(ctx: *mut c_void) -> *mut c_void;
        pub fn LLVMPointerTypeInContext(ctx: *mut c_void, addr_space: c_uint) -> *mut c_void;
        pub fn LLVMArrayType2(elem: *mut c_void, count: u64) -> *mut c_void;
        pub fn LLVMStructCreateNamed(ctx: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn LLVMStructSetBody(
            ty: *mut c_void,
            elems: *const *mut c_void,
            count: c_int,
            packed: c_int,
        );
        pub fn LLVMStructTypeInContext(
            ctx: *mut c_void,
            elems: *const *mut c_void,
            count: c_int,
            packed: c_int,
        ) -> *mut c_void;
        pub fn LLVMFunctionType(
            ret: *mut c_void,
            params: *const *mut c_void,
            count: c_int,
            is_var_arg: c_int,
        ) -> *mut c_void;
        pub fn LLVMABISizeOfType(data: *mut c_void, ty: *mut c_void) -> u64;
        pub fn LLVMABIAlignmentOfType(data: *mut c_void, ty: *mut c_void) -> c_uint;

        pub fn LLVMAddFunction(m: *mut c_void, name: *const c_char, ty: *mut c_void)
        -> *mut c_void;
        pub fn LLVMCountParams(fn_: *mut c_void) -> c_uint;
        pub fn LLVMGetParam(fn_: *mut c_void, index: c_uint) -> *mut c_void;
        pub fn LLVMAddGlobal(m: *mut c_void, ty: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn LLVMSetInitializer(global: *mut c_void, val: *mut c_void);
        pub fn LLVMSetLinkage(global: *mut c_void, linkage: c_int);
        pub fn LLVMVerifyModule(m: *mut c_void, action: c_int, error: *mut *mut c_char) -> c_int;
        pub fn LLVMPrintModuleToString(m: *mut c_void) -> *mut c_char;
        pub fn LLVMPrintModuleToFile(
            m: *mut c_void,
            filename: *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;

        pub fn LLVMConstInt(ty: *mut c_void, val: u64, sign_extend: c_int) -> *mut c_void;
        pub fn LLVMConstIntOfArbitraryPrecision(
            ty: *mut c_void,
            num_words: c_uint,
            words: *const u64,
        ) -> *mut c_void;
        pub fn LLVMConstReal(ty: *mut c_void, val: f64) -> *mut c_void;
        pub fn LLVMConstIntToPtr(val: *mut c_void, ty: *mut c_void) -> *mut c_void;
        pub fn LLVMConstPointerNull(ty: *mut c_void) -> *mut c_void;
        pub fn LLVMConstStringInContext(
            ctx: *mut c_void,
            str: *const c_char,
            len: c_int,
            dont_null_terminate: c_int,
        ) -> *mut c_void;
        pub fn LLVMConstBitCast(val: *mut c_void, ty: *mut c_void) -> *mut c_void;
        pub fn LLVMConstArray(
            ty: *mut c_void,
            vals: *const *mut c_void,
            len: c_uint,
        ) -> *mut c_void;
        pub fn LLVMGetUndef(ty: *mut c_void) -> *mut c_void;

        pub fn LLVMBuildAlloca(b: *mut c_void, ty: *mut c_void, name: *const c_char)
        -> *mut c_void;
        pub fn LLVMBuildLoad2(
            b: *mut c_void,
            ty: *mut c_void,
            ptr: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildStore(b: *mut c_void, val: *mut c_void, ptr: *mut c_void) -> *mut c_void;
        pub fn LLVMBuildGEP2(
            b: *mut c_void,
            ty: *mut c_void,
            base: *mut c_void,
            indices: *const *mut c_void,
            num_indices: c_int,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildICmp(
            b: *mut c_void,
            pred: c_int,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFCmp(
            b: *mut c_void,
            pred: c_int,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildBr(b: *mut c_void, dest: *mut c_void) -> *mut c_void;
        pub fn LLVMBuildCondBr(
            b: *mut c_void,
            cond: *mut c_void,
            then_: *mut c_void,
            else_: *mut c_void,
        ) -> *mut c_void;
        pub fn LLVMBuildSwitch(
            b: *mut c_void,
            v: *mut c_void,
            dest: *mut c_void,
            num_cases: c_uint,
        ) -> *mut c_void;
        pub fn LLVMAddCase(sw: *mut c_void, case: *mut c_void, dest: *mut c_void);
        pub fn LLVMBuildRet(b: *mut c_void, val: *mut c_void) -> *mut c_void;
        pub fn LLVMBuildRetVoid(b: *mut c_void) -> *mut c_void;
        pub fn LLVMBuildUnreachable(b: *mut c_void) -> *mut c_void;
        pub fn LLVMBuildCall2(
            b: *mut c_void,
            ty: *mut c_void,
            fn_: *mut c_void,
            args: *const *mut c_void,
            num_args: c_int,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildExtractValue(
            b: *mut c_void,
            agg: *mut c_void,
            index: c_uint,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildInsertValue(
            b: *mut c_void,
            agg: *mut c_void,
            elem: *mut c_void,
            index: c_uint,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSelect(
            b: *mut c_void,
            cond: *mut c_void,
            then_value: *mut c_void,
            else_value: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSExt(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildZExt(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildTrunc(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFPExt(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFPTrunc(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFPToSI(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFPToUI(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSIToFP(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildUIToFP(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildBitCast(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildPtrToInt(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildIntToPtr(
            b: *mut c_void,
            val: *mut c_void,
            ty: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildAdd(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSub(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildMul(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildUDiv(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSDiv(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildURem(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildSRem(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFAdd(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFSub(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFMul(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFDiv(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFRem(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildFNeg(b: *mut c_void, val: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn LLVMBuildShl(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildLShr(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildAShr(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildAnd(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildOr(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;
        pub fn LLVMBuildXor(
            b: *mut c_void,
            lhs: *mut c_void,
            rhs: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void;

        pub fn LLVMLookupIntrinsicID(name: *const c_char, len: usize) -> c_uint;
        pub fn LLVMGetIntrinsicDeclaration(
            m: *mut c_void,
            id: c_uint,
            params: *const *mut c_void,
            num_params: usize,
        ) -> *mut c_void;
        pub fn LLVMCreatePassBuilderOptions() -> *mut c_void;
        pub fn LLVMDisposePassBuilderOptions(opts: *mut c_void);
        pub fn LLVMRunPasses(
            m: *mut c_void,
            passes: *const c_char,
            tm: *mut c_void,
            opts: *mut c_void,
        ) -> *mut c_char;
        pub fn LLVMGetTypeKind(ty: *mut c_void) -> c_int;
        pub fn LLVMGetReturnType(ty: *mut c_void) -> *mut c_void;
    }
}
