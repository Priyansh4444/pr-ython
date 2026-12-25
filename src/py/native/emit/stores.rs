//! Code for what a loop does to lists, dicts and sets by key. A helper does the work; native code
//! tells it where the key and the item are.

use super::super::super::ast::{BinOp, CmpOp, Expr, Stmt, StmtKind};
use super::super::super::value::Value;
use super::super::analyze::stores::{Act, act, get};
use super::super::analyze::{
    Binding, Elem, FIELDS, ITEM, Key, Reject, Res, Seq, Shape, Ty, binding, const_ty, seq_key, visit,
};
use super::super::stores::{FOUND, LIST, OBJECT, SLOT, TUPLE, change, lack};
use super::super::{CMPS, KEPT, expose, field, layout, tag};
use super::{Calls, Emitter, Loaded, V};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value as Cv, types};

/// A key or an item, as tags and words: one, or those of the parts of a tuple or list.
pub(super) enum Thing {
    One((Cv, Cv)),
    Parts(Vec<(Cv, Cv)>),
    List(Vec<(Cv, Cv)>),
    /// A new object: the address of its `Creation`, and its attributes.
    Object(Cv, Vec<(Cv, Cv)>),
}

/// Whether evaluating `e` leaves every dict as it is.
fn plain(e: &Expr) -> bool {
    match e {
        Expr::Const(_) | Expr::Name(_) => true,
        Expr::Bin(_, a, b) => plain(a) && plain(b),
        Expr::Unary(_, a) => plain(a),
        _ => false,
    }
}

/// Whether evaluating `e` can neither fail nor see what a dict holds, so that nobody can tell
/// whether the missing key of `dict[key] op= e` was put in before or after it.
fn unseen(e: &Expr) -> bool {
    match e {
        Expr::Const(_) | Expr::Name(_) => true,
        Expr::Bin(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor, a, b) => {
            unseen(a) && unseen(b)
        }
        Expr::Bin(BinOp::Div | BinOp::FloorDiv | BinOp::Mod, a, b) => {
            unseen(a) && matches!(&**b, Expr::Const(Value::Int(by)) if *by != 0)
        }
        Expr::Unary(_, a) => unseen(a),
        _ => false,
    }
}

impl Emitter<'_, '_, '_> {
    pub(super) fn field_at(i: usize, word: usize) -> Res<i32> {
        Ok(field::FIELDS.saturating_add(Self::offset(i.saturating_mul(2).saturating_add(word))?))
    }

    pub(super) fn set_field(&mut self, i: usize, part: (Cv, Cv)) -> Res<()> {
        for (n, value) in <[Cv; 2]>::from(part).into_iter().enumerate() {
            let at = Self::field_at(i, n)?;
            self.builder.ins().store(MemFlagsData::trusted(), value, self.ctx, at);
        }
        Ok(())
    }

    /// The word that a helper left in the first field.
    fn left(&mut self) -> Res<Cv> {
        let at = Self::field_at(0, 1)?;
        Ok(self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, at))
    }

    pub(super) fn thing(&mut self, e: &Expr) -> Res<Thing> {
        if let Expr::Name(name) = e
            && self.is_line(name)
        {
            return Err(Reject);
        }
        match e {
            Expr::Tuple(parts) if !parts.is_empty() => {
                parts.iter().map(|part| self.part(part)).collect::<Res<_>>().map(Thing::Parts)
            }
            _ => self.part(e).map(Thing::One),
        }
    }

    /// What something becomes, which can be a new list.
    pub(super) fn value(&mut self, e: &Expr) -> Res<Thing> {
        if let Expr::Name(name) = e
            && self.is_line(name)
        {
            return Err(Reject);
        }
        match e {
            Expr::Call(..) if let Some(made) = self.creation(e) => made,
            Expr::List(parts) => parts.iter().map(|part| self.part(part)).collect::<Res<_>>().map(Thing::List),
            _ => self.thing(e),
        }
    }

    pub(super) fn part(&mut self, e: &Expr) -> Res<(Cv, Cv)> {
        let address = |this: &mut Self, at: Cv| (this.int(KEPT), at);
        match e {
            Expr::Const(value) if const_ty(value).is_err() => {
                let at = self.int(i64::try_from(expose(value)).map_err(|_| Reject)?);
                return Ok(address(self, at));
            }
            Expr::Name(name) if self.is_line(name) => return Err(Reject),
            Expr::Name(name) => match binding(&self.levels, name.var.get())? {
                Binding::Item(Loaded::At(at)) => return Ok(address(self, at)),
                Binding::Outer(var) if self.key_of(var).is_none_or(|key| !self.slots.contains_key(&key)) => {
                    let (global, slot) = seq_key(var).ok_or(Reject)?;
                    let word = i64::from(slot).saturating_mul(2).saturating_add(i64::from(global));
                    return Ok((self.int(SLOT), self.int(word)));
                }
                _ => {}
            },
            Expr::Attr(..) | Expr::Sub(..) if self.attribute(e) == Some(Elem::Any) => return self.value_of(e),
            _ => {}
        }
        let v = self.expr(e)?;
        Ok((self.int(tag(v.ty)), self.bits(v)))
    }

    /// Gets a thing ready for the next helper, with the parts of a tuple or list in the fields from
    /// `first` on.
    pub(super) fn place(&mut self, thing: &Thing, first: usize) -> Res<(Cv, Cv)> {
        let (kind, parts) = match thing {
            Thing::One(part) => return Ok(*part),
            Thing::Parts(parts) => (TUPLE, parts),
            Thing::List(parts) => (LIST, parts),
            Thing::Object(creation, parts) => {
                for (i, part) in (ITEM..).zip(parts) {
                    self.set_field(i, *part)?;
                }
                return Ok((self.int(OBJECT), *creation));
            }
        };
        for (i, part) in (first..).zip(parts) {
            self.set_field(i, *part)?;
        }
        let word = parts.len().saturating_mul(FIELDS).saturating_add(first);
        Ok((self.int(kind), self.int(i64::try_from(word).map_err(|_| Reject)?)))
    }

    fn slot(&mut self, slot: usize) -> Res<Cv> {
        Ok(self.int(i64::try_from(slot).map_err(|_| Reject)?))
    }

    /// Whether `e` names a dict that is used by key.
    pub(super) fn is_table(&self, e: &Expr) -> bool {
        matches!(self.slot_of(e), Ok((Seq::Dict(..) | Seq::Table(_), _)))
    }

    /// Whether the region goes over any dict, which has to notice new and removed keys.
    pub(super) fn walks_dicts(&self) -> bool {
        fn walks(shape: &Shape) -> bool {
            match shape {
                Shape::Dict(..) => true,
                Shape::Enumerate(inner) => walks(inner),
                Shape::Zip(inner, _) => inner.iter().any(walks),
                Shape::While | Shape::Range(_) | Shape::Chars | Shape::Lines | Shape::Items(_) | Shape::Reversed(_) => {
                    false
                }
            }
        }
        walks(&self.scope.shape) || self.seqs.iter().any(|(_, seq)| matches!(seq, Seq::Dict(..)))
    }

    /// Notes that a dict has changed.
    fn changed(&mut self, slot: usize) -> Res<()> {
        self.commit();
        let dict = self.seqs.get(slot).is_some_and(|(_, seq)| *seq != Seq::Set);
        if dict && self.walks_dicts() { self.refresh_seqs() } else { Ok(()) }
    }

    /// Looks a key up: one more than its position, or 0. With a type the value is in the first
    /// field afterwards.
    fn look(&mut self, slot: usize, key: &Thing, ty: Option<Ty>) -> Res<Cv> {
        // What is there may be nothing that native code can go on with.
        if self.bail.is_some() && !self.clean {
            return Err(Reject);
        }
        let (kind, word) = self.place(key, 0)?;
        let (slot, ty) = (self.slot(slot)?, self.int(ty.map_or(-1, tag)));
        let found = self.helper(field::LOOK, &[slot, kind, word, ty])?;
        self.check();
        Ok(found)
    }

    /// The value for a key and [`Self::look`]'s answer. Without one, it is what `other` gives.
    fn found(
        &mut self,
        (slot, key, ty): (usize, &Thing, Ty),
        other: impl FnOnce(&mut Self) -> Res<Cv>,
    ) -> Res<(V, Cv)> {
        let at = self.look(slot, key, Some(ty))?;
        let out = self.builder.declare_var(types::I64);
        let (there, missing, join) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.ins().brif(at, there, &[], missing, &[]);
        self.builder.switch_to_block(there);
        let bits = self.left()?;
        self.builder.def_var(out, bits);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(missing);
        let bits = other(self)?;
        self.builder.def_var(out, bits);
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        let bits = self.builder.use_var(out);
        Ok((self.decode(bits, ty), at))
    }

    /// The slot and the type of the values of a dict.
    fn table(&self, dict: &Expr) -> Res<(usize, Ty)> {
        match self.slot_of(dict)? {
            (Seq::Dict(_, Elem::Num(ty)) | Seq::Table(Some(ty)), slot) => Ok((slot, ty)),
            _ => Err(Reject),
        }
    }

    /// The value for a key; `how` is of [`lack`].
    fn item(&mut self, (slot, ty): (usize, Ty), key: &Thing, how: i64) -> Res<(V, Cv)> {
        self.found((slot, key, ty), |this| {
            let (kind, word) = this.place(key, 0)?;
            let args = [this.slot(slot)?, kind, word, this.int(tag(ty)), this.int(how)];
            let bits = this.helper(field::LACK, &args)?;
            this.check();
            if how & lack::LATER == 0 && this.walks_dicts() {
                this.refresh_seqs()?;
            }
            Ok(bits)
        })
    }

    /// `dict[key]`.
    pub(super) fn table_item(&mut self, dict: &Expr, key: &Expr) -> Res<V> {
        let table = self.table(dict)?;
        let key = self.thing(key)?;
        self.item(table, &key, 0).map(|(v, _)| v)
    }

    /// `dict.get(key, default)`, if `call` is that.
    pub(super) fn table_get(&mut self, call: &Expr) -> Option<Res<V>> {
        let (dict, key, default) = get(call).filter(|(dict, ..)| self.is_table(dict))?;
        let found = self.table(dict).and_then(|(slot, ty)| {
            let (key, default) = (self.thing(key)?, self.expr(default)?);
            if default.ty != ty {
                return Err(Reject);
            }
            let default = self.bits(default);
            self.found((slot, &key, ty), |_| Ok(default))
        });
        Some(found.map(|(v, _)| v))
    }

    /// `key in container` for a dict or set.
    pub(super) fn contained(&mut self, key: &Expr, op: CmpOp, container: &Expr) -> Option<Res<Cv>> {
        let cc = match op {
            CmpOp::In => IntCC::NotEqual,
            CmpOp::NotIn => IntCC::Equal,
            _ => return None,
        };
        let Ok((Seq::Dict(..) | Seq::Table(_) | Seq::Set, slot)) = self.slot_of(container) else { return None };
        let found = self.thing(key).and_then(|key| self.look(slot, &key, None));
        Some(found.map(|at| self.builder.ins().icmp_imm_s(cc, at, 0)))
    }

    /// `hint` is where the key was when it was looked up, and whether it is certainly still there.
    fn put(&mut self, slot: usize, hint: Option<(Cv, bool)>, key: &Thing, value: &Thing) -> Res<()> {
        let (mut kind, word) = self.place(key, 0)?;
        let value = self.place(value, ITEM)?;
        self.set_field(FIELDS.saturating_sub(1), value)?;
        let unknown = self.int(0);
        let hint = hint.map_or(unknown, |(at, still)| {
            if still {
                let known = self.int(FOUND);
                kind = self.builder.ins().select(at, known, kind);
            }
            at
        });
        let args = [self.slot(slot)?, hint, kind, word, value.1];
        self.helper(field::PUT, &args)?;
        self.check();
        self.changed(slot)
    }

    /// `dict[key] = value`.
    pub(super) fn table_set(&mut self, dict: &Expr, key: &Expr, value: &Expr) -> Res<()> {
        let (_, slot) = self.slot_of(dict)?;
        let value = self.value(value)?;
        let key = self.thing(key)?;
        self.put(slot, None, &key, &value)
    }

    /// Whether an expression is certainly a float.
    fn floats(&self, e: &Expr) -> bool {
        match e {
            Expr::Const(value) => const_ty(value).is_ok_and(|ty| ty == Ty::Float),
            Expr::Name(name) => {
                self.key(name).and_then(|key| self.slots.get(&key)).is_some_and(|slot| slot.ty == Ty::Float)
            }
            Expr::Bin(BinOp::Div, ..) => true,
            Expr::Bin(_, a, b) => self.floats(a) || self.floats(b),
            _ => false,
        }
    }

    /// `dict[key] op= value`.
    pub(super) fn aug_table(&mut self, (dict, key): (&Expr, &Expr), op: BinOp, value: &Expr) -> Res<()> {
        let (slot, ty) = self.table(dict)?;
        let key = self.thing(key)?;
        let later = if unseen(value) { lack::LATER } else { 0 };
        let floats = if self.floats(value) { lack::FLOATS } else { 0 };
        let (old, at) = self.item((slot, ty), &key, later | floats)?;
        let b = self.expr(value)?;
        let v = self.binop(op, old, b, value)?;
        if v.ty != ty {
            return Err(Reject);
        }
        let new = Thing::One((self.int(tag(ty)), self.bits(v)));
        // Nothing in plain arithmetic moves the entry that was found.
        let still = plain(value);
        self.put(slot, Some((at, still)), &key, &new)
    }

    /// `del dict[key]`.
    pub(super) fn table_del(&mut self, dict: &Expr, key: &Expr) -> Res<()> {
        let (_, slot) = self.slot_of(dict)?;
        self.change(slot, key, change::REMOVE)
    }

    fn change(&mut self, slot: usize, key: &Expr, how: i64) -> Res<()> {
        let key = self.thing(key)?;
        let (kind, word) = self.place(&key, 0)?;
        let args = [self.slot(slot)?, kind, word, self.int(how)];
        self.helper(field::CHANGE, &args)?;
        self.check();
        self.changed(slot)
    }

    /// Drops the member or entry that `set.pop()` or `dict.popitem()` gives.
    fn take(&mut self, slot: usize) -> Res<()> {
        let nothing = self.int(0);
        let args = [self.slot(slot)?, nothing, nothing, self.int(change::TAKE)];
        self.helper(field::CHANGE, &args)?;
        self.check();
        self.changed(slot)
    }

    /// A statement that is a call which changes a list, dict or set.
    pub(super) fn act(&mut self, call: &Expr) -> Res<()> {
        let (object, act) = act(call).ok_or(Reject)?;
        let (seq, slot) = self.slot_of(object)?;
        match act {
            Act::Append(item) => {
                let item = self.value(item)?;
                let (kind, word) = self.place(&item, 0)?;
                let args = [self.slot(slot)?, kind, word];
                let data = self.helper(field::APPEND, &args)?;
                self.check();
                let len = self.left()?;
                self.resized(slot, |_, _| Ok((data, len)))?;
                self.commit();
                Ok(())
            }
            Act::Add(key) => self.change(slot, key, change::ADD),
            Act::Discard(key) => self.change(slot, key, change::DISCARD),
            Act::Remove(key) => self.change(slot, key, change::REMOVE),
            Act::Gather { key, item, append, default } => {
                let (key, item) = (self.thing(key)?, self.value(item)?);
                let (kind, word) = self.place(&key, 0)?;
                let (item_kind, item) = self.place(&item, ITEM)?;
                let default = self.int(i64::from(default));
                self.set_field(FIELDS.saturating_sub(1), (item_kind, default))?;
                let how = self.int(if append { change::APPEND } else { change::ADD });
                let args = [self.slot(slot)?, kind, word, item, how];
                self.helper(field::GATHER, &args)?;
                self.check();
                self.commit();
                // The list may be one that the region reads.
                let keyed = self.seqs.iter().filter(|(_, seq)| seq.keyed()).count();
                if keyed < self.cells.len() { self.refresh_seqs() } else { Ok(()) }
            }
            Act::Pop => match seq {
                Seq::List(ty) => self.pop(slot, ty).map(drop),
                Seq::Set => self.take(slot),
                _ => Err(Reject),
            },
            Act::PopItem => self.take(slot),
        }
    }

    /// `list.pop()` as all that is assigned.
    pub(super) fn popped(&mut self, value: &Expr) -> Option<Res<V>> {
        let Some((list, Act::Pop)) = act(value) else { return None };
        Some(self.list(list).and_then(|(ty, slot)| self.pop(slot, ty)))
    }

    fn pop(&mut self, slot: usize, ty: Ty) -> Res<V> {
        if !self.clean {
            return Err(Reject);
        }
        let args = [self.slot(slot)?, self.int(tag(ty))];
        let bits = self.helper(field::POP, &args)?;
        self.check();
        self.resized(slot, |this, i| {
            let (data, len) = (this.cell(i, |c| c.data)?, this.cell(i, |c| c.len)?);
            Ok((data, this.builder.ins().iadd_imm_s(len, -1)))
        })?;
        self.commit();
        Ok(self.decode(bits, ty))
    }

    /// Sets where the items of the list in `slot` are now and how many, which `now` gives for each
    /// slot that may have the same list.
    fn resized(&mut self, slot: usize, now: impl Fn(&mut Self, usize) -> Res<(Cv, Cv)>) -> Res<()> {
        let cell = self.cell(slot, |c| c.cell)?;
        for (i, cells) in self.cells.clone().into_iter().enumerate() {
            if self.seqs.get(i).is_some_and(|(_, seq)| !matches!(seq, Seq::List(_) | Seq::Rows(_) | Seq::Items)) {
                continue;
            }
            let (mut data, mut len) = now(self, i)?;
            if i != slot {
                let other = self.builder.use_var(cells.cell);
                let same = self.builder.ins().icmp(IntCC::Equal, cell, other);
                let (old_data, old_len) = (self.builder.use_var(cells.data), self.builder.use_var(cells.len));
                data = self.builder.ins().select(same, data, old_data);
                len = self.builder.ins().select(same, len, old_len);
            }
            self.builder.def_var(cells.data, data);
            self.builder.def_var(cells.len, len);
        }
        Ok(())
    }

    /// How many items the sequence in `slot` has.
    pub(super) fn size(&mut self, seq: Seq, slot: usize) -> Res<Cv> {
        if !seq.keyed() {
            self.present(slot)?;
            return self.cell(slot, |c| c.len);
        }
        let slot = self.slot(slot)?;
        let size = self.helper(field::SIZE, &[slot])?;
        self.check();
        Ok(size)
    }

    /// Whether evaluating `e` may look something up by key.
    pub(super) fn probes(&self, e: &Expr) -> bool {
        let table = |e: &Expr| match self.slot_of(e) {
            Ok((seq, _)) => seq.keyed() || matches!(seq, Seq::Dict(..)),
            // It may be the one of a generator expression.
            Err(Reject) => {
                !self.levels.is_empty() || !matches!(e, Expr::Name(name) if self.sh.world.const_tuple(name).is_some())
            }
        };
        let mut found = false;
        visit(e, &mut |e| {
            found |= match e {
                Expr::Sub(object, _) => table(object) || self.attribute(e).is_some(),
                Expr::Compare(_, rest) => {
                    self.scope.wholes.contains(&super::addr(e))
                        || rest.iter().any(|(op, other)| matches!(op, CmpOp::In | CmpOp::NotIn) && table(other))
                }
                Expr::Attr(..) => self.attribute(e).is_some(),
                Expr::Call(..) if self.scope.inlined.contains_key(&super::addr(e)) => true,
                Expr::Call(..) if self.scope.created.contains_key(&super::addr(e)) => true,
                _ => get(e).is_some(),
            };
        });
        found
    }

    /// Whether a statement uses lists, dicts or sets in ways that can need the interpreter to run
    /// it instead.
    pub(super) fn risky(&self, s: &Stmt) -> bool {
        match &s.kind {
            _ if self.fresh_list(s).is_some() => true,
            _ if self.scope.callouts.contains(&super::addr(s)) => false,
            _ if self.scope.picks.contains(&super::addr(s)) => true,
            StmtKind::Expr(e) => act(e).is_some() || self.probes(e),
            StmtKind::Return(Some(e)) | StmtKind::Assert(e, ..) => self.probes(e),
            StmtKind::Assign(targets, value) if let [Expr::Sub(..)] = targets.as_slice() => {
                self.probes(value) || targets.iter().any(|target| self.probes(target))
            }
            StmtKind::Assign(targets, _) if let [Expr::Attr(..)] = targets.as_slice() => true,
            StmtKind::Assign(targets, _) if let [Expr::Name(name)] = targets.as_slice() => {
                self.key(name).is_some_and(|key| self.scope.kept.contains(&key) && !self.relied_on(key))
            }
            StmtKind::Assign(targets, _) if let [Expr::Tuple(_)] = targets.as_slice() => {
                self.scope.unpacks.contains(&super::addr(s))
            }
            StmtKind::AugAssign(target @ Expr::Sub(..), _, value) => self.probes(target) || self.probes(value),
            StmtKind::AugAssign(Expr::Attr(..), ..) | StmtKind::Del(_) => true,
            _ => false,
        }
    }

    /// Whether compiled code relies on what a variable is.
    pub(super) fn relied_on(&self, (global, slot): Key) -> bool {
        global && self.sh.session.guards.iter().any(|guard| guard.slot() == slot)
    }

    /// The variable that a statement gives a new list of a few constants and variables, if the region
    /// itself has no use for that variable.
    pub(super) fn fresh_list(&self, s: &Stmt) -> Option<Key> {
        let StmtKind::Assign(targets, Expr::List(parts)) = &s.kind else { return None };
        let [Expr::Name(name)] = targets.as_slice() else { return None };
        let simple = |part: &Expr| match part {
            Expr::Const(_) => true,
            Expr::Name(name) => seq_key(name.var.get()).is_some(),
            _ => false,
        };
        if parts.len() >= ITEM || !parts.iter().all(simple) {
            return None;
        }
        let key = self.key(name)?;
        let used = self.slots.contains_key(&key) || self.seqs.iter().any(|(known, _)| *known == key);
        (!used && !self.relied_on(key)).then_some(key)
    }

    /// `name = value` for a variable that stays in the interpreter's slot.
    pub(super) fn keep(&mut self, (global, slot): Key, value: &Expr) -> Res<()> {
        let value = self.value(value)?;
        let (kind, word) = self.place(&value, 0)?;
        let to = i64::from(slot).saturating_mul(2).saturating_add(i64::from(global));
        let to = self.int(to);
        self.helper(field::STORE, &[kind, word, to])?;
        self.check();
        self.commit();
        Ok(())
    }

    /// `name = rows[at]` for a list that the region indexes.
    pub(super) fn pick_row(&mut self, s: &Stmt, targets: &[Expr], value: &Expr) -> Res<()> {
        let ([target @ Expr::Name(name)], Expr::Sub(rows, at)) = (targets, value) else { return Err(Reject) };
        let key = self.key(name).ok_or(Reject)?;
        if self.relied_on(key) {
            return self.callout_stmt(s);
        }
        let (_, seq) = self.slot_of(target)?;
        let (_, slot) = self.slot_of(rows)?;
        let i = self.index(at)?;
        let rows = self.place_in(slot)?;
        let (other, join) = (self.builder.create_block(), self.builder.create_block());
        self.builder.set_cold_block(other);
        let at = self.element_at(rows, i, layout::LIST, other);
        self.pick(at, key, seq)?;
        self.builder.ins().jump(join, &[]);
        // The interpreter raises the error, or assigns whatever else is there.
        self.builder.set_cold_block(other);
        self.builder.switch_to_block(other);
        let code = self.int(9);
        self.helper(field::FAIL, &[code])?;
        self.give_up();
        self.builder.ins().jump(self.err, &[]);
        self.builder.switch_to_block(join);
        self.commit();
        Ok(())
    }

    /// Binds a variable that the region indexes to the value at an address.
    pub(super) fn pick(&mut self, at: Cv, (global, slot): Key, seq: usize) -> Res<()> {
        let to = i64::from(slot).saturating_mul(2).saturating_add(i64::from(global));
        let args = [at, self.int(to), self.slot(seq)?];
        self.helper(field::PICK, &args)?;
        let cells = *self.cells.get(seq).ok_or(Reject)?;
        for (word, var) in [cells.cell, cells.data, cells.len].into_iter().enumerate() {
            let at = field::FIELDS.saturating_add(Self::offset(word)?);
            let value = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, at);
            self.builder.def_var(var, value);
        }
        Ok(())
    }

    /// `a, b = value`: the helper stores in the interpreter's slots, and gives the numbers for
    /// variables of the region.
    pub(super) fn unpack(&mut self, s: &Stmt, names: &[Expr], value: &Expr) -> Res<()> {
        let mut keys = Vec::with_capacity(names.len());
        for name in names {
            let Expr::Name(name) = name else { return Err(Reject) };
            keys.push((name, self.key(name).ok_or(Reject)?));
        }
        if keys.iter().any(|(_, key)| self.relied_on(*key)) {
            return self.callout_stmt(s);
        }
        let indexed = keys.iter().any(|(_, key)| self.seqs.iter().any(|(known, _)| known == key));
        let value = self.thing(value)?;
        let (kind, word) = self.place(&value, ITEM)?;
        for (i, (_, key)) in keys.iter().enumerate() {
            let kept = || (SLOT, i64::from(key.1).saturating_mul(2).saturating_add(i64::from(key.0)));
            let (kind, word) = self.slots.get(key).map_or_else(kept, |slot| (tag(slot.ty), 0));
            let part = (self.int(kind), self.int(word));
            self.set_field(i, part)?;
        }
        let count = self.int(i64::try_from(keys.len()).map_err(|_| Reject)?);
        self.helper(field::UNPACK, &[kind, word, count])?;
        self.check();
        for (i, (name, key)) in keys.into_iter().enumerate() {
            let Some(ty) = self.slots.get(&key).map(|slot| slot.ty) else { continue };
            let at = Self::field_at(i, 1)?;
            let bits = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, at);
            let v = self.decode(bits, ty);
            self.store(name, v)?;
        }
        self.commit();
        // Compiled code goes on with the items of the list or string that a variable has now.
        if indexed { self.refresh_seqs() } else { Ok(()) }
    }

    /// A comparison of what is no number.
    pub(super) fn compare_whole(&mut self, first: &Expr, rest: &[(CmpOp, Expr)]) -> Res<Cv> {
        let [(op, second)] = rest else { return Err(Reject) };
        if self.bail.is_some() && !self.clean {
            return Err(Reject);
        }
        let ((one, a), (other, b)) = (self.part(first)?, self.part(second)?);
        let op = CMPS.iter().position(|known| known == op).and_then(|op| i64::try_from(op).ok()).ok_or(Reject)?;
        let args = [self.int(op), one, a, other, b];
        let same = self.helper(field::SAME, &args)?;
        self.check();
        Ok(self.builder.ins().icmp_imm_s(IntCC::NotEqual, same, 0))
    }

    /// Emits `native`. Where that cannot go on, the interpreter does all of it, with `callout`.
    pub(super) fn secure<T>(
        &mut self,
        native: impl FnOnce(&mut Self) -> Res<T>,
        callout: impl FnOnce(&mut Self, &T) -> Res<()>,
    ) -> Res<T> {
        let outer = (self.err, self.clean);
        let (failed, again, done) =
            (self.builder.create_block(), self.builder.create_block(), self.builder.create_block());
        self.builder.set_cold_block(failed);
        self.builder.set_cold_block(again);
        (self.err, self.clean) = (failed, true);
        let made = native(self)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(failed);
        let err = self.builder.ins().load(types::I64, MemFlagsData::trusted(), self.ctx, field::ERR);
        let able = self.builder.ins().icmp_imm_s(IntCC::Equal, err, 2);
        self.builder.ins().brif(able, again, &[], outer.0, &[]);
        self.builder.switch_to_block(again);
        if self.calls == Calls::Logged {
            self.helper(field::UNDO, &[])?;
        }
        (self.err, self.clean) = outer;
        callout(self, &made)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(done);
        (self.err, self.clean) = outer;
        Ok(made)
    }
}
