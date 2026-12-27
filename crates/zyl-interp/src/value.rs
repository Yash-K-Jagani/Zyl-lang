//! Interpreter values. Aggregates share cells (`Rc<RefCell<…>>`) so
//! field/index assignment through places behaves like memory.

use std::cell::RefCell;
use std::rc::Rc;

use crate::map::MapData;
use zyl_mir::{MirTy, Program};
use zyl_sema::ty::AdtId;

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Bool(bool),
    /// Integer/char bits, width given by the owning local's type.
    Int(u128),
    Float(f64),
    Char(char),
    Str(String),
    Ref(Rc<RefCell<Value>>),
    /// Lambda-lifted closure object: synthetic function plus captures
    /// (by value; `&mut` captures share their cells). `capture_tys`
    /// parallels `captures` (recorded at `MakeClosure`, where the
    /// creator function's locals are typed) so a spawned task can
    /// drop its env captures when it finishes.
    Closure {
        func: usize,
        captures: Vec<Value>,
        capture_tys: Vec<MirTy>,
    },
    /// A bump arena's contents; allocations are `Ref` cells also kept here
    /// so the block can free them wholesale at exit.
    Arena(Rc<RefCell<Vec<Value>>>),
    Array(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<MapData>>),
    Slice {
        data: Rc<RefCell<Vec<Value>>>,
        start: usize,
        len: usize,
    },
    Struct {
        adt: AdtId,
        fields: Rc<RefCell<Vec<Value>>>,
    },
    Tuple(Rc<RefCell<Vec<Value>>>),
    Enum {
        adt: AdtId,
        variant: usize,
        fields: Rc<RefCell<Vec<Value>>>,
    },
    Range {
        start: u128,
        end: u128,
        inclusive: bool,
        elem: MirTy,
    },
    /// A trait object: the concrete value's cell plus a vtable index
    /// into `Program::vtables`.
    Dyn {
        data: Rc<RefCell<Value>>,
        vtable: usize,
    },
}

impl Value {
    pub fn int(bits: u128) -> Self {
        Value::Int(bits)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    pub fn len(&self) -> Option<usize> {
        match self {
            Value::Array(data) => Some(data.borrow().len()),
            Value::Map(data) => Some(data.borrow().len()),
            Value::Slice { len, .. } => Some(*len),
            Value::Str(text) => Some(text.len()),
            _ => None,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Value::Unit => "unit",
            Value::Bool(_) => "bool",
            Value::Int(_) => "integer",
            Value::Float(_) => "float",
            Value::Char(_) => "char",
            Value::Str(_) => "string",
            Value::Ref(_) => "reference",
            Value::Closure { .. } => "closure",
            Value::Arena(_) => "arena",
            Value::Array(_) => "array",
            Value::Map(_) => "map",
            Value::Slice { .. } => "slice",
            Value::Struct { .. } => "struct",
            Value::Tuple(_) => "tuple",
            Value::Enum { .. } => "enum",
            Value::Range { .. } => "range",
            Value::Dyn { .. } => "trait object",
        }
    }
}

pub fn default_value(program: &Program, ty: &MirTy, depth: usize) -> Value {
    if depth > 32 {
        return Value::Unit;
    }
    match ty {
        MirTy::Bool => Value::Bool(false),
        MirTy::Float | MirTy::F32 => Value::Float(0.0),
        MirTy::Char => Value::Char('\0'),
        MirTy::Str | MirTy::String => Value::Str(String::new()),
        MirTy::Unit | MirTy::Never | MirTy::Error | MirTy::Fn(..) => Value::Unit,
        MirTy::Tuple(elems) => Value::Tuple(Rc::new(RefCell::new(
            elems
                .iter()
                .map(|elem| default_value(program, elem, depth + 1))
                .collect(),
        ))),
        MirTy::Array(elem, count) => {
            let count = (*count).min(1_000_000) as usize;
            Value::Array(Rc::new(RefCell::new(
                (0..count)
                    .map(|_| default_value(program, elem, depth + 1))
                    .collect(),
            )))
        }
        MirTy::Slice(_) => Value::Slice {
            data: Rc::new(RefCell::new(Vec::new())),
            start: 0,
            len: 0,
        },
        MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => Value::Ref(Rc::new(
            RefCell::new(default_value(program, inner, depth + 1)),
        )),
        MirTy::Adt { id, args, .. } => {
            let Some(def) = program.adt(*id) else {
                return Value::Unit;
            };
            match def.kind {
                zyl_mir::AdtKind::Struct => Value::Struct {
                    adt: *id,
                    fields: Rc::new(RefCell::new(
                        Program::instantiate(&def.fields, args)
                            .iter()
                            .map(|field_ty| default_value(program, field_ty, depth + 1))
                            .collect(),
                    )),
                },
                zyl_mir::AdtKind::Enum => {
                    let fields = def
                        .variants
                        .first()
                        .map(|variant| {
                            Program::instantiate(&variant.fields, args)
                                .iter()
                                .map(|field_ty| default_value(program, field_ty, depth + 1))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    Value::Enum {
                        adt: *id,
                        variant: 0,
                        fields: Rc::new(RefCell::new(fields)),
                    }
                }
                zyl_mir::AdtKind::Opaque => {
                    if def.name == "Range" {
                        Value::Range {
                            start: 0,
                            end: 0,
                            inclusive: false,
                            elem: args.first().cloned().unwrap_or(MirTy::Int),
                        }
                    } else if def.name == "Map" {
                        Value::Map(Rc::new(RefCell::new(MapData::new())))
                    } else if def.name == "Vec" || def.name == "ArenaVec" {
                        Value::Array(Rc::new(RefCell::new(Vec::new())))
                    } else {
                        Value::Struct {
                            adt: *id,
                            fields: Rc::new(RefCell::new(Vec::new())),
                        }
                    }
                }
            }
        }
        _ => Value::Int(0),
    }
}
