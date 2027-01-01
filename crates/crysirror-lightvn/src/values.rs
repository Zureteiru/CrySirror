// SPDX-License-Identifier: MPL-2.0
//! Lists and hash maps have reference semantics. Snapshot keys are local
//! object numbers. No host address, path or JS object is a script handle.
use super::*;
use crate::expr::Value::{self, *};
use std::collections::{BTreeSet, VecDeque};

const KEYS: usize = 4096;
const SLOTS: usize = 16384;
const BYTES: usize = 2 << 20;

#[derive(Clone, Serialize, Deserialize)]
enum Object {
    List(VecDeque<Value>),
    Map(BTreeMap<String, Value>),
}
impl Object {
    fn len(&self) -> usize {
        match self {
            Self::List(v) => v.len(),
            Self::Map(m) => m.len(),
        }
    }
    fn values(&self) -> Box<dyn Iterator<Item = &Value> + '_> {
        match self {
            Self::List(v) => Box::new(v.iter()),
            Self::Map(m) => Box::new(m.values()),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Heap {
    objects: BTreeMap<u32, Object>,
    next: u32,
    // Reclaim unreachable objects between statements, never in the middle
    // of an expression where a temporary may own the only reference.
    #[serde(skip)]
    dirty: bool,
}
impl Heap {
    pub(super) fn list(&mut self, values: impl IntoIterator<Item = Value>) -> Result<Value> {
        self.alloc(Object::List(values.into_iter().collect()))
    }
    fn alloc(&mut self, obj: Object) -> Result<Value> {
        ensure!(self.objects.len() < KEYS, "Light.vn collection limit");
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .context("collection key overflow")?;
        self.objects.insert(id, obj);
        self.dirty = true;
        Ok(Value::Ref(id))
    }
    fn get(&self, v: &Value) -> Result<&Object> {
        self.objects.get(&v.id()?).context("missing collection")
    }
    fn edit(&mut self, v: &Value) -> Result<&mut Object> {
        self.dirty = true;
        self.objects.get_mut(&v.id()?).context("missing collection")
    }
    pub(super) fn at(&self, v: &Value, key: &Value) -> Result<Value> {
        Ok(match (self.get(v)?, key) {
            (Object::Map(m), Text(s)) => m.get(s).cloned().unwrap_or(Undefined),
            (Object::List(l), _) => l
                .get(key.index()?)
                .context("list index out of bounds")?
                .clone(),
            _ => bail!("expected string map key"),
        })
    }
    pub(super) fn put(&mut self, v: &Value, key: Value, value: Value) -> Result<()> {
        match (self.edit(v)?, key) {
            (Object::Map(m), Text(s)) => {
                ensure!(s.len() <= 1024, "map key limit");
                m.insert(s, value);
            }
            (Object::List(l), k) => {
                *l.get_mut(k.index()?).context("list index out of bounds")? = value
            }
            _ => bail!("expected string map key"),
        }
        Ok(())
    }
    pub(super) fn clear(&mut self, v: &Value) -> Result<()> {
        match self.edit(v)? {
            Object::List(l) => l.clear(),
            Object::Map(m) => m.clear(),
        }
        Ok(())
    }
    fn clone_value(
        &mut self,
        v: &Value,
        seen: &mut BTreeMap<u32, Value>,
        depth: usize,
    ) -> Result<Value> {
        ensure!(depth < 32, "deep copy depth limit");
        let Ref(k) = v else { return Ok(v.clone()) };
        if let Some(prior) = seen.get(k) {
            return Ok(prior.clone());
        }
        let mut obj = self.get(v)?.clone();
        let result = self.alloc(Object::Map(Default::default()))?;
        seen.insert(*k, result.clone());
        let children: &mut dyn Iterator<Item = &mut Value> = match &mut obj {
            Object::Map(m) => &mut m.values_mut(),
            Object::List(l) => &mut l.iter_mut(),
        };
        for item in children {
            *item = self.clone_value(item, seen, depth + 1)?;
        }
        self.objects.insert(result.id()?, obj);
        Ok(result)
    }
    fn import(&mut self, value: serde_json::Value, depth: usize) -> Result<Value> {
        use serde_json::Value as J;
        ensure!(depth < 32, "JSON object depth limit");
        Ok(match value {
            J::Null => Undefined,
            J::Bool(b) => Value::boolean(b),
            J::String(s) => Text(s),
            J::Number(n) => Num(n.as_f64().context("JSON number")?),
            J::Array(a) => {
                let l = a
                    .into_iter()
                    .map(|item| self.import(item, depth + 1))
                    .collect::<Result<_>>()?;
                self.alloc(Object::List(l))?
            }
            J::Object(a) => {
                let m = a
                    .into_iter()
                    .map(|(k, item)| Ok((k, self.import(item, depth + 1)?)))
                    .collect::<Result<_>>()?;
                self.alloc(Object::Map(m))?
            }
        })
    }
    // Save slots, global variables and settings have independent object
    // numbers. Allocate every destination ID first so cycles and aliases
    // survive a merge without recursively copying a graph.
    pub(super) fn import_roots(
        &mut self,
        mut source: Self,
        roots: &mut BTreeMap<String, Value>,
    ) -> Result<()> {
        source.collect(roots, true)?;
        ensure!(
            self.objects.len() + source.objects.len() <= KEYS,
            "Light.vn collection limit"
        );
        let end = self
            .next
            .checked_add(u32::try_from(source.objects.len())?)
            .context("Light.vn collection key overflow")?;
        let ids = source
            .objects
            .keys()
            .copied()
            .zip(self.next..end)
            .collect::<BTreeMap<_, _>>();
        let relink = |v: &mut Value| {
            if let Ref(id) = v {
                *id = ids[id];
            }
        };
        roots.values_mut().for_each(relink);
        for (id, mut obj) in source.objects {
            match &mut obj {
                Object::List(v) => v.iter_mut().for_each(relink),
                Object::Map(m) => m.values_mut().for_each(relink),
            }
            self.objects.insert(ids[&id], obj);
        }
        self.next = end;
        self.dirty = true;
        Ok(())
    }
    fn validate<'a>(
        &self,
        maps: impl Iterator<Item = &'a BTreeMap<String, Value>> + Clone,
    ) -> Result<()> {
        let mut slots = maps.clone().map(BTreeMap::len).sum::<usize>();
        let mut bytes = maps
            .clone()
            .flat_map(BTreeMap::keys)
            .map(String::len)
            .sum::<usize>();
        let mut check = |v: &Value| -> Result<()> {
            match v {
                Ref(k) => ensure!(
                    *k < self.next && self.objects.contains_key(k),
                    "invalid collection reference"
                ),
                Text(s) => {
                    ensure!(s.len() <= 65536, "Light.vn string limit");
                    bytes = bytes.saturating_add(s.len());
                }
                Num(n) => ensure!(n.is_finite(), "invalid number"),
                Undefined | Bool(_) => (),
                _ => bail!("invalid internal expression value"),
            }
            Ok(())
        };
        let mut keys = 0;
        for v in maps.flat_map(BTreeMap::values) {
            check(v)?;
        }
        for obj in self.objects.values() {
            slots += obj.len();
            if let Object::Map(m) = obj {
                keys += m.keys().map(String::len).sum::<usize>();
            }
            for v in obj.values() {
                check(v)?;
            }
        }
        ensure!(
            slots <= SLOTS && bytes.saturating_add(keys) <= BYTES,
            "Light.vn collection budget"
        );
        Ok(())
    }
    pub(super) fn collect(&mut self, vars: &BTreeMap<String, Value>, force: bool) -> Result<()> {
        self.collect_maps(std::iter::once(vars), force)
    }
    fn collect_maps<'a>(
        &mut self,
        maps: impl Iterator<Item = &'a BTreeMap<String, Value>> + Clone,
        force: bool,
    ) -> Result<()> {
        if !force && !self.dirty {
            return Ok(());
        }
        self.validate(maps.clone())?;
        let mut work = maps
            .flat_map(BTreeMap::values)
            .filter_map(|v| v.id().ok())
            .collect::<Vec<_>>();
        let mut live = BTreeSet::new();
        while let Some(id) = work.pop() {
            if live.insert(id) {
                work.extend(self.objects[&id].values().filter_map(|v| v.id().ok()));
            }
        }
        self.objects.retain(|id, _| live.contains(id));
        self.dirty = false;
        Ok(())
    }
}
impl Value {
    pub(super) fn id(&self) -> Result<u32> {
        match self {
            Ref(k) => Ok(*k),
            _ => bail!("expected collection reference"),
        }
    }
    fn index(&self) -> Result<usize> {
        Ok(usize::try_from(self.integer()?)?)
    }
    pub(super) fn display(&self) -> Result<String> {
        match self {
            Bool(value) => Ok(value.to_string()),
            Num(n) => Ok(n.to_string()),
            Text(s) => Ok(s.clone()),
            _ => bail!("expected scalar variable"),
        }
    }
}

impl State {
    // A parameter can shadow a caller's last reference to a collection.
    pub(super) fn collect_heap(&mut self, force: bool) -> Result<()> {
        let shadows = self.stack.iter().chain([&self.at]).map(|loc| &loc.shadows);
        self.heap
            .collect_maps(std::iter::once(&self.vars).chain(shadows), force)
    }
    pub(super) fn collection(
        &mut self,
        h: &mut dyn HostServices,
        client: ClientId,
        op: &str,
        args: &[Value],
    ) -> Result<Value> {
        let heap = &mut self.heap;
        let result = match (op, args) {
            ("lvCopyDeep", [v]) => heap.clone_value(v, &mut BTreeMap::new(), 0)?,
            ("lvCreateVarList", [] | [_] | [_, _]) => {
                let n = args.first().map(Value::index).transpose()?.unwrap_or(0);
                let item = args.get(1).cloned().unwrap_or(Undefined);
                ensure!(
                    n <= SLOTS && !matches!(&item,Text(s) if s.len()*n>BYTES),
                    "list size limit"
                );
                if matches!(item, Ref(_)) {
                    // A nested initializer describes independent rows. A
                    // subsequent assignment of a list still aliases it.
                    ensure!(n < KEYS, "nested list size limit");
                    let mut rows = VecDeque::with_capacity(n);
                    for i in 0..n {
                        rows.push_back(heap.clone_value(&item, &mut BTreeMap::new(), 0)?);
                        if (i + 1).is_power_of_two() {
                            heap.validate(std::iter::once(&self.vars))?;
                        }
                    }
                    heap.alloc(Object::List(rows))?
                } else {
                    heap.alloc(Object::List(VecDeque::from(vec![item; n])))?
                }
            }
            ("lvCreateVarHashMap", []) => heap.alloc(Object::Map(Default::default()))?,
            ("lvCreateVarHashMapFromJson", [Text(s)]) => {
                let name = s.strip_prefix('/').unwrap_or(s);
                let path = VfsPath::new(Mount::Asset, name)?;
                ensure!(path.relative() == name, "invalid map path");
                let reader = h.storage(client)?.open_asset(&path)?;
                let data = crysirror_resource::io::read_all(reader.as_ref(), 256 << 10)?;
                let value: serde_json::Value = serde_json::from_slice(&data)?;
                ensure!(value.is_object(), "expected map JSON object");
                heap.import(value, 0)?
            }
            ("lvHashMapHasKey" | "lvHashMapEraseKey", [map, Text(key)]) => {
                let Object::Map(m) = heap.edit(map)? else {
                    bail!("expected hash map")
                };
                if op == "lvHashMapHasKey" {
                    Value::boolean(m.contains_key(key))
                } else {
                    m.remove(key);
                    map.clone()
                }
            }
            ("lvClear", [v]) => {
                heap.clear(v)?;
                v.clone()
            }
            ("lvSize" | "lvIsEmpty", [v]) => {
                let n = match v {
                    Text(s) => s.chars().count(),
                    Ref(_) => heap.get(v)?.len(),
                    _ if op == "lvIsEmpty" => return Ok(Value::boolean(false)),
                    _ => bail!("expected string or collection"),
                };
                if op == "lvSize" {
                    Num(n as f64)
                } else {
                    Value::boolean(n == 0)
                }
            }
            ("lvListIndexEmptyFirst", [v]) | ("lvListIndexWithHashKeyValue", [v, Text(_), _]) => {
                let Object::List(l) = heap.get(v)? else {
                    bail!("expected list")
                };
                let found=l.iter().position(|item|match (item,args){
                    (Undefined,[_])=>true,
                    (Ref(k),[_])=>matches!(heap.objects.get(k),Some(Object::Map(m)) if m.is_empty()),
                    (Ref(k),[_,Text(key),needle])=>matches!(heap.objects.get(k),Some(Object::Map(m)) if m.get(key)==Some(needle)),
                    _=>false,
                });
                Num(found.map_or(-1., |i| i as f64))
            }
            ("lvListAppendBack", [v, other]) => {
                let Object::List(b) = heap.get(other)? else {
                    bail!("expected list")
                };
                let b = b.clone();
                let Object::List(a) = heap.edit(v)? else {
                    bail!("expected list")
                };
                ensure!(a.len() + b.len() <= SLOTS, "list size limit");
                a.extend(b);
                v.clone()
            }
            (cmd, [v, tail @ ..]) if cmd.starts_with("lvList") || cmd == "lvShuffle" => {
                let Object::List(l) = heap.edit(v)? else {
                    bail!("expected list")
                };
                match (cmd, tail) {
                    ("lvListPushFront", [item]) => l.push_front(item.clone()),
                    ("lvListPushBack", [item]) => l.push_back(item.clone()),
                    ("lvListPopFront", []) => {
                        l.pop_front().context("empty list")?;
                    }
                    ("lvListPopBack", []) => {
                        l.pop_back().context("empty list")?;
                    }
                    ("lvListPushAt", [n, item]) => {
                        let i = n.index()?;
                        ensure!(i <= l.len(), "list insertion index");
                        l.insert(i, item.clone());
                    }
                    ("lvListPopAt", [n]) => {
                        l.remove(n.index()?).context("list removal index")?;
                    }
                    ("lvShuffle", []) => {
                        for i in (1..l.len()).rev() {
                            let j = self.random.range(0, i as i32)? as usize;
                            l.swap(i, j);
                        }
                    }
                    _ => bail!("unsupported {op} arguments"),
                }
                v.clone()
            }
            _ => bail!("unsupported Light.vn function or operands {op}"),
        };
        heap.validate(std::iter::once(&self.vars))?;
        Ok(result)
    }
}

#[test]
fn collection_references_and_deep_copy() -> Result<()> {
    use crate::expr::tests::{Probe, fixture};
    let mut state = fixture();
    for line in [
        "cells = lvCreateVarList(6,lvCreateVarList(2))",
        "cells[0][0] = 100",
        "cells[1][0] = 200",
        "first = cells[0][0]",
        "list = lvCreateVarList(2)",
        "map = lvCreateVarHashMap()",
        r#"map["name"] = "立ち絵 A""#,
        "list[0] = map",
        "alias = list",
        "copy = lvCopyDeep(list)",
        r#"alias[0]["name"] += "B""#,
        r#"index = lvListIndexWithHashKeyValue(list,"name","立ち絵 AB")"#,
        r#"old = copy[0]["name"]"#,
        "empty = lvListIndexEmptyFirst(alias)",
        r#"slice = lvSubstring(old,1,2)"#,
    ] {
        let words = script::tokens(line)?;
        script::assign(&mut state, &mut Probe, ClientId(3), &words, None)?;
    }
    assert_eq!(state.vars["first"], Num(100.));
    assert_eq!(state.vars["slice"], Text("ち絵".into()));
    assert_eq!(state.vars["index"], Num(0.));
    assert_eq!(state.vars["empty"], Num(1.));
    assert_eq!(state.vars["old"], Text("立ち絵 A".into()));
    let bytes = serde_json::to_vec(&state)?;
    let mut restored: State = serde_json::from_slice(&bytes)?;
    restored.heap.collect(&restored.vars, true)?;
    assert_eq!(
        restored.evaluate(&mut Probe, ClientId(3), None, r#"lvSize(map["name"])"#)?,
        6
    );
    for bad in [
        "list[9]",
        "lvCreateVarList(65536)",
        "lvListPopAt(list,-1)",
        "lvListIndexWithHashKeyValue(list,2,3)",
    ] {
        assert!(expr::eval(bad, &mut restored, &mut Probe, ClientId(3), None).is_err());
    }
    Ok(())
}
