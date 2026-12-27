//! MIR execution. This is a test oracle: it checks bounds and overflow
//! exactly where codegen must, and any disagreement with LLVM is a codegen
//! bug until proven otherwise.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use zyl_common::Span;
use zyl_mir::{
    BinOp, Callee, Constant, LocalId, MirTy, Place, Program, Rvalue, Stmt, Terminator, UnOp,
};
use zyl_sema::ty::AdtId;

use crate::value::{Value, default_value};

#[derive(Clone, Debug)]
pub struct Panic {
    pub message: String,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub panic: Option<Panic>,
}

enum Flow {
    Continue,
}

/// Shared element storage of an aggregate value (struct fields, array
/// elements, …), for slot write-back aliasing.
type SlotContainer = Rc<RefCell<Vec<Value>>>;

/// One write-back mapping: the borrow cell, plus the aggregate slot the
/// snapshot was taken from. The address is the map key, but it is only
/// trusted while the `Weak` still upgrades to that same cell — a freed
/// cell's address can be reused by an unrelated later allocation, and a
/// stale entry then makes an ordinary reference look like a raw pointer
/// into the wrong container (flaky interpreter panics/aliasing).
struct SlotWriteback {
    cell: Weak<RefCell<Value>>,
    container: SlotContainer,
    slot: usize,
}

/// Borrowed or owned program. The owned arm is an `Rc` so call
/// sites can clone the handle out and borrow the program without
/// holding `&self` across `&mut self` calls.
pub enum ProgramRef<'p> {
    Borrowed(&'p Program),
    Owned(std::rc::Rc<Program>),
}

impl std::ops::Deref for ProgramRef<'_> {
    type Target = Program;
    fn deref(&self) -> &Program {
        match self {
            ProgramRef::Borrowed(p) => p,
            ProgramRef::Owned(rc) => rc,
        }
    }
}

pub struct Interpreter<'p> {
    program: ProgramRef<'p>,
    input: Vec<u8>,
    input_pos: usize,
    output: String,
    stderr: String,
    steps: u64,
    step_limit: u64,
    /// Cooperative thread tasks (spawned closures not yet run).
    tasks: Vec<TaskState>,
    /// Mutex/rwlock side tables keyed by handle id.
    mutexes: HashMap<i64, MutexState>,
    /// Channel side tables keyed by handle id.
    channels: HashMap<i64, ChanState>,
    /// Rc side tables keyed by handle id.
    rcs: HashMap<i64, RcState>,
    next_id: i64,
    task_depth: usize,
    /// Per-activation initialized-local sets (top = current frame), for
    /// running `Drop` on panic unwind.
    frame_inits: Vec<std::collections::HashSet<zyl_mir::LocalId>>,
    /// Logical worker bound for spawned tasks. The interpreter is
    /// cooperative, so execution always follows spawn order; the bound
    /// only groups pending tasks into deterministic batches, which is
    /// what makes `--workers=1` and `--workers=4` produce identical
    /// traces under the interp engine.
    workers: usize,
    program_args: Vec<String>,
    program_env: HashMap<String, String>,
    /// Write-back slots for snapshot `&mut` cells taken from a
    /// field/index place of a shared aggregate (e.g. `&mut self.a`
    /// inside an `IndexMut` impl): cell address -> (container, slot).
    /// Writes through the cell mirror into the container, matching
    /// native aliasing; without this the write lands in a snapshot
    /// cell nobody reads again.
    slot_writebacks: RefCell<HashMap<usize, SlotWriteback>>,
    /// Virtual clock (ms) for poll-mode `SleepMs`: advances only
    /// when every runnable task is asleep, so traces never depend
    /// on wall time.
    now_ms: u64,
    /// Set by the scheduler when no task can progress: poll-mode
    /// `TryRecv` then reports ready so the segment executes the
    /// recv and observes the pre-poll `None` outcome.
    poll_force_chan: bool,
}

/// A suspended async-task frame (stage-2 interp poll execution):
/// locals and PC parked at a suspend statement until its wake
/// condition holds.
struct SuspendedFrame {
    locals: Vec<Value>,
    inits: std::collections::HashSet<zyl_mir::LocalId>,
    block: zyl_mir::BlockId,
    stmt: usize,
    wake: Wake,
}

/// Outcome of one `poll_step` on an async task.
enum PollStep {
    Done(Value),
    Suspended,
}

#[derive(Clone, Copy, Debug)]
enum Wake {
    /// Virtual-clock deadline (ms).
    Sleep(u64),
    /// Inner task id (`.await`).
    Join(usize),
    /// Channel id (`ChanRecv`); `forced` resumes with the
    /// pre-poll behavior (empty recv yields `None`).
    Chan(i64, bool),
}

struct TaskState {
    closure: Value,
    done: bool,
    result: Value,
    /// MIR `env_drop`: the env owns its captures (creator-frame
    /// drops were suppressed at lowering), so drop them when the
    /// task finishes — success path only; on panic the creator
    /// frame's unwind drops its locals as usual.
    env_drop: bool,
    /// Parked poll frame for async tasks suspended mid-body.
    suspended: Option<SuspendedFrame>,
    /// Heap state value for poll-transformed async tasks
    /// (`Program::poll_infos` present for the closure's function).
    poll: Option<Value>,
}

#[derive(Clone)]
struct MutexState {
    writer: bool,
    readers: u32,
    data: Rc<RefCell<Value>>,
}

struct ChanState {
    queue: VecDeque<Value>,
    capacity: usize,
    closed: bool,
    /// Number of live endpoint handles (sender + receiver). Mirrors
    /// the runtime's atomic refcount so `Drop` releases stay paired.
    refs: i64,
}

struct RcState {
    count: i64,
    data: Rc<RefCell<Value>>,
}

const DEFAULT_STEP_LIMIT: u64 = 100_000_000;

impl<'p> Interpreter<'p> {
    pub fn new(program: &'p Program, input: &[u8]) -> Self {
        Self::with_ref(ProgramRef::Borrowed(program), input)
    }

    /// Interpreter over an owned (e.g. poll-transformed) program.
    pub fn new_owned(program: Program, input: &[u8]) -> Self {
        Self::with_ref(ProgramRef::Owned(std::rc::Rc::new(program)), input)
    }

    /// A cloneable handle to the program (borrow outlives `&self`
    /// borrows for frame-local use in call paths).
    fn program_ref(&self) -> ProgramRef<'p> {
        match &self.program {
            ProgramRef::Borrowed(p) => ProgramRef::Borrowed(p),
            ProgramRef::Owned(rc) => ProgramRef::Owned(rc.clone()),
        }
    }

    fn with_ref(program: ProgramRef<'p>, input: &[u8]) -> Self {
        Self {
            program,
            input: input.to_vec(),
            input_pos: 0,
            output: String::new(),
            stderr: String::new(),
            steps: 0,
            step_limit: DEFAULT_STEP_LIMIT,
            tasks: Vec::new(),
            mutexes: HashMap::new(),
            channels: HashMap::new(),
            rcs: HashMap::new(),
            next_id: 1,
            task_depth: 0,
            frame_inits: Vec::new(),
            workers: 1,
            program_args: Vec::new(),
            program_env: HashMap::new(),
            slot_writebacks: RefCell::new(HashMap::new()),
            now_ms: 0,
            poll_force_chan: false,
        }
    }

    /// Set the logical worker bound (at least 1). See `workers`.
    pub fn with_workers(mut self, workers: usize) -> Self {
        self.workers = workers.max(1);
        self
    }

    /// Process arguments for `std::env::args()` (index 0 is argv\[0\]).
    pub fn with_program_args(mut self, args: Vec<String>) -> Self {
        self.program_args = args;
        self
    }

    /// Environment for `std::env::var()` lookups.
    pub fn with_program_env(mut self, env: HashMap<String, String>) -> Self {
        self.program_env = env;
        self
    }

    pub fn run_entry(&mut self) -> Outcome {
        let Some(entry) = self.program.entry else {
            return Outcome {
                stdout: self.output.clone(),
                stderr: self.stderr.clone(),
                exit_code: 3,
                panic: Some(Panic {
                    message: "no `main` function".to_string(),
                    span: Span::default(),
                }),
            };
        };
        match self.call_function(entry, Vec::new(), Span::default()) {
            Ok(value) => {
                let exit_code = self.entry_exit_code(&value);
                Outcome {
                    stdout: self.output.clone(),
                    stderr: self.stderr.clone(),
                    exit_code,
                    panic: None,
                }
            }
            Err(panic) => Outcome {
                stdout: self.output.clone(),
                stderr: self.stderr.clone(),
                exit_code: 1,
                panic: Some(panic),
            },
        }
    }

    fn entry_exit_code(&mut self, value: &Value) -> i32 {
        if let Value::Enum {
            variant, fields, ..
        } = value
            && *variant == 1
            && let Some(err) = fields.borrow().first().cloned()
        {
            // `E: Error` ADT payloads print via `message()`; builtin
            // scalar/string errors print themselves. All to stderr.
            let adt_id = match &err {
                Value::Struct { adt, .. } | Value::Enum { adt, .. } => Some(*adt),
                _ => None,
            };
            let message_idx = adt_id.and_then(|adt| {
                self.program
                    .functions
                    .iter()
                    .position(|f| f.name == "message" && f.self_adt == Some(adt))
            });
            if let Some(idx) = message_idx
                && let Ok(Value::Str(text)) =
                    self.call_function(idx, vec![err.clone()], Span::default())
            {
                self.stderr.push_str(&text);
                self.stderr.push('\n');
                return 1;
            }
            match &err {
                Value::Int(bits) => {
                    let signed = sign_extend(*bits, 64);
                    self.stderr.push_str(&signed.to_string());
                }
                Value::Str(text) => self.stderr.push_str(text),
                _ => self.stderr.push_str(&format_value(&self.program, &err)),
            }
            self.stderr.push('\n');
            1
        } else {
            0
        }
    }

    fn tick(&mut self, span: Span) -> Result<(), Panic> {
        self.steps += 1;
        if self.steps > self.step_limit {
            return Err(Panic {
                message: "step limit exceeded".to_string(),
                span,
            });
        }
        Ok(())
    }

    fn call_function(
        &mut self,
        index: usize,
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, Panic> {
        let holder = self.program_ref();
        let func = &holder.functions[index];
        let mut locals: Vec<Value> = func
            .locals
            .iter()
            .map(|local| default_value(&self.program, &local.ty, 0))
            .collect();
        let mut inits: std::collections::HashSet<zyl_mir::LocalId> =
            std::collections::HashSet::new();
        for (param, arg) in func.params.iter().zip(args.iter()) {
            if let Some(slot) = locals.get_mut(param.local.0 as usize) {
                *slot = arg.clone();
                inits.insert(param.local);
            }
        }
        self.frame_inits.push(inits);
        let result = self.call_function_inner(index, func, &mut locals, span);
        if result.is_err() {
            // Panic unwind: run `Drop` for this frame's live owned
            // locals, innermost scope last-declared first, then keep
            // unwinding through the caller frames.
            self.drop_frame_locals(func, &mut locals, span);
        }
        self.frame_inits.pop();
        result
    }

    fn drop_frame_locals(&mut self, func: &zyl_mir::Function, locals: &mut [Value], span: Span) {
        let Some(inits) = self.frame_inits.last().cloned() else {
            return;
        };
        for local in func.locals.iter().rev() {
            if !inits.contains(&local.id) {
                continue;
            }
            let declared = func.local_ty(local.id);
            // References/pointers own nothing; never drop through them.
            if matches!(declared, MirTy::Ref { .. } | MirTy::RawPtr { .. }) {
                continue;
            }
            let value = locals[local.id.0 as usize].clone();
            // A mutable borrow wraps an owned local in `Value::Ref` in
            // place; unwrap it for declared owned ADTs so unwinding still
            // drops the pointee.
            let owned = match &value {
                Value::Ref(cell)
                    if matches!(declared, MirTy::Adt { .. } | MirTy::Tuple(_)) =>
                {
                    cell.borrow().clone()
                }
                other => other.clone(),
            };
            let adt = match &owned {
                Value::Struct { adt, .. } | Value::Enum { adt, .. } => Some(*adt),
                _ => None,
            };
            if let Some(adt) = adt
                && let Some(drop_fn) = self
                    .program
                    .functions
                    .iter()
                    .position(|f| f.self_adt == Some(adt) && f.name == "drop")
            {
                locals[local.id.0 as usize] = Value::Unit;
                // Secondary panics during unwinding are ignored: the
                // original panic wins.
                let _ = self.call_function(drop_fn, vec![value], span);
            } else if matches!(declared, MirTy::Tuple(_)) {
                // Unwinding drops live tuple fields front to back; moved
                // fields were cleared to `Unit` when they were moved out.
                locals[local.id.0 as usize] = Value::Unit;
                let _ = self.drop_value_typed(&owned, &declared, span);
            } else if matches!(&owned, Value::Enum { .. })
                && self.program.adts[adt.unwrap().0 as usize].kind == zyl_mir::AdtKind::Enum
            {
                // Enum payloads drop on unwind too (mirrors codegen's
                // cleanup glue); secondary panics are ignored as above.
                locals[local.id.0 as usize] = Value::Unit;
                let _ = self.drop_value_typed(&owned, &declared, span);
            }
        }
    }

    fn call_function_inner(
        &mut self,
        _index: usize,
        func: &zyl_mir::Function,
        locals: &mut [Value],
        span: Span,
    ) -> Result<Value, Panic> {
        let mut block_id = func.entry;
        loop {
            let block = func.block(block_id).clone();
            for stmt in &block.stmts {
                self.tick(stmt_span(stmt))?;
                self.exec_stmt(func, &mut *locals, stmt)?;
            }
            block_id = match block.terminator.clone() {
                Some(Terminator::Goto(target)) => target,
                Some(Terminator::Switch {
                    value,
                    cases,
                    default,
                }) => {
                    let key = switch_key(func, locals, &value);
                    cases
                        .iter()
                        .find(|(case, _)| *case == key)
                        .map(|(_, target)| *target)
                        .unwrap_or(default)
                }
                Some(Terminator::Return(Some(local))) => {
                    return Ok(locals[local.0 as usize].clone());
                }
                Some(Terminator::Return(None)) => return Ok(Value::Unit),
                Some(Terminator::Unreachable) | None => {
                    return Err(Panic {
                        message: "execution reached unreachable code".to_string(),
                        span,
                    });
                }
            };
        }
    }

    fn exec_stmt(
        &mut self,
        func: &zyl_mir::Function,
        locals: &mut [Value],
        stmt: &Stmt,
    ) -> Result<Flow, Panic> {
        match stmt {
            Stmt::Nop { .. } | Stmt::Assume { .. } => Ok(Flow::Continue),
            Stmt::ContractCheck {
                cond,
                message,
                span,
            } => {
                let ok = matches!(locals[cond.0 as usize], Value::Bool(true));
                if !ok {
                    return Err(Panic {
                        message: message.clone(),
                        span: *span,
                    });
                }
                Ok(Flow::Continue)
            }
            Stmt::FreeArena { local, .. } => {
                if let Value::Arena(cells) = &locals[local.0 as usize] {
                    cells.borrow_mut().clear();
                }
                Ok(Flow::Continue)
            }
            Stmt::Drop { place, span } => {
                let value = self.get_place(func, locals, place, *span)?;
                // Bound the slot write-back registry by live borrows:
                // dropping a snapshot cell unregisters it.
                if let Value::Ref(cell) = &value {
                    self.slot_writebacks
                        .borrow_mut()
                        .remove(&(Rc::as_ptr(cell) as usize));
                }
                // Trait objects drop through the vtable header's drop
                // slot (the concrete `Drop` instance), mirroring native.
                let dyn_drop = match &value {
                    Value::Dyn { data, vtable } => Some((*vtable, data.borrow().clone())),
                    _ => None,
                };
                let place_ty = self.place_ty(func, place);
                let is_container = matches!(
                    place_ty.deref_ref(),
                    MirTy::Adt { name, .. }
                        if matches!(name.as_str(), "Vec" | "Map" | "ArenaVec")
                ) || matches!(place_ty.deref_ref(), MirTy::Tuple(_))
                    || matches!(
                        place_ty.deref_ref(),
                        MirTy::Adt { id, .. }
                            if self.program.adts[id.0 as usize].kind
                                == zyl_mir::AdtKind::Enum
                    );
                if is_container {
                    self.drop_value_typed(&value, &place_ty, *span)?;
                } else if let Some((vtable, data_value)) = dyn_drop {
                    if let Some(drop_fn) =
                        self.program.vtables.get(vtable).and_then(|def| def.drop_fn)
                    {
                        self.call_function(drop_fn, vec![data_value], *span)?;
                    }
                } else {
                    let adt = match &value {
                        Value::Struct { adt, .. } | Value::Enum { adt, .. } => Some(*adt),
                        Value::Ref(cell) => match &*cell.borrow() {
                            Value::Struct { adt, .. } | Value::Enum { adt, .. } => Some(*adt),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(adt) = adt
                        && let Some(drop_fn) = self
                            .program
                            .functions
                            .iter()
                            .position(|f| f.self_adt == Some(adt) && f.name == "drop")
                    {
                        self.call_function(drop_fn, vec![value], *span)?;
                    }
                }
                self.set_place(func, locals, place, Value::Unit, *span)?;
                Ok(Flow::Continue)
            }
            Stmt::Assign { place, value, span } => {
                let computed = self.eval_rvalue(func, locals, value, *span)?;
                self.set_place(func, locals, place, computed, *span)?;
                let dest_local = match place {
                    Place::Local(dest) => Some(*dest),
                    _ => None,
                };
                if let Some(dest) = dest_local
                    && let Some(inits) = self.frame_inits.last_mut()
                {
                    inits.insert(dest);
                }
                // Moving/consuming a source local transfers ownership into
                // the destination; clearing its slot (and unwind registry)
                // keeps a later panic from dropping the moved ADT twice.
                // Projection moves conservatively invalidate the root's
                // unwind entry (mirrors emitters' move-aware cleanup).
                let result_copy = dest_local
                    .map(|dest| Self::mir_is_copy(&func.local_ty(dest)))
                    .unwrap_or(false);
                let mut consumed: Vec<LocalId> = Vec::new();
                let mut moved_roots: Vec<LocalId> = Vec::new();
                match value {
                    Rvalue::Use(src) => consumed.push(*src),
                    Rvalue::Struct { fields, .. } | Rvalue::Variant { fields, .. } => {
                        consumed.extend(fields.iter().copied());
                    }
                    Rvalue::Tuple(elems) | Rvalue::Array(elems) => {
                        consumed.extend(elems.iter().copied());
                    }
                    Rvalue::BoxCast { operand, .. } => consumed.push(*operand),
                    Rvalue::Field { place, index } => {
                        let moved = Place::Field(Box::new(place.clone()), *index);
                        let field_ty = self.place_ty(func, &moved);
                        if !Self::mir_is_copy(&field_ty) {
                            if tuple_field_path(func, &moved).is_some() {
                                // Moving a tuple field transfers ownership to
                                // the destination; clear the source field so
                                // unwinding does not drop it twice.
                                self.set_place(func, locals, &moved, Value::Unit, *span)?;
                            } else if !result_copy {
                                moved_roots.push(place.root());
                            }
                        }
                    }
                    Rvalue::Index { place, .. } | Rvalue::Deref(place) => {
                        if !result_copy {
                            let root = place.root();
                            if !matches!(func.local_ty(root), MirTy::Tuple(_)) {
                                moved_roots.push(root);
                            }
                        }
                    }
                    Rvalue::EnumPayload { value: src, .. } => {
                        if !result_copy {
                            if !matches!(func.local_ty(*src), MirTy::Tuple(_)) {
                                moved_roots.push(*src);
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(inits) = self.frame_inits.last_mut() {
                    for src in consumed {
                        if Some(src) == dest_local {
                            continue;
                        }
                        let src_ty = func.local_ty(src);
                        if matches!(src_ty, MirTy::Adt { .. })
                            || (matches!(src_ty, MirTy::Tuple(_))
                                && !Self::mir_is_copy(&src_ty))
                        {
                            locals[src.0 as usize] = Value::Unit;
                            inits.remove(&src);
                        }
                    }
                    for root in moved_roots {
                        if Some(root) != dest_local {
                            inits.remove(&root);
                        }
                    }
                }
                Ok(Flow::Continue)
            }
        }
    }

    /// Mirrors `zyl_mir::lower::mir_is_copy`: places of Copy types do not
    /// move ownership out of their root.
    fn mir_is_copy(ty: &MirTy) -> bool {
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
            MirTy::Tuple(elems) => elems.iter().all(Self::mir_is_copy),
            _ => false,
        }
    }

    /// The type of a place, mirroring codegen's `place_ty_of`
    /// (used to drive typed element drops).
    fn place_ty(&self, func: &zyl_mir::Function, place: &Place) -> MirTy {
        match place {
            Place::Local(id) => func.local_ty(*id),
            Place::Deref(base) => {
                let base_ty = self.place_ty(func, base);
                match &base_ty {
                    MirTy::Adt { name, args, .. } if name == "Box" && args.len() == 1 => {
                        args[0].clone()
                    }
                    _ => base_ty.deref_ref().clone(),
                }
            }
            Place::Field(base, index) => {
                let base_ty = self.place_ty(func, base);
                match base_ty.deref_ref() {
                    MirTy::Tuple(elems) => {
                        elems.get(*index).cloned().unwrap_or(MirTy::Error)
                    }
                    MirTy::Adt { id, args, .. } => {
                        let def = &self.program.adts[id.0 as usize];
                        // Struct fields live in `fields`; `variants` is
                        // empty for them. Reading `variants` here typed
                        // every struct field as `Error`, which silently
                        // skipped element drops inside a field-typed
                        // container (`HashMap::clear` over `Vec<Vec<(K,V)>>`).
                        let fields = match def.kind {
                            zyl_mir::AdtKind::Enum => def
                                .variants
                                .first()
                                .map(|variant| variant.fields.clone())
                                .unwrap_or_default(),
                            _ => def.fields.clone(),
                        };
                        Program::instantiate(&fields, args)
                            .get(*index)
                            .cloned()
                            .unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                }
            }
            Place::Index(base, _) => {
                let base_ty = self.place_ty(func, base);
                match base_ty.deref_ref().clone() {
                    MirTy::Adt { name, args, .. }
                        if matches!(name.as_str(), "Vec" | "ArenaVec") =>
                    {
                        args.first().cloned().unwrap_or(MirTy::Error)
                    }
                    MirTy::Array(elem, _) | MirTy::Slice(elem) => *elem,
                    _ => MirTy::Error,
                }
            }
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty(func, base);
                match base_ty.deref_ref() {
                    MirTy::Adt { id, args, .. } => {
                        let def = &self.program.adts[id.0 as usize];
                        let fields = def
                            .variants
                            .get(*variant)
                            .map(|v| v.fields.clone())
                            .unwrap_or_default();
                        Program::instantiate(&fields, args)
                            .get(*index)
                            .cloned()
                            .unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                }
            }
        }
    }

    /// Drop a value the way codegen's `gen_drop` would for an owned
    /// local of `ty`: containers drop their elements front to back,
    /// `Box` drops through to the pointee, ADTs with a `drop` fn run
    /// it, everything else is a no-op. Only called for container
    /// places and their elements, whose types fully determine the
    /// recursion (`Map` entries are `[key, value]` tuples here).
    fn drop_value_typed(&mut self, value: &Value, ty: &MirTy, span: Span) -> Result<(), Panic> {
        if matches!(value, Value::Unit) {
            // A moved/cleared slot is no longer owned.
            return Ok(());
        }
        if let Value::Ref(cell) = value {
            let inner = cell.borrow().clone();
            let next_ty = match ty.deref_ref() {
                // A concrete `Box<T>` is a cell holding the pointee.
                MirTy::Adt { name, args, .. } if name == "Box" => {
                    args.first().cloned().unwrap_or(MirTy::Error)
                }
                // A borrowed snapshot cell holding the container.
                t @ MirTy::Adt { name, .. }
                    if matches!(name.as_str(), "Vec" | "Map" | "ArenaVec") =>
                {
                    t.clone()
                }
                // Dropping through a plain reference is a no-op.
                _ => return Ok(()),
            };
            return self.drop_value_typed(&inner, &next_ty, span);
        }
        match ty.deref_ref().clone() {
            MirTy::Tuple(elems) => {
                if let Value::Tuple(fields) = value {
                    let fields = fields.borrow().clone();
                    for (field, elem_ty) in fields.iter().zip(elems.iter()) {
                        self.drop_value_typed(field, elem_ty, span)?;
                    }
                }
            }
            MirTy::Adt { id, name, args } => match name.as_str() {
                "Vec" | "ArenaVec" => {
                    if let (Value::Array(data), Some(elem_ty)) = (value, args.first()) {
                        let elements = data.borrow().clone();
                        for element in &elements {
                            self.drop_value_typed(element, elem_ty, span)?;
                        }
                    }
                }
                "Map" => {
                    if let Value::Array(data) = value
                        && args.len() >= 2
                    {
                        let entries = data.borrow().clone();
                        for entry in &entries {
                            if let Value::Tuple(pair) = entry {
                                let fields = pair.borrow().clone();
                                if fields.len() >= 2 {
                                    self.drop_value_typed(&fields[0], &args[0], span)?;
                                    self.drop_value_typed(&fields[1], &args[1], span)?;
                                }
                            }
                        }
                    }
                }
                "Box" => {
                    if let Value::Dyn { data, vtable } = value
                        && let Some(drop_fn) = self
                            .program
                            .vtables
                            .get(*vtable)
                            .and_then(|def| def.drop_fn)
                    {
                        let data_value = data.borrow().clone();
                        self.call_function(drop_fn, vec![data_value], span)?;
                    }
                }
                _ => {
                    if let Some(drop_fn) = self
                        .program
                        .functions
                        .iter()
                        .position(|f| f.self_adt == Some(id) && f.name == "drop")
                    {
                        self.call_function(drop_fn, vec![value.clone()], span)?;
                    } else if self.program.adts[id.0 as usize].kind == zyl_mir::AdtKind::Enum
                        && let Value::Enum {
                            variant, fields, ..
                        } = value
                    {
                        // No user `drop` fn: the live variant's payload
                        // fields drop front to back (mirrors codegen).
                        let variant_tys = self.program.adts[id.0 as usize]
                            .variants
                            .get(*variant)
                            .map(|def| Program::instantiate(&def.fields, &args))
                            .unwrap_or_default();
                        let fields = fields.borrow().clone();
                        for (field, field_ty) in fields.iter().zip(variant_tys.iter()) {
                            self.drop_value_typed(field, field_ty, span)?;
                        }
                    }
                }
            },
            MirTy::Dyn { .. } => {
                if let Value::Dyn { data, vtable } = value
                    && let Some(drop_fn) = self
                        .program
                        .vtables
                        .get(*vtable)
                        .and_then(|def| def.drop_fn)
                {
                    let data_value = data.borrow().clone();
                    self.call_function(drop_fn, vec![data_value], span)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn adt_id_named(&self, name: &str) -> AdtId {
        self.program
            .adts
            .iter()
            .find(|def| def.name == name)
            .map(|def| def.id)
            .unwrap_or(AdtId(0))
    }

    fn struct_named(&self, name: &str, fields: Vec<Value>) -> Value {
        Value::Struct {
            adt: self.adt_id_named(name),
            fields: Rc::new(RefCell::new(fields)),
        }
    }

    fn fresh_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn place_field(
        &self,
        func: &zyl_mir::Function,
        locals: &[Value],
        place: &Place,
        index: usize,
        span: Span,
    ) -> Result<Value, Panic> {
        let field_place = Place::Field(Box::new(place.clone()), index);
        self.get_place(func, locals, &field_place, span)
    }

    fn handle_id_of(value: Value) -> i64 {
        match value {
            Value::Int(bits) => sign_extend(bits, 64) as i64,
            _ => 0,
        }
    }

    /// Record a finished task: env-capture drops, then done/result.
    fn finish_task(
        &mut self,
        task_id: usize,
        closure: &Value,
        env_drop: bool,
        result: Value,
        span: Span,
    ) -> Result<(), Panic> {
        if env_drop
            && let Value::Closure {
                captures,
                capture_tys,
                ..
            } = closure
        {
            for (capture, ty) in captures.iter().zip(capture_tys.iter()) {
                // `&`/`&mut` captures: the env owns the reference,
                // not the pointee — the creator frame owns that drop.
                if matches!(ty, MirTy::Ref { .. }) {
                    continue;
                }
                self.drop_value_typed(capture, ty, span)?;
            }
        }
        self.tasks[task_id].done = true;
        self.tasks[task_id].result = result;
        Ok(())
    }

    /// The synthetic async-clone function index for a task, if the
    /// task's closure is one (stage-2 poll execution applies only
    /// to async clones; plain spawned closures run to completion).
    fn async_func_of(&self, task_id: usize) -> Option<usize> {
        match &self.tasks[task_id].closure {
            Value::Closure { func, .. }
                if self.program.functions[*func].symbol.contains(".$async") =>
            {
                Some(*func)
            }
            _ => None,
        }
    }

    /// Run an async task to completion by polling it: step until
    /// Done, satisfying each wake condition in turn (sleep advances
    /// the virtual clock, join runs the inner task, channel waits
    /// step the other pending tasks).
    fn run_task_poll(&mut self, task_id: usize, span: Span) -> Result<Value, Panic> {
        loop {
            self.task_depth += 1;
            let step = self.poll_step(task_id, span);
            self.task_depth -= 1;
            match step? {
                PollStep::Done(result) => {
                    let closure = self.tasks[task_id].closure.clone();
                    let env_drop = self.tasks[task_id].env_drop;
                    self.finish_task(task_id, &closure, env_drop, result.clone(), span)?;
                    return Ok(result);
                }
                PollStep::Suspended => {
                    match self.tasks[task_id].suspended.as_ref().map(|f| f.wake) {
                        Some(Wake::Sleep(deadline)) => {
                            self.now_ms = self.now_ms.max(deadline);
                        }
                        Some(Wake::Join(inner)) => {
                            self.run_task(inner, span)?;
                        }
                        Some(Wake::Chan(id, _)) => {
                            let mut guard = 0u32;
                            loop {
                                if self.chan_ready(id) {
                                    break;
                                }
                                guard += 1;
                                self.tick(span)?;
                                if self.step_pending_once(Some(task_id), span)? {
                                    continue;
                                }
                                // No progress: if some task is asleep,
                                // jump the virtual clock to its deadline
                                // and retry before forcing the wake.
                                match self.min_sleep_deadline() {
                                    Some(deadline) => {
                                        self.now_ms = self.now_ms.max(deadline);
                                    }
                                    None => {
                                        if let Some(frame) = &mut self.tasks[task_id].suspended {
                                            frame.wake = Wake::Chan(id, true);
                                        }
                                        break;
                                    }
                                }
                                if guard > 1000 {
                                    if let Some(frame) = &mut self.tasks[task_id].suspended {
                                        frame.wake = Wake::Chan(id, true);
                                    }
                                    break;
                                }
                            }
                        }
                        None => {}
                    }
                }
            }
        }
    }

    fn chan_ready(&self, id: i64) -> bool {
        self.channels
            .get(&id)
            .is_none_or(|state| !state.queue.is_empty() || state.closed)
    }

    fn wake_ready(&self, wake: Wake) -> bool {
        match wake {
            Wake::Sleep(deadline) => self.now_ms >= deadline,
            Wake::Join(inner) => self.tasks.get(inner).is_none_or(|t| t.done),
            Wake::Chan(id, forced) => forced || self.chan_ready(id),
        }
    }

    /// If `stmt` would block, the wake condition to park on.
    fn suspend_wake(
        &mut self,
        func: &zyl_mir::Function,
        locals: &[Value],
        stmt: &Stmt,
        span: Span,
    ) -> Result<Option<Wake>, Panic> {
        let Stmt::Assign { value, .. } = stmt else {
            return Ok(None);
        };
        match value {
            Rvalue::SleepMs { ms } => {
                let ms = sign_extend(int_bits(&locals[ms.0 as usize]), 64);
                if ms > 0 {
                    Ok(Some(Wake::Sleep(self.now_ms.saturating_add(ms as u64))))
                } else {
                    Ok(None)
                }
            }
            Rvalue::ThreadJoin { handle } => {
                let raw = self.place_field(func, locals, handle, 0, span)?;
                let inner = Self::handle_id_of(raw);
                if inner >= 0
                    && (inner as usize) < self.tasks.len()
                    && !self.tasks[inner as usize].done
                {
                    Ok(Some(Wake::Join(inner as usize)))
                } else {
                    Ok(None)
                }
            }
            Rvalue::ChanRecv { receiver } => {
                let raw = self.place_field(func, locals, receiver, 0, span)?;
                let id = Self::handle_id_of(raw);
                let empty_open = self
                    .channels
                    .get(&id)
                    .is_some_and(|state| state.queue.is_empty() && !state.closed);
                if empty_open {
                    Ok(Some(Wake::Chan(id, false)))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    /// Step one async task once: run until it completes or hits a
    /// suspending statement. Plain tasks never come here.
    fn poll_step(&mut self, task_id: usize, span: Span) -> Result<PollStep, Panic> {
        let func_index = self
            .async_func_of(task_id)
            .expect("poll_step on async task");
        let holder = self.program_ref();
        let program: &Program = &holder;
        let func = &program.functions[func_index];
        let frame = self.tasks[task_id].suspended.take();
        let (mut locals, mut block_id, mut pc, mut bypass) = match frame {
            Some(frame) => {
                let ready = self.wake_ready(frame.wake);
                self.frame_inits.push(frame.inits);
                (frame.locals, frame.block, frame.stmt, ready)
            }
            None => {
                let closure = self.tasks[task_id].closure.clone();
                let mut locals: Vec<Value> = func
                    .locals
                    .iter()
                    .map(|local| default_value(program, &local.ty, 0))
                    .collect();
                let mut inits = std::collections::HashSet::new();
                for (param, arg) in func.params.iter().zip([&closure].iter()) {
                    if let Some(slot) = locals.get_mut(param.local.0 as usize) {
                        *slot = (*arg).clone();
                        inits.insert(param.local);
                    }
                }
                self.frame_inits.push(inits);
                (locals, func.entry, 0, false)
            }
        };
        loop {
            let block = func.block(block_id).clone();
            while pc < block.stmts.len() {
                let stmt = block.stmts[pc].clone();
                self.tick(stmt_span(&stmt))?;
                if bypass {
                    bypass = false;
                } else if let Some(wake) = self.suspend_wake(func, &locals, &stmt, span)? {
                    let inits = self.frame_inits.pop().expect("poll frame inits");
                    self.tasks[task_id].suspended = Some(SuspendedFrame {
                        locals,
                        inits,
                        block: block_id,
                        stmt: pc,
                        wake,
                    });
                    return Ok(PollStep::Suspended);
                }
                if let Err(panic) = self.exec_stmt(func, &mut locals, &stmt) {
                    self.drop_frame_locals(func, &mut locals, span);
                    self.frame_inits.pop();
                    return Err(panic);
                }
                pc += 1;
            }
            block_id = match block.terminator.clone() {
                Some(Terminator::Goto(target)) => target,
                Some(Terminator::Switch {
                    value,
                    cases,
                    default,
                }) => {
                    let key = switch_key(func, &locals, &value);
                    cases
                        .iter()
                        .find(|(case, _)| *case == key)
                        .map(|(_, target)| *target)
                        .unwrap_or(default)
                }
                Some(Terminator::Return(Some(local))) => {
                    self.frame_inits.pop();
                    return Ok(PollStep::Done(locals[local.0 as usize].clone()));
                }
                Some(Terminator::Return(None)) => {
                    self.frame_inits.pop();
                    return Ok(PollStep::Done(Value::Unit));
                }
                Some(Terminator::Unreachable) | None => {
                    self.frame_inits.pop();
                    return Err(Panic {
                        message: "execution reached unreachable code".to_string(),
                        span,
                    });
                }
            };
            pc = 0;
        }
    }

    /// Step every pending task once, in spawn order (async tasks
    /// poll one segment; plain tasks run to completion). Returns
    /// whether anything completed or a channel grew — i.e. whether
    /// another scheduler round could make progress.
    fn step_pending_once(&mut self, exclude: Option<usize>, span: Span) -> Result<bool, Panic> {
        let queued_before: usize = self.channels.values().map(|s| s.queue.len()).sum();
        let done_before = self.tasks.iter().filter(|t| t.done).count();
        let pending: Vec<usize> = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(index, task)| !task.done && Some(*index) != exclude)
            .map(|(index, _)| index)
            .collect();
        for batch in pending.chunks(self.workers.max(1)) {
            for &id in batch {
                if self.tasks[id].done {
                    continue;
                }
                if self.tasks[id].poll.is_some() {
                    match self.poll_step2(id, span)? {
                        PollStep::Done(result) => {
                            let closure = self.tasks[id].closure.clone();
                            let env_drop = self.tasks[id].env_drop;
                            self.finish_task(id, &closure, env_drop, result, span)?;
                        }
                        PollStep::Suspended => {}
                    }
                } else if self.async_func_of(id).is_some() {
                    let ready = self.tasks[id]
                        .suspended
                        .as_ref()
                        .is_none_or(|f| self.wake_ready(f.wake));
                    if ready {
                        match self.poll_step(id, span)? {
                            PollStep::Done(result) => {
                                let closure = self.tasks[id].closure.clone();
                                let env_drop = self.tasks[id].env_drop;
                                self.finish_task(id, &closure, env_drop, result, span)?;
                            }
                            PollStep::Suspended => {}
                        }
                    }
                } else {
                    self.run_task(id, span)?;
                }
            }
        }
        let queued_after: usize = self.channels.values().map(|s| s.queue.len()).sum();
        let done_after = self.tasks.iter().filter(|t| t.done).count();
        Ok(done_after > done_before || queued_after > queued_before)
    }

    /// Step a poll-transformed task once: call its poll function
    /// with the heap state; 1 = Ready (result in the state slot),
    /// anything else = Pending.
    fn poll_step2(&mut self, task_id: usize, span: Span) -> Result<PollStep, Panic> {
        let func_index = match &self.tasks[task_id].closure {
            Value::Closure { func, .. } => *func,
            _ => unreachable!(),
        };
        let info = self.program.poll_infos[&func_index].clone();
        let state = self.tasks[task_id].poll.clone().expect("poll state");
        let forced = self.poll_force_chan;
        let outcome = self.call_function(func_index, vec![state.clone()], span);
        if forced {
            self.poll_force_chan = false;
        }
        let outcome = outcome?;
        if matches!(outcome, Value::Int(1)) {
            let result = match &state {
                Value::Struct { fields, .. } => fields.borrow()[info.result_field].clone(),
                _ => Value::Unit,
            };
            Ok(PollStep::Done(result))
        } else {
            Ok(PollStep::Suspended)
        }
    }

    /// Run a poll-transformed task to completion, driving other
    /// tasks and the virtual clock while it is Pending.
    fn run_task_poll2(&mut self, task_id: usize, span: Span) -> Result<Value, Panic> {
        loop {
            self.task_depth += 1;
            let step = self.poll_step2(task_id, span);
            self.task_depth -= 1;
            match step? {
                PollStep::Done(result) => {
                    let closure = self.tasks[task_id].closure.clone();
                    let env_drop = self.tasks[task_id].env_drop;
                    self.finish_task(task_id, &closure, env_drop, result.clone(), span)?;
                    return Ok(result);
                }
                PollStep::Suspended => {
                    if self.step_pending_once(Some(task_id), span)? {
                        continue;
                    }
                    match self.min_deadline_all() {
                        Some(deadline) if deadline > self.now_ms => {
                            self.now_ms = deadline;
                        }
                        _ => {
                            if !self.poll_force_chan {
                                self.poll_force_chan = true;
                            } else {
                                self.tick(span)?;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Nearest wake deadline among PC-suspended sleepers and
    /// poll-transformed tasks' state deadlines.
    fn min_deadline_all(&self) -> Option<u64> {
        let mut best = self.min_sleep_deadline();
        for task in &self.tasks {
            if task.done {
                continue;
            }
            let Value::Closure { func, .. } = &task.closure else {
                continue;
            };
            let Some(info) = self.program.poll_infos.get(func) else {
                continue;
            };
            let Some(Value::Struct { fields, .. }) = &task.poll else {
                continue;
            };
            if let Value::Int(bits) = fields.borrow()[info.deadline_field] {
                let d = bits as u64;
                if d > 0 {
                    best = Some(best.map_or(d, |b: u64| b.min(d)));
                }
            }
        }
        best
    }

    fn min_sleep_deadline(&self) -> Option<u64> {
        self.tasks
            .iter()
            .filter(|t| !t.done)
            .filter_map(|t| t.suspended.as_ref())
            .filter_map(|f| match f.wake {
                Wake::Sleep(d) => Some(d),
                _ => None,
            })
            .min()
    }

    /// Run one cooperative task to completion (its closure).
    fn run_task(&mut self, task_id: usize, span: Span) -> Result<Value, Panic> {
        if self.tasks[task_id].done {
            return Ok(self.tasks[task_id].result.clone());
        }
        if self.tasks[task_id].poll.is_some() {
            return self.run_task_poll2(task_id, span);
        }
        if self.async_func_of(task_id).is_some() {
            return self.run_task_poll(task_id, span);
        }
        let closure = self.tasks[task_id].closure.clone();
        let env_drop = self.tasks[task_id].env_drop;
        self.task_depth += 1;
        let result = match &closure {
            Value::Closure { func, .. } => self.call_function(*func, vec![closure.clone()], span),
            _ => Ok(Value::Unit),
        };
        self.task_depth -= 1;
        let result = result?;
        self.finish_task(task_id, &closure, env_drop, result.clone(), span)?;
        Ok(result)
    }

    /// Run every pending task, in spawn order. Re-entrant calls (from
    /// inside a task) return immediately; the outer loop continues.
    /// Async tasks poll segment-by-segment; when nothing can run,
    /// the virtual clock advances to the nearest sleep deadline.
    /// Deterministic batches: up to `workers` pending tasks are
    /// considered together, but they still run in spawn order, so
    /// the trace cannot depend on the worker count.
    fn run_pending(&mut self, span: Span) -> Result<(), Panic> {
        if self.task_depth > 0 {
            return Ok(());
        }
        for _ in 0..1000 {
            if self.tasks.iter().all(|t| t.done) {
                return Ok(());
            }
            self.tick(span)?;
            if self.step_pending_once(None, span)? {
                continue;
            }
            match self.min_deadline_all() {
                Some(deadline) if deadline > self.now_ms => {
                    self.now_ms = deadline;
                }
                _ => {
                    if !self.poll_force_chan {
                        self.poll_force_chan = true;
                    } else {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    fn spawn_task(&mut self, closure: Value, env_drop: bool) -> usize {
        // Poll-transformed async clones run as state machines:
        // build the heap state (captures in, defaults elsewhere).
        let poll = match &closure {
            Value::Closure { func, captures, .. } => {
                self.program.poll_infos.get(func).map(|info| {
                    let def = self.program.adt(info.state_adt).expect("poll state adt");
                    let mut fields: Vec<Value> = def
                        .fields
                        .iter()
                        .map(|f| default_value(&self.program, &f.ty, 0))
                        .collect();
                    for (i, cap) in captures.iter().enumerate().take(info.captures) {
                        if let Some(slot) = fields.get_mut(i) {
                            *slot = cap.clone();
                        }
                    }
                    Value::Struct {
                        adt: info.state_adt,
                        fields: std::rc::Rc::new(std::cell::RefCell::new(fields)),
                    }
                })
            }
            _ => None,
        };
        self.tasks.push(TaskState {
            closure,
            done: false,
            result: Value::Unit,
            env_drop,
            suspended: None,
            poll,
        });
        self.tasks.len() - 1
    }

    fn eval_rvalue(
        &mut self,
        func: &zyl_mir::Function,
        locals: &mut [Value],
        rvalue: &Rvalue,
        span: Span,
    ) -> Result<Value, Panic> {
        Ok(match rvalue {
            Rvalue::Use(id) => locals[id.0 as usize].clone(),
            Rvalue::Const(constant) => const_value(constant),
            Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked,
                ty,
            } => {
                let l = locals[lhs.0 as usize].clone();
                let r = locals[rhs.0 as usize].clone();
                self.eval_binary(func, *op, &l, &r, lhs, *checked, ty, span)?
            }
            Rvalue::Unary { op, operand, ty } => {
                let value = locals[operand.0 as usize].clone();
                self.eval_unary(*op, &value, ty, span)?
            }
            Rvalue::Cast { operand, ty } => {
                let value = locals[operand.0 as usize].clone();
                let from_ty = func.local_ty(*operand);
                cast_value(&value, &from_ty, ty, span)?
            }
            Rvalue::Ref { place, mutable } => {
                // Reborrow through an existing reference aliases the
                // same cell (e.g. `&mut` params forwarded onward).
                if let Place::Deref(base) = place
                    && let Place::Local(id) = &**base
                    && let Value::Ref(cell) = &locals[id.0 as usize]
                {
                    return Ok(Value::Ref(cell.clone()));
                }
                // `string` locals become their borrow cell so writes
                // through `&mut string` params reach the caller (other
                // aggregates already share storage via `Rc` fields).
                // Immutable borrows must *not* rewrite the local: the
                // value would stay a `Ref` after the borrow ends, and a
                // later move/compare would see pointer identity instead
                // of the string (`let c = a; c == d` diverged from
                // native).
                if *mutable
                    && let Place::Local(id) = place
                    && matches!(locals[id.0 as usize], Value::Str(_))
                {
                    let cell = Rc::new(RefCell::new(locals[id.0 as usize].clone()));
                    locals[id.0 as usize] = Value::Ref(cell.clone());
                    return Ok(Value::Ref(cell));
                }
                // Mutable borrows of scalar locals alias the slot:
                // wrap the local in place so `*p = v` in the callee
                // reaches the caller (immutable borrows snapshot).
                if let Place::Local(id) = place
                    && *mutable
                    && !matches!(locals[id.0 as usize], Value::Ref(_))
                {
                    let cell = Rc::new(RefCell::new(locals[id.0 as usize].clone()));
                    locals[id.0 as usize] = Value::Ref(cell.clone());
                    return Ok(Value::Ref(cell));
                }
                let value = self.get_place(func, locals, place, span)?;
                // Borrowing a slot that already holds a reference
                // (wrapped by an earlier `&mut`) aliases that cell.
                if let Value::Ref(cell) = &value {
                    return Ok(Value::Ref(cell.clone()));
                }
                // Borrows of a field/index place of a shared aggregate
                // alias the slot: snapshot the element into a cell and
                // mirror writes back into the container (`&mut self.a`
                // inside `index_mut`, and assignment through an
                // `Index`-returned `&int`, must reach the caller's
                // struct like native). Mutability is not gated on:
                // the assignment path writes through whatever reference
                // `index` returned, exactly as native writes through
                // the returned address.
                if let Some((container, slot)) = self.ref_slot_target(func, locals, place, span)? {
                    let current = container.borrow().get(slot).cloned();
                    match current {
                        Some(current) => {
                            let cell = Rc::new(RefCell::new(current));
                            self.register_slot(&cell, container, slot);
                            return Ok(Value::Ref(cell));
                        }
                        None => {
                            return Err(Panic {
                                message: format!(
                                    "index out of bounds: index {slot}, length {}",
                                    container.borrow().len()
                                ),
                                span,
                            });
                        }
                    }
                }
                Value::Ref(Rc::new(RefCell::new(value)))
            }
            Rvalue::Deref(place) => match self.get_place(func, locals, place, span)? {
                Value::Ref(cell) => cell.borrow().clone(),
                other => other,
            },
            Rvalue::Field { place, index } => {
                let value = self.get_place(func, locals, place, span)?;
                field_value(&value, *index, span)?
            }
            Rvalue::Index { place, index } => {
                let base = self.get_place(func, locals, place, span)?;
                let at = locals[index.0 as usize].clone();
                index_value(&base, &at, span)?
            }
            Rvalue::MakeSlice { place, .. } => {
                let value = self.get_place(func, locals, place, span)?;
                match value {
                    Value::Array(data) => {
                        let len = data.borrow().len();
                        Value::Slice {
                            data,
                            start: 0,
                            len,
                        }
                    }
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Array(data) => {
                            let data = data.clone();
                            let len = data.borrow().len();
                            Value::Slice {
                                data,
                                start: 0,
                                len,
                            }
                        }
                        _ => Value::Unit,
                    },
                    _ => Value::Unit,
                }
            }
            Rvalue::Len(place) => {
                let value = self.get_place(func, locals, place, span)?;
                let value = match &value {
                    Value::Ref(cell) => cell.borrow().clone(),
                    other => other.clone(),
                };
                match value.len() {
                    Some(len) => Value::Int(len as u128),
                    None => {
                        return Err(Panic {
                            message: format!("value of kind `{}` has no length", value.kind_name()),
                            span,
                        });
                    }
                }
            }
            Rvalue::EnumTag(value) => match &locals[value.0 as usize] {
                Value::Enum { variant, .. } => Value::Int(*variant as u128),
                _ => Value::Int(0),
            },
            Rvalue::EnumPayload { value, index, .. } => match &locals[value.0 as usize] {
                Value::Enum { fields, .. } => {
                    fields.borrow().get(*index).cloned().unwrap_or(Value::Unit)
                }
                _ => Value::Unit,
            },
            Rvalue::Call { callee, args, ty } => {
                let arg_values: Vec<Value> = args
                    .iter()
                    .map(|arg| locals[arg.0 as usize].clone())
                    .collect();
                let result = self.eval_call(func, locals, callee, &arg_values, args, ty, span);
                // By-value ADT and non-Copy tuple arguments are moved into
                // the callee (whose frame owns their drops), on success and
                // on panic alike. (Other types are left alone: intrinsic
                // receivers such as strings are passed as place values, not
                // moves.)
                for arg in args {
                    let arg_ty = func.local_ty(*arg);
                    if matches!(arg_ty, MirTy::Adt { .. })
                        || (matches!(arg_ty, MirTy::Tuple(_))
                            && !Self::mir_is_copy(&arg_ty))
                    {
                        locals[arg.0 as usize] = Value::Unit;
                        if let Some(inits) = self.frame_inits.last_mut() {
                            inits.remove(arg);
                        }
                    }
                }
                result?
            }
            Rvalue::ArenaNew => Value::Arena(Rc::new(RefCell::new(Vec::new()))),
            Rvalue::ClosureCap { obj, index, .. } => match &locals[obj.0 as usize] {
                Value::Closure { captures, .. } => {
                    captures.get(index - 1).cloned().unwrap_or(Value::Unit)
                }
                other => other.clone(),
            },
            Rvalue::MakeClosure {
                func: slot,
                captures,
            } => Value::Closure {
                func: *slot,
                captures: captures
                    .iter()
                    .map(|cap| locals[cap.0 as usize].clone())
                    .collect(),
                capture_tys: captures.iter().map(|cap| func.local_ty(*cap)).collect(),
            },
            Rvalue::ToString { value } => {
                let ty = func.local_ty(*value);
                let derefed = ty.deref_ref().clone();
                let raw = locals[value.0 as usize].clone();
                let inner = match &raw {
                    Value::Ref(cell) => cell.borrow().clone(),
                    other => other.clone(),
                };
                let text = match &derefed {
                    MirTy::Bool => match &inner {
                        Value::Bool(b) => b.to_string(),
                        _ => "false".to_string(),
                    },
                    MirTy::Float | MirTy::F32 => match &inner {
                        Value::Float(f) => format!("{f}"),
                        _ => "0".to_string(),
                    },
                    MirTy::Char => match &inner {
                        Value::Char(c) => c.to_string(),
                        _ => String::new(),
                    },
                    MirTy::String | MirTy::Str => match &inner {
                        Value::Str(s) => s.clone(),
                        _ => String::new(),
                    },
                    ty if ty.is_signed() => {
                        sign_extend(int_bits(&inner), ty.bits().max(1)).to_string()
                    }
                    _ => int_bits(&inner).to_string(),
                };
                Value::Str(text)
            }
            Rvalue::SizeOf { ty } => Value::Int(zyl_mir::layout_of(&self.program, ty).0 as u128),
            Rvalue::AlignOf { ty } => Value::Int(zyl_mir::layout_of(&self.program, ty).1 as u128),
            Rvalue::StrAsStr { string } => match &self.get_place(func, locals, string, span)? {
                Value::Str(s) => Value::Str(s.clone()),
                Value::Ref(cell) => match &*cell.borrow() {
                    Value::Str(s) => Value::Str(s.clone()),
                    other => other.clone(),
                },
                other => other.clone(),
            },
            Rvalue::EnvArgs => Value::Array(Rc::new(RefCell::new(
                self.program_args
                    .iter()
                    .map(|arg| Value::Str(arg.clone()))
                    .collect(),
            ))),
            Rvalue::EnvVar { name } => {
                let option_id = self.adt_id_named("Option");
                let name_text = match &locals[name.0 as usize] {
                    Value::Str(text) => text.clone(),
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Str(text) => text.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                match self.program_env.get(&name_text) {
                    Some(value) => Value::Enum {
                        adt: option_id,
                        variant: 0,
                        fields: Rc::new(RefCell::new(vec![Value::Str(value.clone())])),
                    },
                    None => Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    },
                }
            }
            Rvalue::StrFromBytes { src } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let bytes: Vec<u8> = match &locals[src.0 as usize] {
                    Value::Slice { data, start, len } => data.borrow()[*start..*start + *len]
                        .iter()
                        .map(|v| match v {
                            Value::Int(b) => *b as u8,
                            _ => 0,
                        })
                        .collect(),
                    Value::Array(data) => data
                        .borrow()
                        .iter()
                        .map(|v| match v {
                            Value::Int(b) => *b as u8,
                            _ => 0,
                        })
                        .collect(),
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Slice { data, start, len } => data.borrow()[*start..*start + *len]
                            .iter()
                            .map(|v| match v {
                                Value::Int(b) => *b as u8,
                                _ => 0,
                            })
                            .collect(),
                        Value::Array(data) => data
                            .borrow()
                            .iter()
                            .map(|v| match v {
                                Value::Int(b) => *b as u8,
                                _ => 0,
                            })
                            .collect(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                match String::from_utf8(bytes) {
                    Ok(text) => Value::Enum {
                        adt: option_id,
                        variant: 0,
                        fields: Rc::new(RefCell::new(vec![Value::Str(text)])),
                    },
                    Err(_) => Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    },
                }
            }
            Rvalue::VecMap { vec, closure } => {
                let elems = match self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => data.borrow().clone(),
                    _ => Vec::new(),
                };
                let obj = locals[closure.0 as usize].clone();
                let func_id = match &obj {
                    Value::Closure { func, .. } => *func,
                    _ => usize::MAX,
                };
                let mut out = Vec::new();
                for elem in elems {
                    out.push(self.call_function(func_id, vec![obj.clone(), elem], span)?);
                }
                Value::Array(Rc::new(RefCell::new(out)))
            }
            Rvalue::VecFilter { vec, closure } => {
                let elems = match self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => data.borrow().clone(),
                    _ => Vec::new(),
                };
                let obj = locals[closure.0 as usize].clone();
                let func_id = match &obj {
                    Value::Closure { func, .. } => *func,
                    _ => usize::MAX,
                };
                let mut out = Vec::new();
                for elem in elems {
                    let keep =
                        self.call_function(func_id, vec![obj.clone(), elem.clone()], span)?;
                    if matches!(keep, Value::Bool(true)) {
                        out.push(elem);
                    }
                }
                Value::Array(Rc::new(RefCell::new(out)))
            }
            Rvalue::VecFold { vec, closure, init } => {
                let elems = match self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => data.borrow().clone(),
                    _ => Vec::new(),
                };
                let obj = locals[closure.0 as usize].clone();
                let func_id = match &obj {
                    Value::Closure { func, .. } => *func,
                    _ => usize::MAX,
                };
                let mut acc = locals[init.0 as usize].clone();
                for elem in elems {
                    acc = self.call_function(func_id, vec![obj.clone(), acc, elem], span)?;
                }
                acc
            }
            Rvalue::VecSortBy { vec, closure } => {
                let target = self.get_place(func, locals, vec, span)?;
                if let Some(data) = array_entries(&target) {
                    let obj = locals[closure.0 as usize].clone();
                    let func_id = match &obj {
                        Value::Closure { func, .. } => *func,
                        _ => usize::MAX,
                    };
                    let mut elems = data.borrow().clone();
                    let mut elem_cmp = |a: &Value, b: &Value| -> Result<i128, Panic> {
                        let args = vec![
                            obj.clone(),
                            Value::Ref(Rc::new(RefCell::new(a.clone()))),
                            Value::Ref(Rc::new(RefCell::new(b.clone()))),
                        ];
                        match self.call_function(func_id, args, span)? {
                            Value::Int(bits) => Ok(sign_extend(bits, 64)),
                            _ => Ok(0),
                        }
                    };
                    merge_sort_values(&mut elems, &mut elem_cmp)?;
                    *data.borrow_mut() = elems;
                }
                Value::Unit
            }
            Rvalue::VecSort { vec, cmp_fn } => {
                let target = self.get_place(func, locals, vec, span)?;
                if let Some(data) = array_entries(&target) {
                    let mut elems = data.borrow().clone();
                    let mut elem_cmp = |a: &Value, b: &Value| -> Result<i128, Panic> {
                        match cmp_fn {
                            Some(slot) => {
                                let args = vec![
                                    Value::Ref(Rc::new(RefCell::new(a.clone()))),
                                    Value::Ref(Rc::new(RefCell::new(b.clone()))),
                                ];
                                match self.call_function(*slot, args, span)? {
                                    Value::Int(bits) => Ok(sign_extend(bits, 64)),
                                    _ => Ok(0),
                                }
                            }
                            None => Ok(scalar_cmp(a, b)),
                        }
                    };
                    merge_sort_values(&mut elems, &mut elem_cmp)?;
                    *data.borrow_mut() = elems;
                }
                Value::Unit
            }
            Rvalue::VecSlice { vec } => match &self.get_place(func, locals, vec, span)? {
                Value::Array(data) => Value::Slice {
                    len: data.borrow().len(),
                    data: data.clone(),
                    start: 0,
                },
                other => other.clone(),
            },
            Rvalue::StrPushChar { string, ch } => {
                let mut text = deref_str_value(&self.get_place(func, locals, string, span)?);
                if let Value::Char(c) = locals[ch.0 as usize] {
                    text.push(c);
                }
                let out = Value::Str(text);
                match string {
                    Place::Local(id) if matches!(locals[id.0 as usize], Value::Ref(_)) => {
                        if let Value::Ref(cell) = &locals[id.0 as usize] {
                            *cell.borrow_mut() = out.clone();
                        }
                    }
                    _ => self.set_place(func, locals, string, out.clone(), span)?,
                }
                out
            }
            Rvalue::StrPushStr { string, src } => {
                let mut text = deref_str_value(&self.get_place(func, locals, string, span)?);
                match &locals[src.0 as usize] {
                    Value::Str(s) => text.push_str(s),
                    Value::Ref(cell) => {
                        if let Value::Str(s) = &*cell.borrow() {
                            text.push_str(s);
                        }
                    }
                    _ => {}
                }
                let out = Value::Str(text);
                match string {
                    Place::Local(id) if matches!(locals[id.0 as usize], Value::Ref(_)) => {
                        if let Value::Ref(cell) = &locals[id.0 as usize] {
                            *cell.borrow_mut() = out.clone();
                        }
                    }
                    _ => self.set_place(func, locals, string, out.clone(), span)?,
                }
                out
            }
            Rvalue::StrChars { string } => {
                let s = deref_str_value(&self.get_place(func, locals, string, span)?);
                Value::Array(Rc::new(RefCell::new(s.chars().map(Value::Char).collect())))
            }
            Rvalue::StrBytes { string } => {
                let s = deref_str_value(&self.get_place(func, locals, string, span)?);
                Value::Slice {
                    data: Rc::new(RefCell::new(
                        s.bytes().map(|b| Value::Int(b as u128)).collect(),
                    )),
                    start: 0,
                    len: s.len(),
                }
            }
            Rvalue::StrSplit { string, sep } => {
                let text = deref_str_value(&self.get_place(func, locals, string, span)?);
                let needle = match &locals[sep.0 as usize] {
                    Value::Str(s) => s.clone(),
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Str(s) => s.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                let pieces: Vec<Value> = if needle.is_empty() {
                    vec![Value::Str(text)]
                } else {
                    text.split(&needle)
                        .map(|p| Value::Str(p.to_string()))
                        .collect()
                };
                Value::Array(Rc::new(RefCell::new(pieces)))
            }
            Rvalue::StrTrim { string } => {
                let s = deref_str_value(&self.get_place(func, locals, string, span)?);
                Value::Str(
                    s.trim_matches(|c: char| c.is_ascii_whitespace())
                        .to_string(),
                )
            }
            Rvalue::StrFind { string, needle } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let text = deref_str_value(&self.get_place(func, locals, string, span)?);
                let needle = match &locals[needle.0 as usize] {
                    Value::Str(s) => s.clone(),
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Str(s) => s.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                match text.find(&needle) {
                    Some(index) => Value::Enum {
                        adt: option_id,
                        variant: 0,
                        fields: Rc::new(RefCell::new(vec![Value::Int(index as u128)])),
                    },
                    None => Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    },
                }
            }
            Rvalue::StrReplace { string, from, to } => {
                fn arg_str(v: &Value) -> String {
                    match v {
                        Value::Str(s) => s.clone(),
                        Value::Ref(cell) => match &*cell.borrow() {
                            Value::Str(s) => s.clone(),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    }
                }
                let text = arg_str(&self.get_place(func, locals, string, span)?);
                let from_s = arg_str(&locals[from.0 as usize]);
                let to_s = arg_str(&locals[to.0 as usize]);
                if from_s.is_empty() {
                    Value::Str(text)
                } else {
                    Value::Str(text.replace(&from_s, &to_s))
                }
            }
            Rvalue::MapNew { .. } => Value::Array(Rc::new(RefCell::new(Vec::new()))),
            Rvalue::MapInsert { map, key, value } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let key_v = locals[key.0 as usize].clone();
                let value_v = locals[value.0 as usize].clone();
                match array_entries(&self.get_place(func, locals, map, span)?) {
                    Some(entries) => {
                        let mut borrowed = entries.borrow_mut();
                        for entry in borrowed.iter_mut() {
                            if let Value::Tuple(pair) = entry
                                && key_eq(&pair.borrow()[0], &key_v)
                            {
                                let old = pair.borrow()[1].clone();
                                pair.borrow_mut()[1] = value_v;
                                return Ok(Value::Enum {
                                    adt: option_id,
                                    variant: 0,
                                    fields: Rc::new(RefCell::new(vec![old])),
                                });
                            }
                        }
                        borrowed.push(Value::Tuple(Rc::new(RefCell::new(vec![key_v, value_v]))));
                        Value::Enum {
                            adt: option_id,
                            variant: 1,
                            fields: Rc::new(RefCell::new(Vec::new())),
                        }
                    }
                    None => Value::Unit,
                }
            }
            Rvalue::MapGet { map, key } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let key_v = &locals[key.0 as usize];
                match array_entries(&self.get_place(func, locals, map, span)?) {
                    Some(entries) => {
                        for entry in entries.borrow().iter() {
                            if let Value::Tuple(pair) = entry
                                && key_eq(&pair.borrow()[0], key_v)
                            {
                                return Ok(Value::Enum {
                                    adt: option_id,
                                    variant: 0,
                                    fields: Rc::new(RefCell::new(vec![Value::Ref(Rc::new(
                                        RefCell::new(pair.borrow()[1].clone()),
                                    ))])),
                                });
                            }
                        }
                        Value::Enum {
                            adt: option_id,
                            variant: 1,
                            fields: Rc::new(RefCell::new(Vec::new())),
                        }
                    }
                    None => Value::Unit,
                }
            }
            Rvalue::MapRemove { map, key } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let key_v = locals[key.0 as usize].clone();
                match array_entries(&self.get_place(func, locals, map, span)?) {
                    Some(entries) => {
                        let found = entries
                            .borrow()
                            .iter()
                            .position(|entry| {
                                matches!(entry, Value::Tuple(pair) if key_eq(&pair.borrow()[0], &key_v))
                            });
                        match found {
                            Some(index) => {
                                let removed = entries.borrow_mut().remove(index);
                                let old = match removed {
                                    Value::Tuple(pair) => pair.borrow()[1].clone(),
                                    other => other,
                                };
                                Value::Enum {
                                    adt: option_id,
                                    variant: 0,
                                    fields: Rc::new(RefCell::new(vec![old])),
                                }
                            }
                            None => Value::Enum {
                                adt: option_id,
                                variant: 1,
                                fields: Rc::new(RefCell::new(Vec::new())),
                            },
                        }
                    }
                    None => Value::Unit,
                }
            }
            Rvalue::SyncNew { value } => {
                let id = self.fresh_id();
                let data = Rc::new(RefCell::new(locals[value.0 as usize].clone()));
                self.mutexes.insert(
                    id,
                    MutexState {
                        writer: false,
                        readers: 0,
                        data: data.clone(),
                    },
                );
                Value::Struct {
                    adt: self.adt_id_named("Mutex"),
                    fields: Rc::new(RefCell::new(vec![
                        Value::Int(id as i128 as u128),
                        Value::Ref(data),
                    ])),
                }
            }
            Rvalue::SyncLock { place, write } => {
                let base = self.get_place(func, locals, place, span)?;
                let id = Self::handle_id_of(self.place_field(func, locals, place, 0, span)?);
                let name = match &base {
                    Value::Struct { adt, .. } => self
                        .program
                        .adts
                        .iter()
                        .find(|def| def.id == *adt)
                        .map(|def| def.name.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                let contested = {
                    let state = self.mutexes.entry(id).or_insert_with(|| MutexState {
                        writer: false,
                        readers: 0,
                        data: Rc::new(RefCell::new(Value::Unit)),
                    });
                    if *write {
                        state.writer || state.readers > 0
                    } else {
                        state.writer
                    }
                };
                if contested {
                    self.run_pending(span)?;
                }
                let data = {
                    let state = self.mutexes.get(&id).expect("mutex state");
                    if *write && (state.writer || state.readers > 0) {
                        return Err(Panic {
                            message: "deadlock: mutex is held (interpreter)".to_string(),
                            span,
                        });
                    }
                    if !*write && state.writer {
                        return Err(Panic {
                            message: "deadlock: mutex is held (interpreter)".to_string(),
                            span,
                        });
                    }
                    state.data.clone()
                };
                {
                    let state = self.mutexes.get_mut(&id).expect("mutex state");
                    if *write {
                        state.writer = true;
                    } else {
                        state.readers += 1;
                    }
                }
                let guard_name = if name == "RwLock" {
                    if *write {
                        "RwWriteGuard"
                    } else {
                        "RwReadGuard"
                    }
                } else {
                    "MutexGuard"
                };
                self.struct_named(
                    guard_name,
                    vec![
                        Value::Int(id as i128 as u128),
                        Value::Ref(data),
                        Value::Bool(true),
                    ],
                )
            }
            Rvalue::GuardData { place } => self.place_field(func, locals, place, 1, span)?,
            Rvalue::GuardUnlock { place, write } => {
                let id = Self::handle_id_of(self.place_field(func, locals, place, 0, span)?);
                let active = matches!(
                    self.place_field(func, locals, place, 2, span)?,
                    Value::Bool(true)
                );
                if active {
                    if let Some(state) = self.mutexes.get_mut(&id) {
                        if *write {
                            state.writer = false;
                        } else if state.readers > 0 {
                            state.readers -= 1;
                        } else {
                            state.writer = false;
                        }
                    }
                    let active_place = Place::Field(Box::new(place.clone()), 2);
                    self.set_place(func, locals, &active_place, Value::Bool(false), span)?;
                }
                Value::Unit
            }
            Rvalue::AtomicNew { value } => {
                let cell = Rc::new(RefCell::new(locals[value.0 as usize].clone()));
                Value::Struct {
                    adt: self.adt_id_named("AtomicInt"),
                    fields: Rc::new(RefCell::new(vec![Value::Ref(cell)])),
                }
            }
            Rvalue::AtomicLoad { place, .. } => {
                let raw = self.place_field(func, locals, place, 0, span)?;
                match &raw {
                    Value::Ref(cell) => cell.borrow().clone(),
                    other => other.clone(),
                }
            }
            Rvalue::AtomicStore { place, value, .. } => {
                let raw = self.place_field(func, locals, place, 0, span)?;
                if let Value::Ref(cell) = &raw {
                    *cell.borrow_mut() = locals[value.0 as usize].clone();
                }
                Value::Unit
            }
            Rvalue::AtomicFetchAdd { place, value, .. } => {
                let raw = self.place_field(func, locals, place, 0, span)?;
                let addend = match &locals[value.0 as usize] {
                    Value::Int(bits) => sign_extend(*bits, 64),
                    _ => 0,
                };
                match &raw {
                    Value::Ref(cell) => {
                        let old = match &*cell.borrow() {
                            Value::Int(bits) => sign_extend(*bits, 64),
                            _ => 0,
                        };
                        *cell.borrow_mut() = Value::Int(old.wrapping_add(addend) as u128);
                        Value::Int(old as u128)
                    }
                    other => other.clone(),
                }
            }
            Rvalue::AtomicCompareExchange {
                place,
                expected,
                value,
                ..
            } => {
                let raw = self.place_field(func, locals, place, 0, span)?;
                let expected_v = locals[expected.0 as usize].clone();
                let new_v = locals[value.0 as usize].clone();
                match &raw {
                    Value::Ref(cell) => {
                        let old = cell.borrow().clone();
                        let swapped = key_eq(&old, &expected_v);
                        if swapped {
                            *cell.borrow_mut() = new_v;
                        }
                        Value::Tuple(Rc::new(RefCell::new(vec![old, Value::Bool(swapped)])))
                    }
                    other => Value::Tuple(Rc::new(RefCell::new(vec![
                        other.clone(),
                        Value::Bool(false),
                    ]))),
                }
            }
            Rvalue::ChanNew { capacity, .. } => {
                let id = self.fresh_id();
                let cap = match &locals[capacity.0 as usize] {
                    Value::Int(bits) => sign_extend(*bits, 64).max(1) as usize,
                    _ => 1,
                };
                self.channels.insert(
                    id,
                    ChanState {
                        queue: VecDeque::new(),
                        capacity: cap,
                        closed: false,
                        refs: 2,
                    },
                );
                let sender = self.struct_named("Sender", vec![Value::Int(id as i128 as u128)]);
                let receiver = self.struct_named("Receiver", vec![Value::Int(id as i128 as u128)]);
                Value::Tuple(Rc::new(RefCell::new(vec![sender, receiver])))
            }
            Rvalue::ChanSend { sender, value } => {
                let result_id = self.adt_id_named("Result");
                let id = Self::handle_id_of(self.place_field(func, locals, sender, 0, span)?);
                if self
                    .channels
                    .get(&id)
                    .is_some_and(|state| state.closed || state.queue.len() >= state.capacity)
                {
                    self.run_pending(span)?;
                }
                let sent_value = locals[value.0 as usize].clone();
                match self.channels.get_mut(&id) {
                    Some(state) if !state.closed && state.queue.len() < state.capacity => {
                        state.queue.push_back(sent_value);
                        Value::Enum {
                            adt: result_id,
                            variant: 0,
                            fields: Rc::new(RefCell::new(Vec::new())),
                        }
                    }
                    _ => Value::Enum {
                        adt: result_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(vec![sent_value])),
                    },
                }
            }
            Rvalue::ChanRecv { receiver } => {
                let option_id = self.adt_id_named("Option");
                let id = Self::handle_id_of(self.place_field(func, locals, receiver, 0, span)?);
                if self
                    .channels
                    .get(&id)
                    .is_some_and(|state| state.queue.is_empty() && !state.closed)
                {
                    self.run_pending(span)?;
                }
                match self
                    .channels
                    .get_mut(&id)
                    .and_then(|state| state.queue.pop_front())
                {
                    Some(value) => Value::Enum {
                        adt: option_id,
                        variant: 0,
                        fields: Rc::new(RefCell::new(vec![value])),
                    },
                    None => Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    },
                }
            }
            Rvalue::ChanClose { place } => {
                let id = Self::handle_id_of(self.place_field(func, locals, place, 0, span)?);
                if let Some(state) = self.channels.get_mut(&id) {
                    state.closed = true;
                }
                Value::Unit
            }
            Rvalue::ThreadSpawn { closure, env_drop } => {
                let task_id = self.spawn_task(locals[closure.0 as usize].clone(), *env_drop);
                self.struct_named("JoinHandle", vec![Value::Int(task_id as i128 as u128)])
            }
            Rvalue::ThreadJoin { handle } => {
                let raw = self.place_field(func, locals, handle, 0, span)?;
                let task_id = Self::handle_id_of(raw) as usize;
                if task_id < self.tasks.len() {
                    self.run_task(task_id, span)?
                } else {
                    Value::Unit
                }
            }
            Rvalue::NurseryNew { .. } => Value::Struct {
                adt: self.adt_id_named("Nursery"),
                fields: Rc::new(RefCell::new(vec![
                    Value::Array(Rc::new(RefCell::new(Vec::new()))),
                    Value::Ref(Rc::new(RefCell::new(Value::Int(0)))),
                ])),
            },
            // Virtual time: sleeping changes no observable state, so
            // the interpreter does not actually wait (native/JIT call
            // `zyl_sleep_ms`). Programs must not depend on elapsed
            // wall time — there is no clock read to depend on.
            Rvalue::SleepMs { .. } => Value::Unit,
            Rvalue::TryJoin { handle } => {
                let raw = self.place_field(func, locals, handle, 0, span)?;
                let inner = Self::handle_id_of(raw);
                Value::Bool(inner < 0 || self.tasks.get(inner as usize).is_none_or(|t| t.done))
            }
            Rvalue::TryRecv { receiver } => {
                let raw = self.place_field(func, locals, receiver, 0, span)?;
                let id = Self::handle_id_of(raw);
                Value::Bool(self.poll_force_chan || self.chan_ready(id))
            }
            Rvalue::NowMs => Value::Int(self.now_ms as u128),
            Rvalue::NurserySpawn {
                nursery,
                closure,
                env_drop,
            } => {
                let task_id = self.spawn_task(locals[closure.0 as usize].clone(), *env_drop);
                let handle =
                    self.struct_named("JoinHandle", vec![Value::Int(task_id as i128 as u128)]);
                let handles = self.place_field(func, locals, nursery, 0, span)?;
                if let Value::Array(items) = handles {
                    items.borrow_mut().push(handle);
                }
                Value::Unit
            }
            Rvalue::NurseryJoinAll { nursery } => {
                let handles = self.place_field(func, locals, nursery, 0, span)?;
                let ids: Vec<usize> = match &handles {
                    Value::Array(items) => items
                        .borrow()
                        .iter()
                        .map(|handle| match handle {
                            Value::Struct { fields, .. } => {
                                Self::handle_id_of(fields.borrow()[0].clone())
                            }
                            _ => 0,
                        })
                        .map(|id| id.max(0) as usize)
                        .collect(),
                    _ => Vec::new(),
                };
                let mut results = Vec::new();
                for id in ids {
                    if id < self.tasks.len() {
                        results.push(self.run_task(id, span)?);
                    } else {
                        results.push(Value::Unit);
                    }
                }
                if let Value::Array(items) = &handles {
                    items.borrow_mut().clear();
                }
                Value::Array(Rc::new(RefCell::new(results)))
            }
            Rvalue::NurseryCancel { nursery } => {
                if let Value::Ref(cell) = self.place_field(func, locals, nursery, 1, span)? {
                    *cell.borrow_mut() = Value::Int(1);
                }
                let handles = self.place_field(func, locals, nursery, 0, span)?;
                let ids: Vec<usize> = match &handles {
                    Value::Array(items) => items
                        .borrow()
                        .iter()
                        .map(|handle| match handle {
                            Value::Struct { fields, .. } => {
                                Self::handle_id_of(fields.borrow()[0].clone())
                            }
                            _ => 0,
                        })
                        .map(|id| id.max(0) as usize)
                        .collect(),
                    _ => Vec::new(),
                };
                for id in ids {
                    if id < self.tasks.len() {
                        let _ = self.run_task(id, span)?;
                    }
                }
                if let Value::Array(items) = &handles {
                    items.borrow_mut().clear();
                }
                Value::Unit
            }
            Rvalue::NurseryIsCancelled { nursery } => {
                match self.place_field(func, locals, nursery, 1, span)? {
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Int(bits) => Value::Bool(*bits != 0),
                        _ => Value::Bool(false),
                    },
                    _ => Value::Bool(false),
                }
            }
            Rvalue::RcNew { value } => {
                let id = self.fresh_id();
                let data = Rc::new(RefCell::new(locals[value.0 as usize].clone()));
                self.rcs.insert(
                    id,
                    RcState {
                        count: 1,
                        data: data.clone(),
                    },
                );
                Value::Struct {
                    adt: self.adt_id_named("Rc"),
                    fields: Rc::new(RefCell::new(vec![
                        Value::Int(id as i128 as u128),
                        Value::Ref(data),
                        Value::Bool(true),
                    ])),
                }
            }
            Rvalue::RcClone { place } => {
                let id = Self::handle_id_of(self.place_field(func, locals, place, 0, span)?);
                let data = self
                    .rcs
                    .get_mut(&id)
                    .map(|state| {
                        state.count += 1;
                        state.data.clone()
                    })
                    .unwrap_or_else(|| Rc::new(RefCell::new(Value::Unit)));
                Value::Struct {
                    adt: self.adt_id_named("Rc"),
                    fields: Rc::new(RefCell::new(vec![
                        Value::Int(id as i128 as u128),
                        Value::Ref(data),
                        Value::Bool(true),
                    ])),
                }
            }
            Rvalue::RcData { place } => self.place_field(func, locals, place, 1, span)?,
            Rvalue::RcRelease { place } => {
                let id = Self::handle_id_of(self.place_field(func, locals, place, 0, span)?);
                let active = matches!(
                    self.place_field(func, locals, place, 2, span)?,
                    Value::Bool(true)
                );
                if active {
                    let exhausted = match self.rcs.get_mut(&id) {
                        Some(state) => {
                            state.count -= 1;
                            state.count <= 0
                        }
                        None => false,
                    };
                    if exhausted {
                        self.rcs.remove(&id);
                    }
                    let active_place = Place::Field(Box::new(place.clone()), 2);
                    self.set_place(func, locals, &active_place, Value::Bool(false), span)?;
                }
                Value::Unit
            }
            Rvalue::VecNew { .. } => Value::Array(Rc::new(RefCell::new(Vec::new()))),
            // ArenaVec is represented exactly like Vec in the
            // interpreter (a shared buffer); the arena handle is not
            // observable here, and arena frees are unobservable too.
            Rvalue::ArenaVecNew { .. } => Value::Array(Rc::new(RefCell::new(Vec::new()))),
            Rvalue::VecPush { vec, value } | Rvalue::ArenaVecPush { vec, value } => {
                match &self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => {
                        data.borrow_mut().push(locals[value.0 as usize].clone());
                        Value::Array(data.clone())
                    }
                    _ => Value::Array(Rc::new(RefCell::new(Vec::new()))),
                }
            }
            Rvalue::VecPop { vec } | Rvalue::ArenaVecPop { vec } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                match &self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => {
                        let popped = data.borrow().last().cloned();
                        match popped {
                            Some(v) => Value::Enum {
                                adt: option_id,
                                variant: 0,
                                fields: Rc::new(RefCell::new(vec![v])),
                            },
                            None => Value::Enum {
                                adt: option_id,
                                variant: 1,
                                fields: Rc::new(RefCell::new(Vec::new())),
                            },
                        }
                    }
                    _ => Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    },
                }
            }
            Rvalue::VecGet { vec, index } | Rvalue::ArenaVecGet { vec, index } => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                let none = Value::Enum {
                    adt: option_id,
                    variant: 1,
                    fields: Rc::new(RefCell::new(Vec::new())),
                };
                let at = match &locals[index.0 as usize] {
                    Value::Int(bits) => *bits as usize,
                    _ => usize::MAX,
                };
                match &self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => {
                        let borrowed = data.borrow();
                        match borrowed.get(at) {
                            Some(elem) => Value::Enum {
                                adt: option_id,
                                variant: 0,
                                fields: Rc::new(RefCell::new(vec![Value::Ref(Rc::new(
                                    RefCell::new(elem.clone()),
                                ))])),
                            },
                            None => none,
                        }
                    }
                    _ => none,
                }
            }
            Rvalue::VecExtend { vec, src } => {
                let additions: Vec<Value> = match &locals[src.0 as usize] {
                    Value::Slice { data, start, len } => {
                        data.borrow()[*start..*start + *len].to_vec()
                    }
                    Value::Array(data) => data.borrow().clone(),
                    Value::Ref(cell) => match &*cell.borrow() {
                        Value::Slice { data, start, len } => {
                            data.borrow()[*start..*start + *len].to_vec()
                        }
                        Value::Array(data) => data.borrow().clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                match &self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => {
                        data.borrow_mut().extend(additions);
                        Value::Array(data.clone())
                    }
                    _ => Value::Array(Rc::new(RefCell::new(Vec::new()))),
                }
            }
            Rvalue::VecWithLen {
                vec,
                len,
                drop_removed,
            }
            | Rvalue::ArenaVecWithLen {
                vec,
                len,
                drop_removed,
            } => {
                // The interpreter's vector length is derived from the
                // shared buffer, so the write-back truncates it (the
                // matching `VecPop` only peeks). `clear` additionally
                // drops the removed tail, front to back.
                let new_len = match &locals[len.0 as usize] {
                    Value::Int(bits) => *bits as usize,
                    _ => 0,
                };
                match &self.get_place(func, locals, vec, span)? {
                    Value::Array(data) => {
                        if *drop_removed {
                            let removed: Vec<Value> = {
                                let borrowed = data.borrow();
                                if new_len < borrowed.len() {
                                    borrowed[new_len..].to_vec()
                                } else {
                                    Vec::new()
                                }
                            };
                            if !removed.is_empty() {
                                let place_ty = self.place_ty(func, vec);
                                let elem_ty = match place_ty.deref_ref() {
                                    MirTy::Adt { args, .. } => {
                                        args.first().cloned().unwrap_or(MirTy::Error)
                                    }
                                    _ => MirTy::Error,
                                };
                                for element in &removed {
                                    self.drop_value_typed(element, &elem_ty, span)?;
                                }
                            }
                        }
                        data.borrow_mut().truncate(new_len);
                        Value::Array(data.clone())
                    }
                    other => other.clone(),
                }
            }
            Rvalue::ArenaAlloc { arena, value } => {
                let cell = Rc::new(RefCell::new(locals[value.0 as usize].clone()));
                if let Value::Arena(cells) = &locals[arena.0 as usize] {
                    cells.borrow_mut().push(Value::Ref(cell.clone()));
                }
                Value::Ref(cell)
            }
            Rvalue::BoxCast {
                operand, vtable, ..
            } => {
                let data = Rc::new(RefCell::new(locals[operand.0 as usize].clone()));
                match vtable {
                    Some(vtable) => Value::Dyn {
                        data,
                        vtable: *vtable,
                    },
                    None => Value::Ref(data),
                }
            }
            Rvalue::DynCast { operand, vtable } => match &locals[operand.0 as usize] {
                Value::Ref(cell) => Value::Dyn {
                    data: cell.clone(),
                    vtable: *vtable,
                },
                other => Value::Dyn {
                    data: Rc::new(RefCell::new(other.clone())),
                    vtable: *vtable,
                },
            },
            Rvalue::CallDyn {
                recv, slot, args, ..
            } => {
                let Value::Dyn { data, vtable } = &locals[recv.0 as usize] else {
                    return Err(Panic {
                        message: "call through a non-trait-object value".to_string(),
                        span,
                    });
                };
                let (data, vtable) = (data.clone(), *vtable);
                let Some(vtable_def) = self.program.vtables.get(vtable) else {
                    return Err(Panic {
                        message: "trait-object vtable out of range".to_string(),
                        span,
                    });
                };
                let Some(fn_index) = vtable_def.slots.get(*slot as usize).copied() else {
                    return Err(Panic {
                        message: "trait-object method slot out of range".to_string(),
                        span,
                    });
                };
                let callee = &self.program.functions[fn_index];
                let receiver = match callee
                    .params
                    .first()
                    .map(|param| self.program.functions[fn_index].local_ty(param.local))
                {
                    Some(MirTy::Ref { .. }) => Value::Ref(data),
                    _ => data.borrow().clone(),
                };
                let mut arg_values: Vec<Value> = vec![receiver];
                arg_values.extend(
                    args.iter()
                        .map(|arg| locals[arg.0 as usize].clone())
                        .collect::<Vec<_>>(),
                );
                self.call_function(fn_index, arg_values, span)?
            }
            Rvalue::Tuple(elems) => Value::Tuple(Rc::new(RefCell::new(
                elems
                    .iter()
                    .map(|id| locals[id.0 as usize].clone())
                    .collect(),
            ))),
            Rvalue::Array(elems) => Value::Array(Rc::new(RefCell::new(
                elems
                    .iter()
                    .map(|id| locals[id.0 as usize].clone())
                    .collect(),
            ))),
            Rvalue::Struct { adt, fields, .. } => Value::Struct {
                adt: *adt,
                fields: Rc::new(RefCell::new(
                    fields
                        .iter()
                        .map(|id| locals[id.0 as usize].clone())
                        .collect(),
                )),
            },
            Rvalue::Variant {
                adt,
                variant,
                fields,
                ..
            } => Value::Enum {
                adt: *adt,
                variant: *variant,
                fields: Rc::new(RefCell::new(
                    fields
                        .iter()
                        .map(|id| locals[id.0 as usize].clone())
                        .collect(),
                )),
            },
            Rvalue::Range {
                start,
                end,
                inclusive,
                elem,
            } => {
                let start_bits = int_bits(&locals[start.0 as usize]);
                let end_bits = int_bits(&locals[end.0 as usize]);
                Value::Range {
                    start: start_bits,
                    end: end_bits,
                    inclusive: *inclusive,
                    elem: elem.clone(),
                }
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_call(
        &mut self,
        func: &zyl_mir::Function,
        locals: &[Value],
        callee: &Callee,
        args: &[Value],
        arg_locals: &[LocalId],
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, Panic> {
        match callee {
            Callee::Fn(index) => {
                if self.program.functions[*index].is_extern {
                    // Lifecycle twins for the sync runtime: the
                    // interpreter's side tables *are* the resources,
                    // so destroy/release just drops the entry.
                    let symbol = self.program.functions[*index].symbol.clone();
                    match symbol.as_str() {
                        "zyl_mutex_destroy" | "zyl_rwlock_destroy" => {
                            if let Some(handle) = args.first() {
                                self.mutexes.remove(&Self::handle_id_of(handle.clone()));
                            }
                            return Ok(Value::Unit);
                        }
                        "zyl_channel_release" => {
                            if let Some(handle) = args.first() {
                                let id = Self::handle_id_of(handle.clone());
                                let exhausted = match self.channels.get_mut(&id) {
                                    Some(state) => {
                                        state.refs -= 1;
                                        state.refs <= 0
                                    }
                                    None => false,
                                };
                                if exhausted {
                                    self.channels.remove(&id);
                                }
                            }
                            return Ok(Value::Unit);
                        }
                        _ => {}
                    }
                    return Err(Panic {
                        message: format!(
                            "external function `{}` is not available in the interpreter",
                            symbol
                        ),
                        span,
                    });
                }
                self.call_function(*index, args.to_vec(), span)
            }
            Callee::Local(callee_local) => match &locals[callee_local.0 as usize] {
                Value::Closure { func, .. } => {
                    let obj = locals[callee_local.0 as usize].clone();
                    let mut all = vec![obj];
                    all.extend(args.iter().cloned());
                    self.call_function(*func, all, span)
                }
                _ => Err(Panic {
                    message: "calling a non-closure value".to_string(),
                    span,
                }),
            },
            Callee::Print => {
                if let Some(arg) = args.first() {
                    let arg_ty = arg_locals
                        .first()
                        .map(|id| func.local_ty(*id))
                        .unwrap_or(MirTy::Error);
                    self.output.push_str(&format_value_typed(arg, &arg_ty));
                }
                Ok(Value::Unit)
            }
            Callee::Eprint => {
                if let Some(arg) = args.first() {
                    let arg_ty = arg_locals
                        .first()
                        .map(|id| func.local_ty(*id))
                        .unwrap_or(MirTy::Error);
                    self.stderr.push_str(&format_value_typed(arg, &arg_ty));
                }
                Ok(Value::Unit)
            }
            Callee::ReadLine => {
                let option_id = self
                    .program
                    .adts
                    .iter()
                    .find(|def| def.name == "Option")
                    .map(|def| def.id)
                    .unwrap_or(zyl_sema::ty::AdtId(0));
                if self.input_pos >= self.input.len() {
                    return Ok(Value::Enum {
                        adt: option_id,
                        variant: 1,
                        fields: Rc::new(RefCell::new(Vec::new())),
                    });
                }
                let rest = &self.input[self.input_pos..];
                let line_len = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
                let mut line = &rest[..line_len];
                if line.last() == Some(&b'\r') {
                    line = &line[..line.len() - 1];
                }
                self.input_pos += line_len + usize::from(line_len < rest.len());
                Ok(Value::Enum {
                    adt: option_id,
                    variant: 0,
                    fields: Rc::new(RefCell::new(vec![Value::Str(
                        String::from_utf8_lossy(line).into_owned(),
                    )])),
                })
            }
            Callee::ReadInts => {
                let rest = self.take_input();
                let text = String::from_utf8_lossy(&rest);
                let values: Vec<Value> = text
                    .split_whitespace()
                    .filter_map(|token| token.parse::<i64>().ok())
                    .map(|value| Value::Int(value as u128))
                    .collect();
                Ok(Value::Array(Rc::new(RefCell::new(values))))
            }
            Callee::ReadBytes => {
                let rest = self.take_input();
                let values: Vec<Value> = rest
                    .into_iter()
                    .map(|byte| Value::Int(byte as u128))
                    .collect();
                Ok(Value::Array(Rc::new(RefCell::new(values))))
            }
            Callee::ReadText => {
                let rest = self.take_input();
                Ok(Value::Str(String::from_utf8_lossy(&rest).into_owned()))
            }
        }
        .inspect(|_value| {
            let _ = ty;
        })
    }

    fn take_input(&mut self) -> Vec<u8> {
        let rest = self.input[self.input_pos..].to_vec();
        self.input_pos = self.input.len();
        rest
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_binary(
        &self,
        _func: &zyl_mir::Function,
        op: BinOp,
        lhs: &Value,
        rhs: &Value,
        lhs_local: &LocalId,
        checked: bool,
        ty: &MirTy,
        span: Span,
    ) -> Result<Value, Panic> {
        let _ = lhs_local;
        // Pointer equality (raw pointers live as `Ref` cells here, and a
        // forged pointer as bare bits): identity for two cells, and a
        // cell is never the forged zero.
        if matches!(op, BinOp::Eq | BinOp::Ne)
            && (matches!(lhs, Value::Ref(_)) || matches!(rhs, Value::Ref(_)))
        {
            let equal = match (lhs, rhs) {
                (Value::Ref(a), Value::Ref(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            return Ok(Value::Bool(if matches!(op, BinOp::Eq) {
                equal
            } else {
                !equal
            }));
        }
        // Raw-pointer arithmetic over container slots: `p ± i`
        // shifts the registered slot, `p - q` is the slot distance
        // within one container. Pointers without a slot (standalone
        // locals, forged integers) refuse, like ptr→int casts.
        let slot_of = |v: &Value| -> Option<(SlotContainer, i128)> {
            if let Value::Ref(cell) = v {
                self.slot_target(cell).map(|(c, s)| (c, s as i128))
            } else {
                None
            }
        };
        // `p - q` types as `int` in MIR, so slot-carrying operands
        // trigger the path even when `ty` is not a pointer type.
        let both_slots = slot_of(lhs).is_some() && slot_of(rhs).is_some();
        if (matches!(ty, MirTy::RawPtr { .. })
            || matches!(ty.deref_ref(), MirTy::RawPtr { .. })
            || both_slots)
            && matches!(op, BinOp::Add | BinOp::Sub)
        {
            let refuse = |span: Span| Panic {
                message: "raw pointer arithmetic is not available in the interpreter".to_string(),
                span,
            };
            match slot_of(lhs) {
                Some((container, base_slot)) => {
                    if let Some((other, other_slot)) = slot_of(rhs) {
                        if !Rc::ptr_eq(&container, &other) {
                            return Err(Panic {
                                message: "raw pointer difference across containers".to_string(),
                                span,
                            });
                        }
                        if matches!(op, BinOp::Sub) {
                            return Ok(Value::Int((base_slot - other_slot) as u128));
                        }
                        return Err(refuse(span));
                    }
                    if matches!(rhs, Value::Ref(_)) {
                        return Err(refuse(span));
                    }
                    let offset = int_bits(rhs) as i64 as i128;
                    let target = if matches!(op, BinOp::Add) {
                        base_slot + offset
                    } else {
                        base_slot - offset
                    };
                    let len = container.borrow().len() as i128;
                    if target < 0 || target >= len {
                        return Err(Panic {
                            message: format!(
                                "raw pointer arithmetic out of bounds: index {target}, length {len}"
                            ),
                            span,
                        });
                    }
                    let cell = Rc::new(RefCell::new(container.borrow()[target as usize].clone()));
                    self.register_slot(&cell, container, target as usize);
                    return Ok(Value::Ref(cell));
                }
                None => return Err(refuse(span)),
            }
        }
        // Floats first.
        if let (Value::Float(a), Value::Float(b)) = (lhs, rhs) {
            return Ok(match op {
                BinOp::Add => Value::Float(a + b),
                BinOp::Sub => Value::Float(a - b),
                BinOp::Mul => Value::Float(a * b),
                BinOp::Div => Value::Float(a / b),
                BinOp::Rem => Value::Float(a % b),
                BinOp::Eq => Value::Bool(a == b),
                BinOp::Ne => Value::Bool(a != b),
                BinOp::Lt => Value::Bool(a < b),
                BinOp::Le => Value::Bool(a <= b),
                BinOp::Gt => Value::Bool(a > b),
                BinOp::Ge => Value::Bool(a >= b),
                _ => Value::Float(0.0),
            });
        }
        if let (Value::Bool(a), Value::Bool(b)) = (lhs, rhs) {
            return Ok(match op {
                BinOp::Eq => Value::Bool(a == b),
                BinOp::Ne => Value::Bool(a != b),
                _ => Value::Bool(false),
            });
        }
        if let (Value::Str(a), Value::Str(b)) = (lhs, rhs) {
            return Ok(match op {
                BinOp::Eq => Value::Bool(a == b),
                BinOp::Ne => Value::Bool(a != b),
                _ => Value::Bool(false),
            });
        }
        let a_bits = int_bits(lhs);
        let b_bits = int_bits(rhs);
        let bits = ty.bits().max(1);
        let mask = mask_for(bits);
        let wrap = |value: u128| Value::Int(value & mask);
        let overflow = |op_name: &str| Panic {
            message: format!("integer overflow in `{op_name}`"),
            span,
        };
        if ty.is_signed() {
            let a = sign_extend(a_bits, bits);
            let b = sign_extend(b_bits, bits);
            let (min, max) = ty.int_range().expect("signed range");
            let check = |value: i128, op_name: &str| -> Result<Value, Panic> {
                if checked && (value < min || value > max as i128) {
                    Err(overflow(op_name))
                } else {
                    Ok(Value::Int(value as u128 & mask))
                }
            };
            return Ok(match op {
                BinOp::Add => check(a + b, "+")?,
                BinOp::Sub => check(a - b, "-")?,
                BinOp::Mul => check(a.wrapping_mul(b), "*")?,
                BinOp::SatAdd => Value::Int(
                    a.checked_add(b)
                        .map(|v| v.clamp(min, max as i128))
                        .unwrap_or(if a >= 0 { max as i128 } else { min })
                        as u128
                        & mask,
                ),
                BinOp::SatSub => Value::Int(
                    a.checked_sub(b)
                        .map(|v| v.clamp(min, max as i128))
                        .unwrap_or(if a >= 0 { max as i128 } else { min })
                        as u128
                        & mask,
                ),
                BinOp::SatMul => Value::Int(
                    a.checked_mul(b)
                        .map(|v| v.clamp(min, max as i128))
                        .unwrap_or(if (a < 0) != (b < 0) { min } else { max as i128 })
                        as u128
                        & mask,
                ),
                BinOp::Div => {
                    if b == 0 {
                        return Err(zero_panic(span, "/"));
                    }
                    if checked && a == min && b == -1 {
                        return Err(overflow("/"));
                    }
                    Value::Int((a / b) as u128 & mask)
                }
                BinOp::Rem => {
                    if b == 0 {
                        return Err(zero_panic(span, "%"));
                    }
                    if checked && a == min && b == -1 {
                        return Err(overflow("%"));
                    }
                    Value::Int((a % b) as u128 & mask)
                }
                BinOp::Shl => {
                    if b < 0 || b >= bits as i128 {
                        return Err(overflow("<<"));
                    }
                    wrap((a_bits << b) & mask)
                }
                BinOp::Shr => {
                    if b < 0 || b >= bits as i128 {
                        return Err(overflow(">>"));
                    }
                    Value::Int(((a >> b) as u128) & mask)
                }
                BinOp::BitAnd => wrap(a_bits & b_bits),
                BinOp::BitOr => wrap(a_bits | b_bits),
                BinOp::BitXor => wrap(a_bits ^ b_bits),
                BinOp::Eq => Value::Bool(a == b),
                BinOp::Ne => Value::Bool(a != b),
                BinOp::Lt => Value::Bool(a < b),
                BinOp::Le => Value::Bool(a <= b),
                BinOp::Gt => Value::Bool(a > b),
                BinOp::Ge => Value::Bool(a >= b),
            });
        }
        // Unsigned (including char).
        let (_min, max) = ty.int_range().unwrap_or((0, u128::MAX));
        let check = |value: u128, op_name: &str| -> Result<Value, Panic> {
            if checked && value > max {
                Err(overflow(op_name))
            } else {
                Ok(Value::Int(value & mask))
            }
        };
        Ok(match op {
            BinOp::Add => check(a_bits.wrapping_add(b_bits) & mask, "+")?,
            BinOp::SatAdd => Value::Int(a_bits.saturating_add(b_bits).min(max) & mask),
            BinOp::SatSub => Value::Int(a_bits.saturating_sub(b_bits) & mask),
            BinOp::SatMul => Value::Int(a_bits.saturating_mul(b_bits).min(max) & mask),
            BinOp::Sub => {
                if checked && a_bits < b_bits {
                    return Err(overflow("-"));
                }
                wrap(a_bits.wrapping_sub(b_bits))
            }
            BinOp::Mul => check(a_bits.wrapping_mul(b_bits) & mask, "*")?,
            BinOp::Div => {
                if b_bits == 0 {
                    return Err(zero_panic(span, "/"));
                }
                wrap(a_bits / b_bits)
            }
            BinOp::Rem => {
                if b_bits == 0 {
                    return Err(zero_panic(span, "%"));
                }
                wrap(a_bits % b_bits)
            }
            BinOp::Shl => {
                if b_bits >= bits as u128 {
                    return Err(overflow("<<"));
                }
                wrap(a_bits << b_bits)
            }
            BinOp::Shr => {
                if b_bits >= bits as u128 {
                    return Err(overflow(">>"));
                }
                wrap(a_bits >> b_bits)
            }
            BinOp::BitAnd => wrap(a_bits & b_bits),
            BinOp::BitOr => wrap(a_bits | b_bits),
            BinOp::BitXor => wrap(a_bits ^ b_bits),
            BinOp::Eq => Value::Bool(a_bits == b_bits),
            BinOp::Ne => Value::Bool(a_bits != b_bits),
            BinOp::Lt => Value::Bool(a_bits < b_bits),
            BinOp::Le => Value::Bool(a_bits <= b_bits),
            BinOp::Gt => Value::Bool(a_bits > b_bits),
            BinOp::Ge => Value::Bool(a_bits >= b_bits),
        })
    }

    fn eval_unary(&self, op: UnOp, value: &Value, ty: &MirTy, span: Span) -> Result<Value, Panic> {
        match op {
            UnOp::Neg => {
                if let Value::Float(f) = value {
                    return Ok(Value::Float(-f));
                }
                let bits = ty.bits().max(1);
                let mask = mask_for(bits);
                if ty.is_signed() {
                    let current = sign_extend(int_bits(value), bits);
                    let (min, _) = ty.int_range().expect("signed");
                    if current == min {
                        return Err(Panic {
                            message: "integer overflow in unary `-`".to_string(),
                            span,
                        });
                    }
                    Ok(Value::Int((-current) as u128 & mask))
                } else {
                    Ok(Value::Int((0u128).wrapping_sub(int_bits(value)) & mask))
                }
            }
            UnOp::Not => match value {
                Value::Bool(b) => Ok(Value::Bool(!b)),
                Value::Int(bits_value) => {
                    let bits = ty.bits().max(1);
                    Ok(Value::Int((!bits_value) & mask_for(bits)))
                }
                _ => Ok(Value::Unit),
            },
        }
    }

    /// The (container, slot) a mutable borrow of `place` aliases, when
    /// the place is a field/index of a shared aggregate.
    /// Register a snapshot cell as a view of `(container, slot)`.
    fn register_slot(&self, cell: &Rc<RefCell<Value>>, container: SlotContainer, slot: usize) {
        let mut map = self.slot_writebacks.borrow_mut();
        // Bound the registry: dead cells can never be looked up again,
        // so pruning them is always safe.
        if map.len() >= 4096 {
            map.retain(|_, entry| entry.cell.strong_count() > 0);
        }
        map.insert(
            Rc::as_ptr(cell) as usize,
            SlotWriteback {
                cell: Rc::downgrade(cell),
                container,
                slot,
            },
        );
    }

    /// The aggregate slot a reference cell was taken from, if any. A
    /// mapping whose cell has been freed (address reused by a later
    /// allocation) is dropped instead of being trusted.
    fn slot_target(&self, cell: &Rc<RefCell<Value>>) -> Option<(SlotContainer, usize)> {
        let key = Rc::as_ptr(cell) as usize;
        let mut map = self.slot_writebacks.borrow_mut();
        let found = match map.get(&key) {
            Some(entry) => entry
                .cell
                .upgrade()
                .filter(|live| Rc::ptr_eq(live, cell))
                .map(|_| (entry.container.clone(), entry.slot)),
            None => None,
        };
        if found.is_none() {
            map.remove(&key);
        }
        found
    }

    fn ref_slot_target(
        &self,
        func: &zyl_mir::Function,
        locals: &[Value],
        place: &Place,
        span: Span,
    ) -> Result<Option<(SlotContainer, usize)>, Panic> {
        match place {
            Place::Field(base, index) => {
                let value = self.get_place(func, locals, base, span)?;
                Ok(aggregate_container(&value)
                    .map(|(container, offset)| (container, offset + *index)))
            }
            Place::Index(base, index) => {
                let value = self.get_place(func, locals, base, span)?;
                let at = locals[index.0 as usize].clone();
                let index = int_bits(&at) as usize;
                Ok(aggregate_container(&value)
                    .map(|(container, offset)| (container, offset + index)))
            }
            _ => Ok(None),
        }
    }

    fn get_place(
        &self,
        _func: &zyl_mir::Function,
        locals: &[Value],
        place: &Place,
        span: Span,
    ) -> Result<Value, Panic> {
        match place {
            Place::Local(id) => Ok(locals[id.0 as usize].clone()),
            Place::Deref(base) => match self.get_place(_func, locals, base, span)? {
                Value::Ref(cell) => Ok(cell.borrow().clone()),
                Value::Dyn { data, .. } => Ok(data.borrow().clone()),
                other => Ok(other),
            },
            Place::Field(base, index) => {
                let value = self.get_place(_func, locals, base, span)?;
                field_value(&value, *index, span)
            }
            Place::Index(base, index) => {
                let value = self.get_place(_func, locals, base, span)?;
                let at = locals[index.0 as usize].clone();
                // Raw-pointer base with a registered container slot:
                // index relative to the slot (see `slot_writebacks`).
                if let Value::Ref(cell) = &value
                    && let Some((container, slot)) = self.slot_target(cell)
                {
                    let idx = int_bits(&at) as i64 as i128;
                    let pos = slot as i128 + idx;
                    let borrowed = container.borrow();
                    if pos < 0 || pos >= borrowed.len() as i128 {
                        return Err(Panic {
                            message: format!(
                                "index out of bounds: index {}, length {}",
                                pos,
                                borrowed.len()
                            ),
                            span,
                        });
                    }
                    return Ok(borrowed[pos as usize].clone());
                }
                index_value(&value, &at, span)
            }
            Place::EnumPayload(base, _variant, index) => {
                let value = self.get_place(_func, locals, base, span)?;
                match &value {
                    Value::Enum { fields, .. } => {
                        Ok(fields.borrow().get(*index).cloned().unwrap_or(Value::Unit))
                    }
                    _ => Ok(Value::Unit),
                }
            }
        }
    }

    fn set_place(
        &self,
        func: &zyl_mir::Function,
        locals: &mut [Value],
        place: &Place,
        value: Value,
        span: Span,
    ) -> Result<(), Panic> {
        match place {
            Place::Local(id) => {
                locals[id.0 as usize] = value;
                Ok(())
            }
            Place::Deref(base) => {
                let target = self.get_place(func, locals, base, span)?;
                match target {
                    Value::Ref(cell) => {
                        *cell.borrow_mut() = value.clone();
                        // Mirror into the aliased aggregate slot, if this
                        // snapshot cell was taken from one.
                        if let Some((container, slot)) = self.slot_target(&cell) {
                            let mut container = container.borrow_mut();
                            if slot < container.len() {
                                container[slot] = value;
                            }
                        }
                        Ok(())
                    }
                    Value::Dyn { data, .. } => {
                        *data.borrow_mut() = value;
                        Ok(())
                    }
                    _ => Err(Panic {
                        message: "assignment through a non-reference".to_string(),
                        span,
                    }),
                }
            }
            Place::Field(base, index) => {
                let target = self.get_place(func, locals, base, span)?;
                set_field(&target, *index, value, span)
            }
            Place::Index(base, index) => {
                let target = self.get_place(func, locals, base, span)?;
                let at = locals[index.0 as usize].clone();
                if let Value::Ref(cell) = &target
                    && let Some((container, slot)) = self.slot_target(cell)
                {
                    let idx = int_bits(&at) as i64 as i128;
                    let pos = slot as i128 + idx;
                    let mut borrowed = container.borrow_mut();
                    if pos < 0 || pos >= borrowed.len() as i128 {
                        return Err(Panic {
                            message: format!(
                                "index out of bounds: index {}, length {}",
                                pos,
                                borrowed.len()
                            ),
                            span,
                        });
                    }
                    borrowed[pos as usize] = value;
                    return Ok(());
                }
                set_index(&target, &at, value, span)
            }
            Place::EnumPayload(base, _variant, index) => {
                let target = self.get_place(func, locals, base, span)?;
                match &target {
                    Value::Enum { fields, .. } => {
                        let mut borrowed = fields.borrow_mut();
                        if *index < borrowed.len() {
                            borrowed[*index] = value;
                        }
                        Ok(())
                    }
                    _ => Err(Panic {
                        message: "assignment to a non-enum payload".to_string(),
                        span,
                    }),
                }
            }
        }
    }
}

/// If `place` is a pure chain of tuple-field projections rooted at a
/// tuple local, return the root local and field-index path.
fn tuple_field_path(func: &zyl_mir::Function, place: &Place) -> Option<(LocalId, Vec<usize>)> {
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
                let root_ty = func.local_ty(*local);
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

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Assign { span, .. }
        | Stmt::Drop { span, .. }
        | Stmt::FreeArena { span, .. }
        | Stmt::ContractCheck { span, .. }
        | Stmt::Assume { span, .. }
        | Stmt::Nop { span } => *span,
    }
}

fn switch_key(func: &zyl_mir::Function, locals: &[Value], value: &LocalId) -> i128 {
    let local_value = &locals[value.0 as usize];
    match local_value {
        Value::Bool(b) => i128::from(*b),
        Value::Char(ch) => *ch as i128,
        Value::Int(bits) => {
            let ty = func.local_ty(*value);
            if ty.is_signed() {
                sign_extend(*bits, ty.bits().max(1))
            } else {
                *bits as i128
            }
        }
        _ => 0,
    }
}

fn const_value(constant: &Constant) -> Value {
    match constant {
        Constant::Bool(value) => Value::Bool(*value),
        Constant::Int { value, .. } => Value::Int(*value),
        Constant::Float(value) => Value::Float(*value),
        Constant::Char(value) => Value::Char(*value),
        Constant::Str(value) => Value::Str(value.clone()),
        Constant::Unit => Value::Unit,
    }
}

/// Map key equality in the interpreter (scalar keys by value).
fn deref_str_value(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Ref(cell) => match &*cell.borrow() {
            Value::Str(s) => s.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// Scalar ordering for `Vec::sort` in the interpreter.
fn scalar_cmp(a: &Value, b: &Value) -> i128 {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => {
            let (x, y) = (sign_extend(*x, 64), sign_extend(*y, 64));
            x.cmp(&y) as i128
        }
        (Value::Float(x), Value::Float(y)) => match x.partial_cmp(y) {
            Some(std::cmp::Ordering::Less) => -1,
            Some(std::cmp::Ordering::Greater) => 1,
            _ => 0,
        },
        (Value::Bool(x), Value::Bool(y)) => (*x as i128).cmp(&(*y as i128)) as i128,
        (Value::Char(x), Value::Char(y)) => (*x as i128).cmp(&(*y as i128)) as i128,
        (Value::Str(x), Value::Str(y)) => x.cmp(y) as i128,
        _ => 0,
    }
}

/// Entry storage of an array/map place. A local mutably borrowed via `&mut`
/// stays wrapped in `Value::Ref` afterward; follow the cell to the shared
/// entry array so later map and vec operations still see the collection.
fn array_entries(value: &Value) -> Option<Rc<RefCell<Vec<Value>>>> {
    match value {
        Value::Array(entries) => Some(entries.clone()),
        Value::Ref(cell) => match &*cell.borrow() {
            Value::Array(entries) => Some(entries.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Stable bottom-up merge sort over interpreter values.
fn merge_sort_values<F>(elems: &mut Vec<Value>, mut cmp: F) -> Result<(), Panic>
where
    F: FnMut(&Value, &Value) -> Result<i128, Panic>,
{
    let len = elems.len();
    if len < 2 {
        return Ok(());
    }
    let mut src = std::mem::take(elems);
    let mut dst = vec![Value::Unit; len];
    let mut width = 1usize;
    while width < len {
        let mut left = 0usize;
        while left < len {
            let mid = left.saturating_add(width).min(len);
            let right = left.saturating_add(width.saturating_mul(2)).min(len);
            let mut i = left;
            let mut j = mid;
            let mut k = left;
            while i < mid && j < right {
                if cmp(&src[i], &src[j])? <= 0 {
                    dst[k] = src[i].clone();
                    i += 1;
                } else {
                    dst[k] = src[j].clone();
                    j += 1;
                }
                k += 1;
            }
            while i < mid {
                dst[k] = src[i].clone();
                i += 1;
                k += 1;
            }
            while j < right {
                dst[k] = src[j].clone();
                j += 1;
                k += 1;
            }
            left = right;
        }
        std::mem::swap(&mut src, &mut dst);
        width = width.saturating_mul(2);
    }
    *elems = src;
    Ok(())
}

fn key_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Char(x), Value::Char(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
    }
}

fn int_bits(value: &Value) -> u128 {
    match value {
        Value::Int(bits) => *bits,
        Value::Bool(b) => u128::from(*b),
        Value::Char(ch) => *ch as u128,
        Value::Ref(cell) => int_bits(&cell.borrow().clone()),
        _ => 0,
    }
}

pub fn sign_extend(bits: u128, width: u32) -> i128 {
    if width >= 128 {
        return bits as i128;
    }
    let shift = 128 - width;
    ((bits << shift) as i128) >> shift
}

fn mask_for(bits: u32) -> u128 {
    if bits >= 128 {
        u128::MAX
    } else if bits == 0 {
        0
    } else {
        (1u128 << bits) - 1
    }
}

fn zero_panic(span: Span, op: &str) -> Panic {
    Panic {
        message: format!("division by zero in `{op}`"),
        span,
    }
}

fn field_value(value: &Value, index: usize, span: Span) -> Result<Value, Panic> {
    let fields = match value {
        Value::Struct { fields, .. } | Value::Enum { fields, .. } => fields.borrow(),
        Value::Tuple(fields) => fields.borrow(),
        Value::Closure { captures, .. } => {
            // Field 0 is the (unused) fn pointer; captures follow.
            return Ok(if index == 0 {
                Value::Unit
            } else {
                captures.get(index - 1).cloned().unwrap_or(Value::Unit)
            });
        }
        Value::Range { start, end, .. } => {
            return Ok(match index {
                0 => Value::Int(*start),
                1 => Value::Int(*end),
                _ => {
                    return Err(Panic {
                        message: "field index out of range".to_string(),
                        span,
                    });
                }
            });
        }
        Value::Ref(cell) => {
            let inner = cell.borrow().clone();
            return field_value(&inner, index, span);
        }
        _ => {
            return Err(Panic {
                message: format!("value of kind `{}` has no fields", value.kind_name()),
                span,
            });
        }
    };
    fields.get(index).cloned().ok_or(Panic {
        message: "field index out of range".to_string(),
        span,
    })
}

fn set_field(target: &Value, index: usize, value: Value, span: Span) -> Result<(), Panic> {
    match target {
        Value::Struct { fields, .. } | Value::Tuple(fields) => {
            let mut fields = fields.borrow_mut();
            match fields.get_mut(index) {
                Some(slot) => {
                    *slot = value;
                    Ok(())
                }
                None => Err(Panic {
                    message: "field index out of range".to_string(),
                    span,
                }),
            }
        }
        Value::Ref(cell) => {
            let inner = cell.borrow().clone();
            set_field(&inner, index, value, span)
        }
        _ => Err(Panic {
            message: format!("value of kind `{}` has no fields", target.kind_name()),
            span,
        }),
    }
}

/// The shared element storage and base offset of an aggregate value
/// (through any `Ref`/`Dyn` wrappers), for slot write-back aliasing.
fn aggregate_container(value: &Value) -> Option<(SlotContainer, usize)> {
    let mut current = value.clone();
    loop {
        match current {
            Value::Ref(cell) => current = cell.borrow().clone(),
            Value::Dyn { data, .. } => current = data.borrow().clone(),
            Value::Struct { fields, .. } | Value::Tuple(fields) | Value::Enum { fields, .. } => {
                return Some((fields, 0));
            }
            Value::Array(data) => return Some((data, 0)),
            Value::Slice { data, start, .. } => return Some((data, start)),
            _ => return None,
        }
    }
}

fn index_value(base: &Value, at: &Value, span: Span) -> Result<Value, Panic> {
    let index = int_bits(at) as usize;
    let out_of_bounds = |len: usize| Panic {
        message: format!("index out of bounds: index {index}, length {len}"),
        span,
    };
    match base {
        Value::Array(data) => {
            let data = data.borrow();
            data.get(index)
                .cloned()
                .ok_or_else(|| out_of_bounds(data.len()))
        }
        Value::Slice { data, start, len } => {
            if index >= *len {
                return Err(out_of_bounds(*len));
            }
            Ok(data.borrow()[start + index].clone())
        }
        Value::Str(text) => {
            let bytes = text.as_bytes();
            bytes
                .get(index)
                .map(|byte| Value::Int(*byte as u128))
                .ok_or_else(|| out_of_bounds(bytes.len()))
        }
        Value::Ref(cell) => {
            let inner = cell.borrow().clone();
            index_value(&inner, at, span)
        }
        _ => Err(Panic {
            message: format!("value of kind `{}` cannot be indexed", base.kind_name()),
            span,
        }),
    }
}

fn set_index(target: &Value, at: &Value, value: Value, span: Span) -> Result<(), Panic> {
    let index = int_bits(at) as usize;
    match target {
        Value::Array(data) => {
            let mut data = data.borrow_mut();
            if index >= data.len() {
                return Err(Panic {
                    message: format!("index out of bounds: index {index}, length {}", data.len()),
                    span,
                });
            }
            data[index] = value;
            Ok(())
        }
        Value::Slice { data, start, len } => {
            if index >= *len {
                return Err(Panic {
                    message: format!("index out of bounds: index {index}, length {len}"),
                    span,
                });
            }
            data.borrow_mut()[start + index] = value;
            Ok(())
        }
        Value::Ref(cell) => {
            let inner = cell.borrow().clone();
            set_index(&inner, at, value, span)
        }
        _ => Err(Panic {
            message: format!("value of kind `{}` cannot be indexed", target.kind_name()),
            span,
        }),
    }
}

fn cast_value(value: &Value, from_ty: &MirTy, to_ty: &MirTy, span: Span) -> Result<Value, Panic> {
    // Observing an address is engine-specific; the interpreter has none
    // to give. Forging one from an integer keeps the bits (null checks
    // like `p != 0` evaluate correctly), so only ptr->int refuses.
    if matches!(from_ty, MirTy::RawPtr { .. }) && to_ty.is_integral() {
        return Err(Panic {
            message: "raw pointer addresses are not available in the interpreter".to_string(),
            span,
        });
    }
    if matches!(to_ty, MirTy::Bool) {
        return Ok(match value {
            Value::Bool(b) => Value::Bool(*b),
            _ => Value::Bool(false),
        });
    }
    if to_ty.is_float() {
        return Ok(Value::Float(match value {
            Value::Float(f) => *f,
            Value::Int(bits) => {
                if from_ty.is_signed() {
                    sign_extend(*bits, from_ty.bits().max(1)) as f64
                } else {
                    *bits as f64
                }
            }
            Value::Bool(b) => f64::from(*b),
            Value::Char(ch) => *ch as u32 as f64,
            _ => 0.0,
        }));
    }
    if matches!(to_ty, MirTy::Char) {
        let code = match value {
            Value::Int(bits) => *bits as u32,
            Value::Char(ch) => *ch as u32,
            _ => 0,
        };
        return match char::from_u32(code) {
            Some(ch) => Ok(Value::Char(ch)),
            None => Err(Panic {
                message: "invalid char in cast".to_string(),
                span,
            }),
        };
    }
    if to_ty.is_integral() || matches!(to_ty, MirTy::Bool) {
        let bits = match value {
            Value::Float(f) => {
                if to_ty.is_signed() {
                    let (min, max) = to_ty.int_range().expect("range");
                    let clamped = f.clamp(min as f64, max as f64);
                    clamped as i128 as u128
                } else {
                    let (_, max) = to_ty.int_range().expect("range");
                    f.clamp(0.0, max as f64) as u128
                }
            }
            Value::Bool(b) => u128::from(*b),
            Value::Char(ch) => *ch as u128,
            Value::Int(bits) => {
                if from_ty.is_signed() {
                    sign_extend(*bits, from_ty.bits().max(1)) as u128
                } else {
                    *bits
                }
            }
            _ => 0,
        };
        return Ok(Value::Int(bits & mask_for(to_ty.bits().max(1))));
    }
    Ok(value.clone())
}

pub fn format_value(program: &Program, value: &Value) -> String {
    match value {
        Value::Unit => "()".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Int(bits) => bits.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Char(ch) => ch.to_string(),
        Value::Str(text) => text.clone(),
        Value::Closure { .. } => "<closure>".to_string(),
        Value::Arena(_) => "<arena>".to_string(),
        Value::Ref(cell) => format_value(program, &cell.borrow().clone()),
        Value::Dyn { data, .. } => format_value(program, &data.borrow().clone()),
        Value::Array(data) => {
            let parts: Vec<String> = data
                .borrow()
                .iter()
                .map(|v| format_value(program, v))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Slice { data, start, len } => {
            let borrowed = data.borrow();
            let parts: Vec<String> = borrowed[*start..*start + *len]
                .iter()
                .map(|v| format_value(program, v))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Struct { adt, fields } => {
            let name = program
                .adt(*adt)
                .map(|def| def.name.as_str())
                .unwrap_or("?");
            let parts: Vec<String> = fields
                .borrow()
                .iter()
                .map(|v| format_value(program, v))
                .collect();
            format!("{name}({})", parts.join(", "))
        }
        Value::Tuple(fields) => {
            let parts: Vec<String> = fields
                .borrow()
                .iter()
                .map(|v| format_value(program, v))
                .collect();
            format!("({})", parts.join(", "))
        }
        Value::Enum {
            adt,
            variant,
            fields,
        } => {
            let name = program
                .adt(*adt)
                .and_then(|def| def.variants.get(*variant))
                .map(|variant| variant.name.as_str())
                .unwrap_or("?");
            let parts: Vec<String> = fields
                .borrow()
                .iter()
                .map(|v| format_value(program, v))
                .collect();
            if parts.is_empty() {
                name.to_string()
            } else {
                format!("{name}({})", parts.join(", "))
            }
        }
        Value::Range {
            start,
            end,
            inclusive,
            elem,
        } => {
            format!("{start}..{end} (elem {elem}, incl={inclusive})")
        }
    }
}

fn format_value_typed(value: &Value, ty: &MirTy) -> String {
    match value {
        Value::Int(bits) => {
            if ty.is_signed() {
                sign_extend(*bits, ty.bits().max(1)).to_string()
            } else {
                bits.to_string()
            }
        }
        Value::Ref(cell) => format_value_typed(&cell.borrow().clone(), ty.deref_ref()),
        _ => format_value_untyped(value),
    }
}

fn format_value_untyped(value: &Value) -> String {
    match value {
        Value::Unit => "()".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Int(bits) => bits.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Char(ch) => ch.to_string(),
        Value::Str(text) => text.clone(),
        Value::Ref(cell) => format_value_untyped(&cell.borrow().clone()),
        _ => value.kind_name().to_string(),
    }
}

pub fn adt_id_of(value: &Value) -> Option<AdtId> {
    match value {
        Value::Struct { adt, .. } | Value::Enum { adt, .. } => Some(*adt),
        Value::Ref(cell) => adt_id_of(&cell.borrow().clone()),
        _ => None,
    }
}
