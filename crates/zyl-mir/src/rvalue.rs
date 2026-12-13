//! Rvalues: everything that computes a value into a local.

use std::fmt;

use crate::place::{LocalId, Place};
use crate::ty::MirTy;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Saturating arithmetic (clamps instead of overflowing).
    SatAdd,
    SatSub,
    SatMul,
    Div,
    Rem,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::SatAdd => "sat_add",
            BinOp::SatSub => "sat_sub",
            BinOp::SatMul => "sat_mul",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Constant {
    Bool(bool),
    /// Integer bits (already range-checked by sema), with its type.
    Int {
        value: u128,
        ty: MirTy,
    },
    Float(f64),
    Char(char),
    Str(String),
    Unit,
}

impl fmt::Display for Constant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Constant::Bool(value) => write!(f, "{value}"),
            Constant::Int { value, .. } => write!(f, "{value}"),
            Constant::Float(value) => write!(f, "{value:?}"),
            Constant::Char(value) => write!(f, "{value:?}"),
            Constant::Str(value) => write!(f, "{value:?}"),
            Constant::Unit => write!(f, "()"),
        }
    }
}

/// Who a call invokes.
#[derive(Clone, PartialEq, Debug)]
pub enum Callee {
    /// Index into `Program::functions`.
    Fn(usize),
    /// A local holding a closure value (lowered later; interpreter
    /// reports it as unsupported until closures execute in Phase 6+).
    Local(LocalId),
    /// `print(x)` — dispatch is by argument type in codegen/interp.
    Print,
    /// `eprint(x)` — same dispatch, stderr sink.
    Eprint,
    ReadInts,
    ReadBytes,
    ReadText,
    /// `read_line_raw() -> Option<string>`.
    ReadLine,
}

impl fmt::Display for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Callee::Fn(index) => write!(f, "@{index}"),
            Callee::Local(id) => write!(f, "_{}", id.0),
            Callee::Print => write!(f, "print"),
            Callee::Eprint => write!(f, "eprint"),
            Callee::ReadInts => write!(f, "read_ints"),
            Callee::ReadBytes => write!(f, "read_bytes"),
            Callee::ReadText => write!(f, "read_text"),
            Callee::ReadLine => write!(f, "read_line_raw"),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Rvalue {
    Use(LocalId),
    Const(Constant),
    Binary {
        op: BinOp,
        lhs: LocalId,
        rhs: LocalId,
        /// Checked arithmetic (R9): overflow panics unless in `unchecked`.
        checked: bool,
        ty: MirTy,
    },
    Unary {
        op: UnOp,
        operand: LocalId,
        ty: MirTy,
    },
    Cast {
        operand: LocalId,
        ty: MirTy,
    },
    Ref {
        place: Place,
        mutable: bool,
    },
    /// Copy a field/tuple element out of a place.
    Field {
        place: Place,
        index: usize,
    },
    /// Copy through a dereference.
    Deref(Place),
    /// Copy an indexed element out of a place (bounds-checked in
    /// interpreter/codegen unless the index is provably in range).
    Index {
        place: Place,
        index: LocalId,
    },
    /// Length of an array/slice/string/range place.
    Len(Place),
    /// Unsizing conversion: a slice view of an array place.
    MakeSlice {
        place: Place,
        elem: MirTy,
    },
    /// Discriminant of an enum value.
    EnumTag(LocalId),
    /// Payload field of an enum value.
    EnumPayload {
        value: LocalId,
        variant: usize,
        index: usize,
    },
    /// Create a fresh bump arena. The result is an opaque handle local
    /// consumed by `ArenaAlloc` and freed by `Stmt::FreeArena`.
    ArenaNew,
    /// Copy `value` into `arena`, producing `&mut T` pointing at the copy.
    /// The copy is freed wholesale when the arena is freed.
    ArenaAlloc {
        arena: LocalId,
        value: LocalId,
    },
    /// `Vec::new()`: the empty buffer value for `Vec<elem>`.
    VecNew {
        elem: MirTy,
    },
    /// `Vec::push`: the updated vector value after appending `value`
    /// to `vec` (the caller writes it back to the receiver place).
    VecPush {
        vec: Place,
        value: LocalId,
    },
    /// `Vec::pop`: `Option<T>` of the last element; length is unchanged
    /// here — the caller writes back `VecWithLen`.
    VecPop {
        vec: Place,
    },
    /// The same vector with its length replaced (pop write-back).
    /// `drop_removed` (`clear`) drops the elements in
    /// `new_len..old_len`; pop write-back passes false (the popped
    /// element was moved out).
    VecWithLen {
        vec: Place,
        len: LocalId,
        drop_removed: bool,
    },
    /// `Vec::get`: `Option<&T>` at `index` (`None` out of bounds).
    VecGet {
        vec: Place,
        index: LocalId,
    },
    /// `Vec::extend`: the updated vector after appending `src`.
    VecExtend {
        vec: Place,
        src: LocalId,
    },
    /// `Map::new()`: the empty map value for `Map<key, val>`.
    MapNew {
        key: MirTy,
        val: MirTy,
    },
    /// `Map::insert`: `Option<V>` (old value); the map local's buffer
    /// triple is updated in place by generation.
    MapInsert {
        map: Place,
        key: LocalId,
        value: LocalId,
    },
    /// `Map::get`: `Option<&V>` for `key`, if present.
    MapGet {
        map: Place,
        key: LocalId,
    },
    /// `Map::remove`: `Option<V>`; the map local is updated in place.
    MapRemove {
        map: Place,
        key: LocalId,
    },
    /// `Vec::iter`: a slice view of the vector buffer.
    VecSlice {
        vec: Place,
    },
    /// `Vec::sort`: stable sort in place; `cmp_fn` is the instantiated
    /// `Ord::cmp` slot for ADT elements, `None` for scalar elements
    /// (codegen generates a typed comparator).
    VecSort {
        vec: Place,
        cmp_fn: Option<usize>,
    },
    /// `ArenaVec::new_in(&arena)`: empty arena-owned vector for
    /// `ArenaVec<elem>`; the arena handle is stored in the value and
    /// every growth buffer is arena-allocated (leaked until the arena
    /// block ends, then freed wholesale — dropping the vector itself
    /// frees nothing).
    ArenaVecNew {
        arena: LocalId,
        elem: MirTy,
    },
    /// `ArenaVec::push`: append, growing from the arena when full.
    ArenaVecPush {
        vec: Place,
        value: LocalId,
    },
    /// `ArenaVec::pop`: `Option<T>` of the last element (length
    /// write-back via `ArenaVecWithLen`, like `Vec`).
    ArenaVecPop {
        vec: Place,
    },
    /// `ArenaVec` with its length replaced (pop write-back);
    /// `drop_removed` mirrors `VecWithLen`.
    ArenaVecWithLen {
        vec: Place,
        len: LocalId,
        drop_removed: bool,
    },
    /// `ArenaVec::get`: `Option<&T>` at `index`.
    ArenaVecGet {
        vec: Place,
        index: LocalId,
    },
    /// `std::env::args()`: process arguments (including argv[0]) as
    /// owned strings.
    EnvArgs,
    /// `std::env::var(name)`: `Some(value)` when the variable is set.
    EnvVar {
        name: LocalId,
    },
    /// `string::push(char)`: the updated string.
    StrPushChar {
        string: Place,
        ch: LocalId,
    },
    /// `string::push_str(&str)`: the updated string.
    StrPushStr {
        string: Place,
        src: LocalId,
    },
    /// `string::chars()`: `Vec<char>` decoded from UTF-8.
    StrChars {
        string: Place,
    },
    /// `string::bytes()`: `&[u8]` view of the bytes.
    StrBytes {
        string: Place,
    },
    /// `string::split(&str)`: `Vec<string>` pieces in order.
    StrSplit {
        string: Place,
        sep: LocalId,
    },
    /// `string::trim()`: `&str` view with ASCII whitespace trimmed.
    StrTrim {
        string: Place,
    },
    /// `string::find(&str)`: `Option<int>` byte index.
    StrFind {
        string: Place,
        needle: LocalId,
    },
    /// `string::replace(&str, &str)`: the new string.
    StrReplace {
        string: Place,
        from: LocalId,
        to: LocalId,
    },
    /// `from_bytes(&[u8])`: `Option<string>` (None on invalid UTF-8).
    StrFromBytes {
        src: LocalId,
    },
    /// `string::as_str()`: the borrowed fat view of an owned string.
    StrAsStr {
        string: Place,
    },
    /// `std::mem::size_of::<T>()`.
    SizeOf {
        ty: MirTy,
    },
    /// `std::mem::align_of::<T>()`.
    AlignOf {
        ty: MirTy,
    },
    /// `to_string()` (std::fmt) on a primitive operand local.
    ToString {
        value: LocalId,
    },
    /// Lambda-lifted closure object: heap `{fnptr, captures...}`.
    MakeClosure {
        func: usize,
        captures: Vec<LocalId>,
    },
    /// Extract capture `index` (1-based; 0 is the fn pointer) from a
    /// closure object local. `fields` is the full object layout.
    ClosureCap {
        obj: LocalId,
        index: usize,
        fields: Vec<MirTy>,
    },
    /// `Vec::map(f)`: new vector of `f(elem)` results.
    VecMap {
        vec: Place,
        closure: LocalId,
    },
    /// `Vec::filter(f)`: new vector of elements satisfying `f`.
    VecFilter {
        vec: Place,
        closure: LocalId,
    },
    /// `Vec::fold(init, f)`: left fold.
    VecFold {
        vec: Place,
        closure: LocalId,
        init: LocalId,
    },
    /// `Vec::sort_by(f)`: in-place sort with a comparator closure.
    VecSortBy {
        vec: Place,
        closure: LocalId,
    },
    /// `Mutex::new(v)` / `RwLock::new(v)`: allocate storage + lock.
    SyncNew {
        value: LocalId,
    },
    /// `Mutex::lock(&self)`: acquire and produce the guard aggregate.
    SyncLock {
        place: Place,
        write: bool,
    },
    /// `MutexGuard::get(&self)` / `get_mut`: the guarded `&T`/`&mut T`.
    GuardData {
        place: Place,
    },
    /// `MutexGuard::unlock(self)`: release the lock.
    GuardUnlock {
        place: Place,
        write: bool,
    },
    /// `AtomicInt::new(v)` / `AtomicBool::new(v)`: allocate storage.
    AtomicNew {
        value: LocalId,
    },
    /// `AtomicInt::load(&self, ordering)`.
    AtomicLoad {
        place: Place,
        ordering: LocalId,
    },
    /// `AtomicInt::store(&mut self, value, ordering)`.
    AtomicStore {
        place: Place,
        value: LocalId,
        ordering: LocalId,
    },
    /// `AtomicInt::fetch_add(&mut self, value, ordering)`.
    AtomicFetchAdd {
        place: Place,
        value: LocalId,
        ordering: LocalId,
    },
    /// `compare_exchange(&mut self, expected, new, ordering) -> (old, swapped)`.
    AtomicCompareExchange {
        place: Place,
        expected: LocalId,
        value: LocalId,
        ordering: LocalId,
    },
    /// `std::sync::channel(cap)`: `(Sender<T>, Receiver<T>)` pair.
    ChanNew {
        elem: MirTy,
        capacity: LocalId,
    },
    /// `Sender::send(&self, v) -> Result<(), T>`.
    ChanSend {
        sender: Place,
        value: LocalId,
    },
    /// `Receiver::recv(&self) -> Option<T>`.
    ChanRecv {
        receiver: Place,
    },
    /// `Sender::close` / `Receiver::close`.
    ChanClose {
        place: Place,
    },
    /// `std::thread::spawn(f)`: detached-into-handle thread.
    ThreadSpawn {
        closure: LocalId,
        /// The closure env owns its captures: the spawn adapter
        /// drops them (and frees the env) when the task finishes,
        /// and lowering suppressed the creator frame's own drops
        /// for those captures. Set only when the closure was built
        /// in the same function (capture types known to codegen);
        /// otherwise the creator frame's drops remain the only ones
        /// and the env itself leaks, as before.
        env_drop: bool,
    },
    /// `JoinHandle::join(self)`: result value.
    ThreadJoin {
        handle: Place,
    },
    /// `Nursery::new()`.
    NurseryNew {
        elem: MirTy,
    },
    /// `Nursery::spawn(&mut self, f)`: spawn + register with nursery.
    NurserySpawn {
        nursery: Place,
        closure: LocalId,
        /// See `ThreadSpawn::env_drop`.
        env_drop: bool,
    },
    /// `Nursery::join_all(&mut self) -> Vec<R>`.
    NurseryJoinAll {
        nursery: Place,
    },
    /// `Nursery::cancel(&mut self)`: set the flag, then join all.
    NurseryCancel {
        nursery: Place,
    },
    /// `Nursery::is_cancelled(&self) -> bool`.
    NurseryIsCancelled {
        nursery: Place,
    },
    /// `std::thread::sleep_ms(ms)`: block the current thread. The
    /// interpreter models it as a no-op (virtual time; outputs must
    /// not depend on elapsed wall time), native code calls
    /// `zyl_sleep_ms`.
    SleepMs {
        ms: LocalId,
    },
    /// Poll-mode readiness probes (stage 2): produced only by the
    /// poll transform (`suspend::poll_transform`), executed by the
    /// interpreter's poll scheduler. Codegen never sees them in
    /// practice (the transform is interp-only); arms there emit
    /// constants so the match stays total.
    /// `true` iff the joined task is done.
    TryJoin {
        handle: Place,
    },
    /// `true` iff a `ChanRecv` would not block (item, closed, or a
    /// forced wake from the scheduler).
    TryRecv {
        receiver: Place,
    },
    /// Virtual clock milliseconds (interp poll scheduler).
    NowMs,
    /// `Rc::new(v)`: allocate `[count | T]` block.
    RcNew {
        value: LocalId,
    },
    /// `Rc::clone(&self)`: increment the count.
    RcClone {
        place: Place,
    },
    /// `Rc::get(&self) -> &T`.
    RcData {
        place: Place,
    },
    /// `Rc::release(self)`: decrement; free at zero.
    RcRelease {
        place: Place,
    },
    Call {
        callee: Callee,
        args: Vec<LocalId>,
        ty: MirTy,
    },
    Tuple(Vec<LocalId>),
    Array(Vec<LocalId>),
    Struct {
        adt: zyl_sema::ty::AdtId,
        ty: MirTy,
        fields: Vec<LocalId>,
    },
    Variant {
        adt: zyl_sema::ty::AdtId,
        variant: usize,
        ty: MirTy,
        fields: Vec<LocalId>,
    },
    Range {
        start: LocalId,
        end: LocalId,
        inclusive: bool,
        elem: MirTy,
    },
    /// Unsizing cast: build a fat `dyn` pointer from a reference local
    /// (the concrete value's address) and a vtable index.
    DynCast {
        operand: LocalId,
        vtable: usize,
    },
    /// Heap-boxing cast: move the concrete `operand` value to the heap,
    /// producing `Box<self_ty>` — or `Box<dyn Trait>` (fat) when a vtable
    /// is present. `ty` is the destination `Box<...>` type.
    BoxCast {
        operand: LocalId,
        vtable: Option<usize>,
        self_ty: MirTy,
        ty: MirTy,
    },
    /// Indirect call through a `dyn` receiver's vtable. `args` excludes
    /// the receiver; `slot` indexes the trait's object-safe methods.
    CallDyn {
        recv: LocalId,
        slot: u32,
        args: Vec<LocalId>,
        ty: MirTy,
    },
}

impl fmt::Display for Rvalue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rvalue::Use(id) => write!(f, "_{}", id.0),
            Rvalue::Const(value) => write!(f, "const {value}"),
            Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked,
                ..
            } => {
                if *checked {
                    write!(f, "checked {} _{}, _{}", op.symbol(), lhs.0, rhs.0)
                } else {
                    write!(f, "{} _{}, _{}", op.symbol(), lhs.0, rhs.0)
                }
            }
            Rvalue::Unary { op, operand, .. } => {
                let sym = match op {
                    UnOp::Neg => "-",
                    UnOp::Not => "!",
                };
                write!(f, "{sym}_{}", operand.0)
            }
            Rvalue::Cast { operand, ty } => write!(f, "cast _{} as {ty}", operand.0),
            Rvalue::DynCast { operand, vtable } => {
                write!(f, "dyn_cast _{} as vtable {vtable}", operand.0)
            }
            Rvalue::BoxCast {
                operand,
                vtable,
                self_ty,
                ..
            } => match vtable {
                Some(vtable) => write!(f, "box_dyn _{} as vtable {vtable} ({self_ty})", operand.0),
                None => write!(f, "box _{} ({self_ty})", operand.0),
            },
            Rvalue::CallDyn {
                recv, slot, args, ..
            } => {
                write!(f, "call_dyn _{}.{slot}(", recv.0)?;
                for (index, arg) in args.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", arg.0)?;
                }
                write!(f, ")")
            }
            Rvalue::Ref { place, mutable } => {
                if *mutable {
                    write!(f, "&mut {place}")
                } else {
                    write!(f, "&{place}")
                }
            }
            Rvalue::Deref(place) => write!(f, "*{place}"),
            Rvalue::Field { place, index } => write!(f, "{place}.{index}"),
            Rvalue::Index { place, index } => write!(f, "{place}[_{}]", index.0),
            Rvalue::Len(place) => write!(f, "len {place}"),
            Rvalue::MakeSlice { place, .. } => write!(f, "slice {place}"),
            Rvalue::EnumTag(value) => write!(f, "tag _{}", value.0),
            Rvalue::EnumPayload {
                value,
                variant,
                index,
            } => {
                write!(f, "payload _{}.{variant}.{index}", value.0)
            }
            Rvalue::ArenaNew => write!(f, "arena_new"),
            Rvalue::ArenaAlloc { arena, value } => {
                write!(f, "arena_alloc(_{}, _{})", arena.0, value.0)
            }
            Rvalue::VecNew { elem } => write!(f, "vec_new({elem})"),
            Rvalue::VecPush { vec, value } => {
                write!(f, "vec_push({vec}, _{})", value.0)
            }
            Rvalue::VecPop { vec } => write!(f, "vec_pop({vec})"),
            Rvalue::VecWithLen {
                vec,
                len,
                drop_removed,
            } => {
                if *drop_removed {
                    write!(f, "vec_with_len({vec}, _{}, drop)", len.0)
                } else {
                    write!(f, "vec_with_len({vec}, _{})", len.0)
                }
            }
            Rvalue::VecGet { vec, index } => {
                write!(f, "vec_get({vec}, _{})", index.0)
            }
            Rvalue::VecExtend { vec, src } => {
                write!(f, "vec_extend({vec}, _{})", src.0)
            }
            Rvalue::MapNew { key, val } => write!(f, "map_new({key}, {val})"),
            Rvalue::MapInsert { map, key, value } => {
                write!(f, "map_insert({map}, _{}, _{})", key.0, value.0)
            }
            Rvalue::MapGet { map, key } => write!(f, "map_get({map}, _{})", key.0),
            Rvalue::MapRemove { map, key } => {
                write!(f, "map_remove({map}, _{})", key.0)
            }
            Rvalue::VecSlice { vec } => write!(f, "vec_slice({vec})"),
            Rvalue::VecSort { vec, cmp_fn } => match cmp_fn {
                Some(slot) => write!(f, "vec_sort_cmp({vec}, {slot})"),
                None => write!(f, "vec_sort({vec})"),
            },
            Rvalue::ArenaVecNew { arena, elem } => {
                write!(f, "arena_vec_new(_{}, {elem})", arena.0)
            }
            Rvalue::ArenaVecPush { vec, value } => {
                write!(f, "arena_vec_push({vec}, _{})", value.0)
            }
            Rvalue::ArenaVecPop { vec } => write!(f, "arena_vec_pop({vec})"),
            Rvalue::ArenaVecWithLen {
                vec,
                len,
                drop_removed,
            } => {
                if *drop_removed {
                    write!(f, "arena_vec_with_len({vec}, _{}, drop)", len.0)
                } else {
                    write!(f, "arena_vec_with_len({vec}, _{})", len.0)
                }
            }
            Rvalue::ArenaVecGet { vec, index } => {
                write!(f, "arena_vec_get({vec}, _{})", index.0)
            }
            Rvalue::EnvArgs => write!(f, "env_args()"),
            Rvalue::EnvVar { name } => write!(f, "env_var(_{})", name.0),
            Rvalue::StrPushChar { string, ch } => {
                write!(f, "str_push_char({string}, _{})", ch.0)
            }
            Rvalue::StrPushStr { string, src } => {
                write!(f, "str_push_str({string}, _{})", src.0)
            }
            Rvalue::StrChars { string } => write!(f, "str_chars({string})"),
            Rvalue::StrBytes { string } => write!(f, "str_bytes({string})"),
            Rvalue::StrSplit { string, sep } => {
                write!(f, "str_split({string}, _{})", sep.0)
            }
            Rvalue::StrTrim { string } => write!(f, "str_trim({string})"),
            Rvalue::StrFind { string, needle } => {
                write!(f, "str_find({string}, _{})", needle.0)
            }
            Rvalue::StrReplace { string, from, to } => {
                write!(f, "str_replace({string}, _{}, _{})", from.0, to.0)
            }
            Rvalue::StrFromBytes { src } => write!(f, "str_from_bytes(_{})", src.0),
            Rvalue::StrAsStr { string } => write!(f, "str_as_str({string})"),
            Rvalue::SizeOf { ty } => write!(f, "size_of({ty})"),
            Rvalue::AlignOf { ty } => write!(f, "align_of({ty})"),
            Rvalue::ToString { value } => write!(f, "to_string(_{})", value.0),
            Rvalue::MakeClosure { func, captures } => {
                write!(f, "make_closure({func}")?;
                for cap in captures {
                    write!(f, ", _{}", cap.0)?;
                }
                write!(f, ")")
            }
            Rvalue::ClosureCap { obj, index, fields } => {
                write!(f, "closure_cap(_{}, {}, [", obj.0, index)?;
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{field}")?;
                }
                write!(f, "])")
            }
            Rvalue::VecMap { vec, closure } => {
                write!(f, "vec_map({vec}, _{})", closure.0)
            }
            Rvalue::VecFilter { vec, closure } => {
                write!(f, "vec_filter({vec}, _{})", closure.0)
            }
            Rvalue::VecFold { vec, closure, init } => {
                write!(f, "vec_fold({vec}, _{}, _{})", closure.0, init.0)
            }
            Rvalue::VecSortBy { vec, closure } => {
                write!(f, "vec_sort_by({vec}, _{})", closure.0)
            }
            Rvalue::SyncNew { value } => write!(f, "sync_new(_{})", value.0),
            Rvalue::SyncLock { place, write } => {
                write!(
                    f,
                    "sync_lock{}({place})",
                    if *write { "_write" } else { "_read" }
                )
            }
            Rvalue::GuardData { place } => write!(f, "guard_data({place})"),
            Rvalue::GuardUnlock { place, write } => {
                write!(
                    f,
                    "guard_unlock{}({place})",
                    if *write { "_write" } else { "_read" }
                )
            }
            Rvalue::AtomicNew { value } => write!(f, "atomic_new(_{})", value.0),
            Rvalue::AtomicLoad { place, ordering } => {
                write!(f, "atomic_load({place}, _{})", ordering.0)
            }
            Rvalue::AtomicStore {
                place,
                value,
                ordering,
            } => write!(f, "atomic_store({place}, _{}, _{})", value.0, ordering.0),
            Rvalue::AtomicFetchAdd {
                place,
                value,
                ordering,
            } => write!(
                f,
                "atomic_fetch_add({place}, _{}, _{})",
                value.0, ordering.0
            ),
            Rvalue::AtomicCompareExchange {
                place,
                expected,
                value,
                ordering,
            } => write!(
                f,
                "atomic_cas({place}, _{}, _{}, _{})",
                expected.0, value.0, ordering.0
            ),
            Rvalue::ChanNew { elem, capacity } => {
                write!(f, "chan_new({elem}, _{})", capacity.0)
            }
            Rvalue::ChanSend { sender, value } => {
                write!(f, "chan_send({sender}, _{})", value.0)
            }
            Rvalue::ChanRecv { receiver } => write!(f, "chan_recv({receiver})"),
            Rvalue::ChanClose { place } => write!(f, "chan_close({place})"),
            Rvalue::ThreadSpawn { closure, env_drop } => {
                if *env_drop {
                    write!(f, "thread_spawn(_{}, env_drop)", closure.0)
                } else {
                    write!(f, "thread_spawn(_{})", closure.0)
                }
            }
            Rvalue::ThreadJoin { handle } => write!(f, "thread_join({handle})"),
            Rvalue::NurseryNew { elem } => write!(f, "nursery_new({elem})"),
            Rvalue::NurserySpawn {
                nursery,
                closure,
                env_drop,
            } => {
                if *env_drop {
                    write!(f, "nursery_spawn({nursery}, _{}, env_drop)", closure.0)
                } else {
                    write!(f, "nursery_spawn({nursery}, _{})", closure.0)
                }
            }
            Rvalue::NurseryJoinAll { nursery } => write!(f, "nursery_join_all({nursery})"),
            Rvalue::NurseryCancel { nursery } => write!(f, "nursery_cancel({nursery})"),
            Rvalue::NurseryIsCancelled { nursery } => {
                write!(f, "nursery_is_cancelled({nursery})")
            }
            Rvalue::SleepMs { ms } => write!(f, "sleep_ms(_{})", ms.0),
            Rvalue::TryJoin { handle } => write!(f, "try_join({handle})"),
            Rvalue::TryRecv { receiver } => write!(f, "try_recv({receiver})"),
            Rvalue::NowMs => write!(f, "now_ms()"),
            Rvalue::RcNew { value } => write!(f, "rc_new(_{})", value.0),
            Rvalue::RcClone { place } => write!(f, "rc_clone({place})"),
            Rvalue::RcData { place } => write!(f, "rc_data({place})"),
            Rvalue::RcRelease { place } => write!(f, "rc_release({place})"),
            Rvalue::Call { callee, args, .. } => {
                write!(f, "call {callee}(")?;
                for (index, arg) in args.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", arg.0)?;
                }
                write!(f, ")")
            }
            Rvalue::Tuple(elems) => {
                write!(f, "tuple(")?;
                for (index, elem) in elems.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", elem.0)?;
                }
                write!(f, ")")
            }
            Rvalue::Array(elems) => {
                write!(f, "array[")?;
                for (index, elem) in elems.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", elem.0)?;
                }
                write!(f, "]")
            }
            Rvalue::Struct { adt, fields, .. } => {
                write!(f, "struct {}(", adt.0)?;
                for (index, field) in fields.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", field.0)?;
                }
                write!(f, ")")
            }
            Rvalue::Variant {
                adt,
                variant,
                fields,
                ..
            } => {
                write!(f, "variant {}.{}(", adt.0, variant)?;
                for (index, field) in fields.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "_{}", field.0)?;
                }
                write!(f, ")")
            }
            Rvalue::Range {
                start,
                end,
                inclusive,
                ..
            } => {
                write!(
                    f,
                    "range _{}{} _{}",
                    start.0,
                    if *inclusive { "..=" } else { ".." },
                    end.0
                )
            }
        }
    }
}
