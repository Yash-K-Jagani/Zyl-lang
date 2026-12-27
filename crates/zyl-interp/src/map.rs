//! Interpreter-side SwissTable map mirroring the runtime's layout and
//! insertion-order semantics.

use crate::value::Value;

const CTRL_EMPTY: u8 = 0x80;
const CTRL_DELETED: u8 = 0xFE;
const MIN_SLOTS: usize = 16;

const HASH_FNV_OFFSET: u64 = 0xcbf29ce484222325;
const HASH_FNV_PRIME: u64 = 0x100000001b3;

fn hash_finish(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = HASH_FNV_OFFSET;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(HASH_FNV_PRIME);
    }
    hash_finish(hash)
}

fn hash_u64(bits: u64) -> u64 {
    hash_finish(bits)
}

fn map_hash_value(key: &Value) -> u64 {
    match key {
        Value::Int(bits) => hash_u64(*bits as u64),
        Value::Bool(value) => hash_u64(u64::from(*value)),
        Value::Char(ch) => hash_u64(*ch as u64),
        Value::Float(value) => {
            let canonical = if *value == 0.0 { 0.0_f64 } else { *value };
            hash_u64(canonical.to_bits())
        }
        Value::Str(text) => hash_bytes(text.as_bytes()),
        _ => hash_u64(0),
    }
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

fn max_load(slots: usize) -> usize {
    slots - slots / 4
}

fn place_fresh(ctrl: &mut [u8], idx: &mut [usize], hash: u64, entry: usize) {
    let slots = ctrl.len();
    let groups = slots / 16;
    let mask = groups - 1;
    let h2 = (hash >> 57) as u8;
    let home = (hash as usize) & mask;
    let mut offset = 0usize;
    let mut step = 1usize;
    for _ in 0..groups {
        let group = home.wrapping_add(offset) & mask;
        let base = group * 16;
        for lane in 0..16 {
            let slot = base + lane;
            if ctrl[slot] == CTRL_EMPTY {
                ctrl[slot] = h2;
                idx[slot] = entry;
                return;
            }
        }
        offset = offset.wrapping_add(step);
        step = step.wrapping_add(1);
    }
    unreachable!("fresh map table has no free control byte");
}

enum InsertSlot {
    Vacant { slot: usize, was_empty: bool },
    Occupied(usize),
}

/// Insertion-ordered map storage with a SwissTable slot index.
#[derive(Debug)]
pub struct MapData {
    pub keys: Vec<Value>,
    pub values: Vec<Value>,
    ctrl: Vec<u8>,
    idx: Vec<usize>,
    hashes: Vec<u64>,
    used: usize,
}

impl MapData {
    pub fn new() -> Self {
        Self {
            keys: Vec::new(),
            values: Vec::new(),
            ctrl: Vec::new(),
            idx: Vec::new(),
            hashes: Vec::new(),
            used: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    fn probe_find(&self, hash: u64, key: &Value) -> Option<(usize, usize)> {
        if self.ctrl.is_empty() {
            return None;
        }
        let slots = self.ctrl.len();
        let groups = slots / 16;
        let mask = groups - 1;
        let h2 = (hash >> 57) as u8;
        let home = (hash as usize) & mask;
        let mut offset = 0usize;
        let mut step = 1usize;
        for _ in 0..groups {
            let group = home.wrapping_add(offset) & mask;
            let base = group * 16;
            for lane in 0..16 {
                let slot = base + lane;
                let byte = self.ctrl[slot];
                if byte == CTRL_EMPTY {
                    return None;
                }
                if byte == CTRL_DELETED {
                    continue;
                }
                if byte == h2 {
                    let entry = self.idx[slot];
                    if key_eq(&self.keys[entry], key) {
                        return Some((slot, entry));
                    }
                }
            }
            offset = offset.wrapping_add(step);
            step = step.wrapping_add(1);
        }
        None
    }

    fn probe_insert_slot(&self, hash: u64, key: &Value) -> InsertSlot {
        let slots = self.ctrl.len();
        assert!(slots >= MIN_SLOTS && slots.is_power_of_two());
        let groups = slots / 16;
        let mask = groups - 1;
        let h2 = (hash >> 57) as u8;
        let home = (hash as usize) & mask;
        let mut first_deleted: Option<usize> = None;
        let mut offset = 0usize;
        let mut step = 1usize;
        for _ in 0..groups {
            let group = home.wrapping_add(offset) & mask;
            let base = group * 16;
            for lane in 0..16 {
                let slot = base + lane;
                let byte = self.ctrl[slot];
                if byte == CTRL_EMPTY {
                    return match first_deleted {
                        Some(deleted) => InsertSlot::Vacant {
                            slot: deleted,
                            was_empty: false,
                        },
                        None => InsertSlot::Vacant {
                            slot,
                            was_empty: true,
                        },
                    };
                }
                if byte == CTRL_DELETED {
                    if first_deleted.is_none() {
                        first_deleted = Some(slot);
                    }
                    continue;
                }
                if byte == h2 {
                    let entry = self.idx[slot];
                    if key_eq(&self.keys[entry], key) {
                        return InsertSlot::Occupied(entry);
                    }
                }
            }
            offset = offset.wrapping_add(step);
            step = step.wrapping_add(1);
        }
        panic!("map table has no empty control byte");
    }

    pub fn find_index(&self, key: &Value) -> Option<usize> {
        let hash = map_hash_value(key);
        self.probe_find(hash, key).map(|(_, entry)| entry)
    }

    pub fn insert(&mut self, key: Value, value: Value) -> Option<Value> {
        let hash = map_hash_value(&key);
        if !self.ctrl.is_empty()
            && let Some((_slot, entry)) = self.probe_find(hash, &key)
        {
            return Some(std::mem::replace(&mut self.values[entry], value));
        }

        let len = self.keys.len();
        let needed = len + 1;
        let current_slots = self.ctrl.len();
        let mut new_slots = if current_slots == 0 {
            MIN_SLOTS
        } else {
            current_slots
        };
        while max_load(new_slots) < needed {
            new_slots *= 2;
        }
        let tombstone_pressure = current_slots != 0
            && new_slots == current_slots
            && self.used + 1 > max_load(current_slots);
        if current_slots == 0 || new_slots != current_slots || tombstone_pressure {
            let mut ctrl = vec![CTRL_EMPTY; new_slots];
            let mut idx = vec![0usize; new_slots];
            for (entry, &entry_hash) in self.hashes.iter().enumerate() {
                place_fresh(&mut ctrl, &mut idx, entry_hash, entry);
            }
            self.ctrl = ctrl;
            self.idx = idx;
            self.used = self.keys.len();
        }

        match self.probe_insert_slot(hash, &key) {
            InsertSlot::Occupied(entry) => Some(std::mem::replace(&mut self.values[entry], value)),
            InsertSlot::Vacant { slot, was_empty } => {
                self.keys.push(key);
                self.values.push(value);
                self.hashes.push(hash);
                self.ctrl[slot] = (hash >> 57) as u8;
                self.idx[slot] = len;
                if was_empty {
                    self.used += 1;
                }
                None
            }
        }
    }

    pub fn remove(&mut self, key: &Value) -> Option<Value> {
        let hash = map_hash_value(key);
        let (slot, entry) = self.probe_find(hash, key)?;
        self.keys.remove(entry);
        let value = self.values.remove(entry);
        self.hashes.remove(entry);
        for s in 0..self.ctrl.len() {
            if self.ctrl[s] & 0x80 == 0 && self.idx[s] > entry {
                self.idx[s] -= 1;
            }
        }
        self.ctrl[slot] = CTRL_DELETED;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int_keys(data: &MapData) -> Vec<u128> {
        data.keys
            .iter()
            .map(|key| match key {
                Value::Int(bits) => *bits,
                other => panic!("expected int key, got {other:?}"),
            })
            .collect()
    }

    fn int_value(value: &Value) -> u128 {
        match value {
            Value::Int(bits) => *bits,
            other => panic!("expected int value, got {other:?}"),
        }
    }

    #[test]
    fn map_hash_canonicalizes_float_zero_and_hashes_string_content() {
        assert_eq!(
            map_hash_value(&Value::Float(-0.0)),
            map_hash_value(&Value::Float(0.0))
        );
        let a = Value::Str("same".to_string());
        let b = Value::Str("same".to_string());
        let other = Value::Str("other".to_string());
        assert_eq!(map_hash_value(&a), map_hash_value(&b));
        assert_ne!(map_hash_value(&a), map_hash_value(&other));
        let seven = map_hash_value(&Value::Int(7));
        assert_eq!(seven, map_hash_value(&Value::Int(7)));
        assert_ne!(seven, map_hash_value(&Value::Int(8)));
        let bool_hash = map_hash_value(&Value::Bool(true));
        assert_eq!(bool_hash, map_hash_value(&Value::Bool(true)));
        let char_hash = map_hash_value(&Value::Char('a'));
        assert_eq!(char_hash, map_hash_value(&Value::Char('a')));
    }

    #[test]
    fn map_churn_grows_rehashes_and_preserves_dense_order() {
        let mut map = MapData::new();
        for i in 0..40u128 {
            assert!(map.insert(Value::Int(i), Value::Int(i * 10 + 1)).is_none());
        }
        assert_eq!(map.len(), 40);
        assert!(map.ctrl.len() >= 64);
        for i in 0..40u128 {
            let index = map.find_index(&Value::Int(i)).expect("key present");
            assert_eq!(int_value(&map.values[index]), i * 10 + 1);
        }

        let old = map.insert(Value::Int(7), Value::Int(777));
        assert!(matches!(old, Some(Value::Int(71))));
        assert_eq!(map.len(), 40);
        assert_eq!(int_keys(&map), (0..40u128).collect::<Vec<_>>());
        assert_eq!(int_value(&map.values[7]), 777);

        let removed = map.remove(&Value::Int(7));
        assert!(matches!(removed, Some(Value::Int(777))));
        assert_eq!(map.len(), 39);
        let expected: Vec<u128> = (0..7u128).chain(8..40u128).collect();
        assert_eq!(int_keys(&map), expected);
        assert!(map.find_index(&Value::Int(7)).is_none());
        assert!(map.remove(&Value::Int(7)).is_none());
        assert!(map.insert(Value::Int(7), Value::Int(7000)).is_none());
        assert_eq!(map.len(), 40);
        assert_eq!(map.find_index(&Value::Int(7)), Some(39));

        let mut small = MapData::new();
        for i in 0..12u128 {
            assert!(
                small
                    .insert(Value::Int(i), Value::Int(i * 10 + 1))
                    .is_none()
            );
        }
        assert_eq!(small.len(), 12);
        assert_eq!(small.ctrl.len(), 16);
        assert_eq!(small.used, 12);
        assert!(matches!(small.remove(&Value::Int(5)), Some(Value::Int(51))));
        assert_eq!(small.len(), 11);
        assert_eq!(small.used, 12);
        assert_eq!(small.ctrl.len(), 16);

        assert!(small.insert(Value::Int(100), Value::Int(1001)).is_none());
        assert_eq!(small.ctrl.len(), 16);
        assert_eq!(small.len(), 12);
        assert_eq!(small.used, 12);
        assert_eq!(
            int_keys(&small),
            vec![0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 100]
        );
        assert!(matches!(small.remove(&Value::Int(0)), Some(Value::Int(1))));
        assert!(matches!(small.remove(&Value::Int(1)), Some(Value::Int(11))));
        assert_eq!(small.len(), 10);
        assert_eq!(small.used, 12);
        assert_eq!(small.ctrl.len(), 16);
        let survivors = [2u128, 3, 4, 6, 7, 8, 9, 10, 11, 100];

        let mut saw_tombstone_rebuild = false;
        for cycle in 0..40u128 {
            let fresh = 200 + cycle;
            let value = fresh * 10 + 1;
            let used_before = small.used;
            assert!(small.insert(Value::Int(fresh), Value::Int(value)).is_none());
            if small.used < used_before {
                saw_tombstone_rebuild = true;
            }
            assert!(small.find_index(&Value::Int(fresh)).is_some());
            assert_eq!(small.len(), 11);
            assert_eq!(small.ctrl.len(), 16);
            assert!(small.used <= 12);
            for &key in &survivors {
                assert!(small.find_index(&Value::Int(key)).is_some());
            }

            assert!(matches!(
                small.remove(&Value::Int(fresh)),
                Some(Value::Int(v)) if v == value
            ));
            assert_eq!(small.len(), 10);
            assert_eq!(small.ctrl.len(), 16);
            assert!(small.used <= 12);
            assert!(small.find_index(&Value::Int(fresh)).is_none());
            for &key in &survivors {
                assert!(small.find_index(&Value::Int(key)).is_some());
            }
        }
        assert!(saw_tombstone_rebuild);
        assert_eq!(small.ctrl.len(), 16);
        assert_eq!(small.len(), 10);
        assert!(small.used <= 12);
    }
}
