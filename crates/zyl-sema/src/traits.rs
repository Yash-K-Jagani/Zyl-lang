//! Trait registry helpers: dispatch lookup and coherence.
//!
//! Traits are monomorphized like generic items: an `impl Trait for Type`
//! contributes its methods to the type's dispatch table, and a call site
//! records the concrete function to call. `dyn` adds a vtable on top of
//! the same table; nothing here constructs one.

use std::collections::HashMap;

use zyl_common::{Diagnostic, Span};

use crate::check::{Checker, GenericBound, MethodLookup, TraitId, TraitImpl};
use crate::intern::TyId;
use crate::ty::{AdtId, Ty};

impl<'g> Checker<'g> {
    pub fn trait_name(&self, id: TraitId) -> &str {
        &self.traits[id.0 as usize].name
    }

    /// The trait's declaration of `name`, whether required or defaulted.
    pub fn trait_method_named(&self, id: TraitId, name: &str) -> Option<usize> {
        self.traits[id.0 as usize]
            .methods
            .iter()
            .copied()
            .find(|fn_id| self.fns[*fn_id].name == name)
    }

    /// `name` in this trait or any of its transitive supertraits.
    pub fn trait_method_in_chain(&self, id: TraitId, name: &str) -> Option<usize> {
        if let Some(fn_id) = self.trait_method_named(id, name) {
            return Some(fn_id);
        }
        for supertrait in self.traits[id.0 as usize].supertraits.clone() {
            if let Some(fn_id) = self.trait_method_in_chain(supertrait, name) {
                return Some(fn_id);
            }
        }
        None
    }

    /// Object safety, part 1 (checked at each `dyn` use): a trait with a
    /// generic method cannot be a trait object (`E3018`, once per method).
    pub fn check_dyn_generic_methods(&mut self, trait_id: TraitId, span: Span) {
        let trait_name = self.trait_name(trait_id).to_string();
        let methods = self.traits[trait_id.0 as usize].methods.clone();
        for fn_id in methods {
            let def = self.fns[fn_id].clone();
            if def.generic_params.is_empty() {
                continue;
            }
            if !self
                .dyn_safety_reported
                .insert((trait_id.0, def.name.clone()))
            {
                continue;
            }
            self.diagnostics.push(
                Diagnostic::error(
                    "E3018",
                    format!(
                        "trait `{trait_name}` is not object-safe: method `{}` is generic",
                        def.name
                    ),
                    span,
                )
                .with_primary_label("generic method in trait object")
                .with_help("remove the method's type parameters, or dispatch statically"),
            );
        }
    }

    /// Object safety, part 2 (checked after signatures resolve): an
    /// associated function (no `self` receiver) returning `Self`, or a
    /// method taking `self` by value (an implicit `Sized` requirement),
    /// cannot be called through a vtable (`E3018`).
    pub fn check_dyn_object_safety(&mut self) {
        let used: Vec<TraitId> = self.used_dyn_traits.iter().copied().collect();
        for trait_id in used {
            let trait_name = self.trait_name(trait_id).to_string();
            let methods = self.traits[trait_id.0 as usize].methods.clone();
            for fn_id in methods {
                let def = &self.fns[fn_id];
                let receiver_kind = def.sig.params.first().map(|param| param.kind);
                if receiver_kind == Some(crate::check::ParamKind::SelfValue) {
                    if self
                        .dyn_safety_reported
                        .insert((trait_id.0, def.name.clone()))
                    {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E3018",
                                format!(
                                    "trait `{trait_name}` is not object-safe: method `{}` takes `self` by value",
                                    def.name
                                ),
                                def.name_span,
                            )
                            .with_primary_label("by-value receiver in trait object")
                            .with_help(
                                "take `&self` or `&mut self`, or dispatch statically",
                            ),
                        );
                    }
                    continue;
                }
                let has_receiver = receiver_kind.is_some_and(|kind| {
                    matches!(
                        kind,
                        crate::check::ParamKind::SelfRef | crate::check::ParamKind::SelfMutRef
                    )
                });
                if has_receiver {
                    continue;
                }
                let returns_self = matches!(self.interner.get(def.sig.ret), Ty::Param(0));
                if !returns_self {
                    continue;
                }
                if !self
                    .dyn_safety_reported
                    .insert((trait_id.0, def.name.clone()))
                {
                    continue;
                }
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3018",
                        format!(
                            "trait `{trait_name}` is not object-safe: method `{}` returns `Self` without a receiver",
                            def.name
                        ),
                        def.name_span,
                    )
                    .with_primary_label("associated function returning `Self`")
                    .with_help("give the method a receiver, or dispatch statically"),
                );
            }
        }
    }

    /// The object-safe method chain of a trait, in vtable slot order:
    /// the trait's own non-generic methods in declaration order, then
    /// each supertrait's, deduplicated by name (first wins).
    pub fn dyn_slots(&self, trait_id: TraitId) -> Vec<usize> {
        fn collect(
            checker: &Checker<'_>,
            id: TraitId,
            seen: &mut Vec<String>,
            out: &mut Vec<usize>,
        ) {
            for fn_id in checker.traits[id.0 as usize].methods.clone() {
                let def = &checker.fns[fn_id];
                if !def.generic_params.is_empty() || seen.contains(&def.name) {
                    continue;
                }
                seen.push(def.name.clone());
                out.push(fn_id);
            }
            for supertrait in checker.traits[id.0 as usize].supertraits.clone() {
                collect(checker, supertrait, seen, out);
            }
        }
        let mut out: Vec<usize> = Vec::new();
        collect(self, trait_id, &mut Vec::new(), &mut out);
        out
    }

    /// The impl (or bound declaration) providing operator `method` of
    /// prelude trait `trait_name` for `lhs_ty`, if any. Used by binary
    /// operator checking: inherent methods named like operators do not
    /// count — the prelude trait must be implemented.
    pub fn operator_impl_fn(
        &mut self,
        lhs_ty: TyId,
        trait_name: &str,
        method: &str,
    ) -> Option<usize> {
        let trait_id = self.prelude_traits.get(trait_name).copied()?;
        let bare = match self.interner.get(lhs_ty).clone() {
            Ty::Ref { inner, .. } => inner,
            _ => lhs_ty,
        };
        if let Ty::Param(index) = self.interner.get(bare).clone() {
            let current = self.current_fn?;
            let mut candidates = self.fns[current].bounds.clone();
            if let Some(owner_trait) = self.fns[current].trait_id {
                candidates.extend(self.traits[owner_trait.0 as usize].bounds.iter().cloned());
            }
            if candidates
                .iter()
                .any(|bound| bound.param == index && bound.trait_id == trait_id)
            {
                return self.trait_method_named(trait_id, method);
            }
            return None;
        }
        match self.lookup_method(lhs_ty, method) {
            MethodLookup::Found { fn_id, trait_impl } => {
                if trait_impl.is_some() && self.fns[fn_id].trait_id == Some(trait_id) {
                    Some(fn_id)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The matching impl of prelude trait `trait_name` for `ty`, with its
    /// trait arguments substituted by the receiver bindings.
    pub fn trait_impl_args(&mut self, trait_name: &str, ty: TyId) -> Option<Vec<TyId>> {
        let trait_id = self.prelude_traits.get(trait_name).copied()?;
        let bare = match self.interner.get(ty).clone() {
            Ty::Ref { inner, .. } => inner,
            _ => ty,
        };
        let impls = self.trait_impls.clone();
        for imp in &impls {
            if imp.trait_id != trait_id {
                continue;
            }
            let mut subs: HashMap<u32, TyId> = HashMap::new();
            if !self.strict_unify(imp.self_ty, bare, &mut subs) {
                continue;
            }
            if !imp
                .generic_params
                .iter()
                .enumerate()
                .all(|(index, _)| subs.contains_key(&(index as u32)))
            {
                continue;
            }
            return Some(
                imp.trait_args
                    .iter()
                    .map(|arg| self.substitute(*arg, &subs))
                    .collect(),
            );
        }
        None
    }

    /// Whether a trait method has a body (a default method).
    pub fn trait_method_has_default(&self, fn_id: usize) -> bool {
        let def = &self.fns[fn_id];
        crate::syntax::first_child_of_kind(
            self.tree_of(def.module),
            def.node,
            zyl_parser::NodeKind::Block,
        )
        .is_some()
    }

    /// Every function callable as `receiver.method()` for an ADT receiver:
    /// inherent methods first, then trait impls for that type, then the
    /// traits' default methods.
    pub fn method_fns_for_adt(&self, adt: AdtId) -> Vec<usize> {
        let mut out: Vec<usize> = self.inherent_methods.get(&adt).cloned().unwrap_or_default();
        for imp in &self.trait_impls {
            if adt_head(self, imp.self_ty) != Some(adt) {
                continue;
            }
            out.extend(imp.methods.values().copied());
            out.extend(self.traits[imp.trait_id.0 as usize].methods.iter().copied());
        }
        out
    }

    /// Resolve a method call by receiver type and name.
    pub fn lookup_method(&mut self, recv_ty: TyId, name: &str) -> MethodLookup {
        let mut recv = recv_ty;
        // Autoderef: peel `&T` and `Box<Concrete>` (not `Box<dyn>`,
        // which dispatches through the vtable before reaching here).
        loop {
            match self.interner.get(recv).clone() {
                Ty::Ref { inner, .. } => recv = inner,
                Ty::Adt(id, args)
                    if Some(id) == self.prelude.get("Box").copied()
                        && args.len() == 1
                        && !matches!(self.interner.get(args[0]), Ty::Dyn(..)) =>
                {
                    recv = args[0];
                }
                _ => break,
            }
        }
        // Inherent methods always win; there is no overloading between
        // them and trait methods.
        if let Ty::Adt(adt, _) = self.interner.get(recv).clone()
            && let Some(methods) = self.inherent_methods.get(&adt).cloned()
        {
            for fn_id in methods {
                if self.fns[fn_id].name == name {
                    return MethodLookup::Found {
                        fn_id,
                        trait_impl: None,
                    };
                }
            }
        }
        let mut matches: Vec<(usize, usize)> = Vec::new();
        let mut traits: Vec<String> = Vec::new();
        for index in 0..self.trait_impls.len() {
            let imp = self.trait_impls[index].clone();
            if !self.impl_matches(&imp, recv) {
                continue;
            }
            let fn_id = imp
                .methods
                .get(name)
                .copied()
                .or_else(|| self.trait_method_named(imp.trait_id, name));
            let Some(fn_id) = fn_id else {
                continue;
            };
            if matches.iter().any(|(existing, _)| *existing == fn_id) {
                continue;
            }
            matches.push((fn_id, index));
            traits.push(self.trait_name(imp.trait_id).to_string());
        }
        match matches.len() {
            0 => MethodLookup::Missing,
            1 => MethodLookup::Found {
                fn_id: matches[0].0,
                trait_impl: Some(matches[0].1),
            },
            _ => MethodLookup::Ambiguous(traits),
        }
    }

    /// Whether `recv` is covered by this impl's self-type template.
    fn impl_matches(&mut self, imp: &TraitImpl, recv: TyId) -> bool {
        let mut subs: HashMap<u32, TyId> = HashMap::new();
        if !self.strict_unify(imp.self_ty, recv, &mut subs) {
            return false;
        }
        // Every impl parameter must be bound by the self type; a parametric
        // impl that binds nothing cannot be chosen unambiguously.
        imp.generic_params
            .iter()
            .enumerate()
            .all(|(index, _)| subs.contains_key(&(index as u32)))
    }

    /// Whether `ty` satisfies `trait_id` (with the given trait arguments):
    /// some impl covers it, and that impl's own bounds hold. A bare type
    /// parameter is satisfied only when the function/trait currently being
    /// checked declares the same bound on it.
    pub fn bound_satisfied(
        &mut self,
        trait_id: TraitId,
        trait_args: &[TyId],
        ty: TyId,
        depth: u32,
    ) -> bool {
        if self.is_error_ty(ty) {
            return true;
        }
        if depth > 8 {
            return false;
        }
        if let Ty::Param(index) = self.interner.get(ty).clone() {
            let Some(current) = self.current_fn else {
                return false;
            };
            let mut candidates = self.fns[current].bounds.clone();
            if let Some(owner_trait) = self.fns[current].trait_id {
                candidates.extend(self.traits[owner_trait.0 as usize].bounds.iter().cloned());
            }
            return candidates.iter().any(|bound| {
                bound.param == index
                    && bound.trait_id == trait_id
                    && bound.trait_args.len() == trait_args.len()
                    && bound
                        .trait_args
                        .iter()
                        .zip(trait_args.iter())
                        .all(|(expected, actual)| expected == actual)
            });
        }
        if let Ty::Ref { inner, .. } = self.interner.get(ty).clone() {
            return self.bound_satisfied(trait_id, trait_args, inner, depth + 1);
        }
        // Primitive types implement Eq/Ord by builtin (their operators
        // never dispatch through trait impls).
        {
            let eq_id = self.prelude_traits.get("Eq").copied();
            let ord_id = self.prelude_traits.get("Ord").copied();
            if Some(trait_id) == eq_id || Some(trait_id) == ord_id {
                let bare = self.interner.get(ty).clone();
                if bare.is_numeric() || matches!(bare, Ty::Bool | Ty::Char | Ty::String) {
                    return true;
                }
            }
        }
        let impls = self.trait_impls.clone();
        for imp in &impls {
            if imp.trait_id != trait_id {
                continue;
            }
            let mut subs: HashMap<u32, TyId> = HashMap::new();
            if !self.strict_unify(imp.self_ty, ty, &mut subs) {
                continue;
            }
            if !imp
                .generic_params
                .iter()
                .enumerate()
                .all(|(index, _)| subs.contains_key(&(index as u32)))
            {
                continue;
            }
            if !imp.trait_args.is_empty() && !trait_args.is_empty() {
                let imp_args: Vec<TyId> = imp
                    .trait_args
                    .iter()
                    .map(|arg| self.substitute(*arg, &subs))
                    .collect();
                if imp_args != trait_args {
                    continue;
                }
            }
            let mut ok = true;
            for bound in &imp.bounds {
                let param_ty = self.interner.intern(Ty::Param(bound.param));
                let bound_ty = self.substitute(param_ty, &subs);
                let bound_args: Vec<TyId> = bound
                    .trait_args
                    .iter()
                    .map(|arg| self.substitute(*arg, &subs))
                    .collect();
                if !self.bound_satisfied(bound.trait_id, &bound_args, bound_ty, depth + 1) {
                    ok = false;
                    break;
                }
            }
            if ok {
                return true;
            }
        }
        false
    }

    /// Check every bound in `bounds` against the substitutions `subs`
    /// (parameter index → actual type), reporting `E3013` for failures.
    pub fn enforce_bounds(
        &mut self,
        bounds: &[GenericBound],
        subs: &HashMap<u32, TyId>,
        span: Span,
    ) {
        for bound in bounds.iter().cloned() {
            let Some(arg_ty) = subs.get(&bound.param).copied() else {
                continue;
            };
            if self.is_error_ty(arg_ty) {
                continue;
            }
            let required_args: Vec<TyId> = bound
                .trait_args
                .iter()
                .map(|arg| self.substitute(*arg, subs))
                .collect();
            if !self.bound_satisfied(bound.trait_id, &required_args, arg_ty, 0) {
                let trait_name = self.trait_name(bound.trait_id).to_string();
                let ty_name = self.ty_name(arg_ty);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3013",
                        format!("`{ty_name}` does not implement bound `{trait_name}`"),
                        span,
                    )
                    .with_primary_label("bound not satisfied")
                    .with_help(format!(
                        "implement `{trait_name}` for `{ty_name}`, or add the bound where `{ty_name}` is declared"
                    )),
                );
            }
        }
    }

    /// Bounds applying to a call of `fn_id`: the function's own (plus, for
    /// inherent methods, its impl's copied bounds) and, for trait methods,
    /// the containing impl's bounds.
    pub fn check_call_bounds(&mut self, fn_id: usize, subs: &HashMap<u32, TyId>, span: Span) {
        let mut bounds = self.fns[fn_id].bounds.clone();
        if let Some(imp) = self
            .trait_impls
            .iter()
            .find(|imp| imp.methods.values().any(|method| *method == fn_id))
            .cloned()
        {
            bounds.extend(imp.bounds.iter().cloned());
        }
        self.enforce_bounds(&bounds, subs, span);
    }

    /// Structural unification that reports mismatch instead of ignoring it.
    pub fn strict_unify(&mut self, formal: TyId, arg: TyId, subs: &mut HashMap<u32, TyId>) -> bool {
        if self.is_error_ty(arg) {
            return false;
        }
        let formal_ty = self.interner.get(formal).clone();
        let arg_ty = self.interner.get(arg).clone();
        match (formal_ty, arg_ty) {
            (Ty::Param(index), _) => match subs.get(&index).copied() {
                Some(existing) => self.strict_unify(existing, arg, subs),
                None => {
                    subs.insert(index, arg);
                    true
                }
            },
            (Ty::Adt(fid, fargs), Ty::Adt(aid, aargs))
                if fid == aid && fargs.len() == aargs.len() =>
            {
                fargs
                    .iter()
                    .zip(aargs.iter())
                    .all(|(f, a)| self.strict_unify(*f, *a, subs))
            }
            (Ty::Tuple(felems), Ty::Tuple(aelems)) if felems.len() == aelems.len() => felems
                .iter()
                .zip(aelems.iter())
                .all(|(f, a)| self.strict_unify(*f, *a, subs)),
            (Ty::Array(felem, fcount), Ty::Array(aelem, acount)) if fcount == acount => {
                self.strict_unify(felem, aelem, subs)
            }
            (Ty::Slice(felem), Ty::Slice(aelem)) => self.strict_unify(felem, aelem, subs),
            (Ty::Ref { inner: f, .. }, Ty::Ref { inner: a, .. })
            | (Ty::RawPtr { inner: f, .. }, Ty::RawPtr { inner: a, .. }) => {
                self.strict_unify(f, a, subs)
            }
            (Ty::Fn(fparams, fret), Ty::Fn(aparams, aret)) if fparams.len() == aparams.len() => {
                fparams
                    .iter()
                    .zip(aparams.iter())
                    .all(|(f, a)| self.strict_unify(*f, *a, subs))
                    && self.strict_unify(fret, aret, subs)
            }
            (formal, arg) => formal == arg,
        }
    }

    /// Two impls of the same trait may not overlap. Concrete types are
    /// compared exactly; any parametric impl overlaps every impl with the
    /// same head type.
    pub fn impls_overlap(&self, left: TyId, right: TyId) -> bool {
        let left_params = self.mentions_params(left);
        let right_params = self.mentions_params(right);
        if !left_params && !right_params {
            return left == right;
        }
        match (adt_head(self, left), adt_head(self, right)) {
            (Some(a), Some(b)) => a == b,
            _ => left == right,
        }
    }

    /// Whether a type mentions a type parameter anywhere.
    pub fn mentions_params(&self, ty: TyId) -> bool {
        match self.interner.get(ty) {
            Ty::Param(_) => true,
            Ty::Tuple(elems) => elems.iter().any(|elem| self.mentions_params(*elem)),
            Ty::Array(elem, _) | Ty::Slice(elem) => self.mentions_params(*elem),
            Ty::Ref { inner, .. } | Ty::RawPtr { inner, .. } => self.mentions_params(*inner),
            Ty::Adt(_, args) | Ty::Dyn(_, args) => {
                args.iter().any(|arg| self.mentions_params(*arg))
            }
            Ty::Fn(params, ret) => {
                params.iter().any(|param| self.mentions_params(*param))
                    || self.mentions_params(*ret)
            }
            _ => false,
        }
    }
}

pub fn adt_head(checker: &Checker<'_>, ty: TyId) -> Option<AdtId> {
    match checker.interner.get(ty) {
        Ty::Adt(id, _) => Some(*id),
        Ty::Ref { inner, .. } | Ty::RawPtr { inner, .. } => adt_head(checker, *inner),
        _ => None,
    }
}
