//! Basic blocks, functions and programs: the MIR graph shape.

use std::fmt;

use zyl_common::Span;
use zyl_sema::ty::AdtId;

use crate::place::{LocalDef, LocalId, Place};
use crate::rvalue::{Callee, Rvalue};
use crate::ty::{MirTy, PayloadTy};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BlockId(pub u32);

#[derive(Clone, PartialEq, Debug)]
pub enum Stmt {
    Assign {
        place: Place,
        value: Rvalue,
        span: Span,
    },
    /// Stub until Phase 5 owns drops; kept so lowering is total.
    Drop {
        place: Place,
        span: Span,
    },
    /// Free every allocation in the arena held by `local`, wholesale.
    FreeArena {
        local: LocalId,
        span: Span,
    },
    /// Runtime contract check (`check`/`strict` levels): if `cond` is
    /// false, panic with `message` at `span`.
    ContractCheck {
        cond: LocalId,
        message: String,
        span: Span,
    },
    /// A contract clause the prover discharged at lowering: `cond`
    /// is known true. No runtime check runs; the range analysis
    /// refines state from it exactly like a passed `ContractCheck`
    /// (loop invariants feed elision even when proved).
    Assume {
        cond: LocalId,
        span: Span,
    },
    Nop {
        span: Span,
    },
}

impl fmt::Display for Stmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stmt::Assign { place, value, .. } => write!(f, "{place} = {value}"),
            Stmt::Drop { place, .. } => write!(f, "drop {place}"),
            Stmt::FreeArena { local, .. } => write!(f, "free_arena _{}", local.0),
            Stmt::ContractCheck { cond, message, .. } => {
                write!(f, "contract_check _{cond} {message:?}", cond = cond.0)
            }
            Stmt::Assume { cond, .. } => write!(f, "assume _{}", cond.0),
            Stmt::Nop { .. } => write!(f, "nop"),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Terminator {
    Goto(BlockId),
    /// Integer/bool/tag dispatch.
    Switch {
        value: LocalId,
        cases: Vec<(i128, BlockId)>,
        default: BlockId,
    },
    Return(Option<LocalId>),
    Unreachable,
}

impl fmt::Display for Terminator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Terminator::Goto(target) => write!(f, "goto bb{}", target.0),
            Terminator::Switch {
                value,
                cases,
                default,
            } => {
                write!(f, "switch _{}", value.0)?;
                for (case, target) in cases {
                    write!(f, ", {case} -> bb{}", target.0)?;
                }
                write!(f, ", default -> bb{}", default.0)
            }
            Terminator::Return(Some(local)) => write!(f, "return _{}", local.0),
            Terminator::Return(None) => write!(f, "return"),
            Terminator::Unreachable => write!(f, "unreachable"),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct BasicBlock {
    pub id: BlockId,
    pub stmts: Vec<Stmt>,
    pub terminator: Option<Terminator>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ParamKind {
    Normal,
    SelfValue,
    SelfRef,
    SelfMutRef,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Param {
    pub local: LocalId,
    pub name: String,
    pub ty: MirTy,
    pub kind: ParamKind,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Function {
    pub name: String,
    /// Deterministic symbol: `crate.module.fn`, methods
    /// `crate.module.Type.method`; the entry point is `zyl_main`.
    pub symbol: String,
    pub params: Vec<Param>,
    pub ret: MirTy,
    pub locals: Vec<LocalDef>,
    pub blocks: Vec<BasicBlock>,
    pub entry: BlockId,
    pub self_adt: Option<AdtId>,
    pub span: Span,
    /// A foreign declaration: `symbol` is the external link name and there
    /// are no basic blocks; codegen emits a declaration, never a body.
    pub is_extern: bool,
}

impl Function {
    pub fn block(&self, id: BlockId) -> &BasicBlock {
        &self.blocks[id.0 as usize]
    }

    pub fn local(&self, id: LocalId) -> Option<&LocalDef> {
        self.locals.get(id.0 as usize)
    }

    pub fn local_ty(&self, id: LocalId) -> MirTy {
        self.local(id)
            .map(|def| def.ty.clone())
            .unwrap_or(MirTy::Error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdtKind {
    Struct,
    Enum,
    Opaque,
}

#[derive(Clone, PartialEq, Debug)]
pub struct FieldDef {
    pub name: String,
    pub ty: MirTy,
    pub payload: Option<PayloadTy>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct VariantDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct AdtDef {
    pub id: AdtId,
    pub name: String,
    /// Display path segments, e.g. ["a", "b"] for crate::a::b::Name.
    pub module_path: Vec<String>,
    pub kind: AdtKind,
    pub generic_params: usize,
    pub prelude: bool,
    pub fields: Vec<FieldDef>,
    pub variants: Vec<VariantDef>,
}

impl AdtDef {
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| field.name == name)
    }

    pub fn variant_index(&self, name: &str) -> Option<usize> {
        self.variants
            .iter()
            .position(|variant| variant.name == name)
    }
}

/// One vtable: the method table of a trait for one concrete self type.
/// `slots[i]` is the function implementing the i-th object-safe trait
/// method (declaration order) for `self_ty`. `drop_fn` is the instance
/// slot of the concrete type's `Drop` implementation (prelude trait,
/// `&mut self`), when it has one; it is emitted ahead of the method
/// slots in the codegen global (header: drop, size, align) so dropping
/// a trait object can run the destructor and free the allocation
/// without knowing the concrete type statically.
#[derive(Clone, PartialEq, Debug)]
pub struct VTableDef {
    pub trait_id: zyl_sema::ty::TraitId,
    pub trait_name: String,
    pub self_ty: MirTy,
    pub slots: Vec<usize>,
    pub drop_fn: Option<usize>,
}

/// Layout of one poll-transformed async fn's heap state struct
/// (see `suspend::poll_transform`): captures first, then the
/// discriminant, result slot, sleep deadline, and live-across
/// locals. Keyed by function index in `Program::poll_infos`.
#[derive(Clone, PartialEq, Debug)]
pub struct PollInfo {
    pub state_adt: AdtId,
    pub disc_field: usize,
    pub result_field: usize,
    pub deadline_field: usize,
    /// Number of leading capture fields.
    pub captures: usize,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Program {
    pub adts: Vec<AdtDef>,
    pub functions: Vec<Function>,
    /// Index of the user's `main` function, if any.
    pub entry: Option<usize>,
    /// Trait-object vtables created by `dyn` casts during lowering.
    pub vtables: Vec<VTableDef>,
    /// Poll-transform metadata by function index (interp-only
    /// transform; empty for native/JIT programs).
    pub poll_infos: std::collections::HashMap<usize, PollInfo>,
}

impl Program {
    pub fn adt(&self, id: AdtId) -> Option<&AdtDef> {
        self.adts.iter().find(|adt| adt.id == id)
    }

    pub fn adt_mut(&mut self, id: AdtId) -> Option<&mut AdtDef> {
        self.adts.iter_mut().find(|adt| adt.id == id)
    }

    pub fn function(&self, index: usize) -> &Function {
        &self.functions[index]
    }

    pub fn find_function(&self, symbol: &str) -> Option<usize> {
        self.functions.iter().position(|func| func.symbol == symbol)
    }

    /// Whether the entry-reachable program reads stdin. The interpreter
    /// eagerly fills its input buffer, so callers use this to avoid
    /// blocking print-only programs on an interactive or still-open stdin.
    pub fn reads_stdin(&self) -> bool {
        let Some(entry) = self.entry else {
            return false;
        };
        let mut seen = vec![false; self.functions.len()];
        let mut stack = vec![entry];
        let mut dyn_expanded = false;
        while let Some(index) = stack.pop() {
            if index >= self.functions.len() || seen[index] {
                continue;
            }
            seen[index] = true;
            for block in &self.functions[index].blocks {
                for stmt in &block.stmts {
                    let Stmt::Assign { value, .. } = stmt else {
                        continue;
                    };
                    match value {
                        Rvalue::Call { callee, .. } => match callee {
                            Callee::ReadLine
                            | Callee::ReadInts
                            | Callee::ReadBytes
                            | Callee::ReadText => return true,
                            Callee::Fn(next) => stack.push(*next),
                            _ => {}
                        },
                        Rvalue::MakeClosure { func, .. } => stack.push(*func),
                        Rvalue::VecSort {
                            cmp_fn: Some(func), ..
                        } => stack.push(*func),
                        Rvalue::CallDyn { .. } if !dyn_expanded => {
                            // An indirect call can reach any instantiated
                            // trait method or drop implementation.
                            dyn_expanded = true;
                            for vtable in &self.vtables {
                                stack.extend(vtable.slots.iter().copied());
                                if let Some(drop_fn) = vtable.drop_fn {
                                    stack.push(drop_fn);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        false
    }

    /// Instantiate a payload list against whole-type generic arguments.
    pub fn instantiate(fields: &[FieldDef], args: &[MirTy]) -> Vec<MirTy> {
        fields
            .iter()
            .map(|field| match &field.payload {
                Some(payload) => payload.instantiate(args),
                None => field.ty.clone(),
            })
            .collect()
    }
}
