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
