//! The description of the machine for the guest: a flattened device tree.

#[derive(Default)]
pub struct Tree { nodes: Vec<u8>, names: Vec<u8> }

impl Tree {
    fn word(&mut self, v: u32) { self.nodes.extend(v.to_be_bytes()) }
    fn fill(&mut self) { while self.nodes.len() % 4 != 0 { self.nodes.push(0) } }
    /// A node with what `inside` puts there.
    pub fn node(&mut self, name: &str, inside: impl FnOnce(&mut Tree)) {
        self.word(1);
        self.nodes.extend(name.as_bytes());
        self.nodes.push(0);
        self.fill();
        inside(self);
        self.word(2)
    }
    pub fn bytes(&mut self, name: &str, v: &[u8]) {
        let key = [name.as_bytes(), b"\0"].concat();
        let at = self.names.windows(key.len()).position(|w| w == key).unwrap_or_else(|| { self.names.extend(&key); self.names.len() - key.len() });
        self.word(3);
        self.word(v.len() as u32);
        self.word(at as u32);
        self.nodes.extend(v);
        self.fill()
    }
    pub fn cells(&mut self, name: &str, v: &[u32]) { self.bytes(name, &v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>()) }
    /// One or more texts.
    pub fn text(&mut self, name: &str, v: &[&str]) { self.bytes(name, &v.iter().flat_map(|s| s.bytes().chain([0])).collect::<Vec<_>>()) }

    pub fn finish(mut self) -> Vec<u8> {
        self.word(9);
        let (at, names) = (40 + 16, 56 + self.nodes.len());
        let size = names + self.names.len();
        let mut v = Vec::with_capacity(size);
        for w in [0xd00d_feed, size as u32, at as u32, names as u32, 40, 17, 16, 0, self.names.len() as u32, self.nodes.len() as u32] { v.extend(w.to_be_bytes()) }
        // No reserved memory.
        v.extend([0; 16]);
        v.extend(self.nodes);
        v.extend(self.names);
        v
    }
}

/// All properties of a tree by their paths.
#[cfg(test)]
pub fn read(v: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let word = |at: usize| u32::from_be_bytes(v[at..at + 4].try_into().unwrap());
    let text = |at: usize| std::ffi::CStr::from_bytes_until_nul(&v[at..]).unwrap().to_str().unwrap();
    assert_eq!((word(0), word(4) as usize), (0xd00d_feed, v.len()));
    let (mut at, names) = (word(8) as usize, word(12) as usize);
    let end = at + word(36) as usize;
    let (mut path, mut all) = (vec![], std::collections::BTreeMap::new());
    loop {
        at += 4;
        match word(at - 4) {
            1 => { let n = text(at); path.push(n); at += (n.len() + 1).next_multiple_of(4) }
            2 => { path.pop().unwrap(); }
            3 => {
                let n = word(at) as usize;
                let old = all.insert(format!("{}/{}", path.join("/"), text(names + word(at + 4) as usize)), v[at + 8..at + 8 + n].to_vec());
                assert!(old.is_none());
                at += 8 + n.next_multiple_of(4)
            }
            9 => break,
            x => panic!("{x} at {at}"),
        }
    }
    assert!(at == end && path.is_empty());
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_written() {
        let mut t = Tree::default();
        t.node("", |t| {
            t.cells("reg", &[1, 0x0203_0405]);
            t.node("a@1", |t| { t.text("names", &["x", "yz"]); t.bytes("empty", &[]) });
            t.node("b", |t| t.bytes("reg", &[7]));
        });
        let v = t.finish();
        let r = read(&v);
        assert_eq!(r.keys().collect::<Vec<_>>(), ["/a@1/empty", "/a@1/names", "/b/reg", "/reg"]);
        assert_eq!((&r["/reg"][..], &r["/a@1/names"][..], &r["/b/reg"][..], r["/a@1/empty"].len()), (&[0, 0, 0, 1, 2, 3, 4, 5][..], &b"x\0yz\0"[..], &[7][..], 0));
        // Each name is there once, also one that ends another.
        assert!(v.ends_with(b"reg\0names\0empty\0"));
    }
}
