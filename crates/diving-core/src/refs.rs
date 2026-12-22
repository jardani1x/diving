//! Short names agents use for things on screen: `e12` for elements, `w3` for
//! windows, `t5` for OCR text lines. An element keeps its ref across reads
//! (same identity key, same ref), and numbers are never reused, so an old
//! ref either still means the same thing or is reported as stale.

use std::collections::{HashMap, VecDeque};

pub struct RefTable<T> {
    prefix: char,
    next: u64,
    by_key: HashMap<String, String>,
    entries: HashMap<String, (String, T)>,
    order: VecDeque<String>,
    cap: usize,
}

impl<T> RefTable<T> {
    pub fn new(prefix: char, cap: usize) -> Self {
        RefTable {
            prefix,
            next: 1,
            by_key: HashMap::new(),
            entries: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    pub fn prefix(&self) -> char {
        self.prefix
    }

    /// The ref for `key` (a new one the first time), now holding `value`.
    pub fn assign(&mut self, key: &str, value: T) -> String {
        if let Some(r) = self.by_key.get(key)
            && let Some(e) = self.entries.get_mut(r)
        {
            e.1 = value;
            return r.clone();
        }
        let r = format!("{}{}", self.prefix, self.next);
        self.next += 1;
        self.by_key.insert(key.to_string(), r.clone());
        self.entries.insert(r.clone(), (key.to_string(), value));
        self.order.push_back(r.clone());
        while self.entries.len() > self.cap {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some((k, _)) = self.entries.remove(&old)
                && self.by_key.get(&k) == Some(&old)
            {
                self.by_key.remove(&k);
            }
        }
        r
    }

    pub fn get(&self, r: &str) -> Option<&T> {
        self.entries.get(r).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, r: &str) -> Option<&mut T> {
        self.entries.get_mut(r).map(|(_, v)| v)
    }

    /// Whether this table ever gave out `r`. A ref it never issued did not
    /// go stale: it came from another Diving process, or was made up.
    pub fn issued(&self, r: &str) -> bool {
        r.strip_prefix(self.prefix)
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u64>().ok())
            .is_some_and(|n| n >= 1 && n < self.next)
    }

    /// Forget every entry; numbering continues, so old refs read as stale.
    pub fn clear(&mut self) {
        self.by_key.clear();
        self.entries.clear();
        self.order.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Whether `r` looks like a ref of this kind: prefix then digits.
pub fn is_ref(r: &str, prefix: char) -> bool {
    let mut c = r.chars();
    c.next() == Some(prefix) && {
        let rest = c.as_str();
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_key_same_ref() {
        let mut t = RefTable::new('e', 100);
        let a = t.assign("k1", 1);
        let b = t.assign("k2", 2);
        assert_eq!((a.as_str(), b.as_str()), ("e1", "e2"));
        assert_eq!(t.assign("k1", 10), "e1");
        assert_eq!(t.get("e1"), Some(&10));
        assert_eq!(t.get("e3"), None);
    }

    #[test]
    fn eviction_and_clear_never_reuse_numbers() {
        let mut t = RefTable::new('t', 2);
        t.assign("a", ());
        t.assign("b", ());
        t.assign("c", ());
        assert_eq!(t.len(), 2);
        assert!(t.get("t1").is_none(), "oldest evicted");
        assert_eq!(t.assign("a", ()), "t4", "an evicted key gets a fresh ref");
        t.clear();
        assert!(t.is_empty());
        assert_eq!(t.assign("b", ()), "t5");
    }

    #[test]
    fn issued_tells_expired_refs_from_unknown_ones() {
        let mut t = RefTable::new('e', 1);
        t.assign("a", ());
        t.assign("b", ()); // evicts e1
        assert!(t.issued("e1") && t.get("e1").is_none(), "expired");
        assert!(t.issued("e2"));
        for never in ["e3", "e0", "e", "w1", "e+1", "e1x", "e99999999999999999999"] {
            assert!(!t.issued(never), "{never}");
        }
    }

    #[test]
    fn ref_shapes() {
        assert!(is_ref("e12", 'e'));
        assert!(!is_ref("e", 'e'));
        assert!(!is_ref("w12", 'e'));
        assert!(!is_ref("e1x", 'e'));
    }
}
