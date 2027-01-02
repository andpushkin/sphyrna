//! What a connection has received, where the system cannot look at it without taking it: Windows, and Linux before 6.9 with TCP.
use crate::Slice;
use std::mem::MaybeUninit;

/// Before `first` all is discarded, and `next` is where to peek.
#[derive(Default)]
pub struct Kept { got: Vec<u8>, first: usize, next: usize }
impl Kept {
    /// Whether everything was looked at, so that there has to be more from the socket.
    pub fn is_seen(&self) -> bool { self.next == self.got.len() }
    /// Room for `most` bytes more.
    pub fn room(&mut self, most: usize) -> &mut [MaybeUninit<u8>] {
        // What was discarded makes room. That is never more to move than was received since the last time.
        if self.first >= self.got.len() - self.first {
            self.got.drain(..self.first);
            (self.next, self.first) = (self.next - self.first, 0)
        }
        self.got.reserve(most);
        &mut self.got.spare_capacity_mut()[..most]
    }
    /// So many bytes came.
    /// # Safety
    /// They were written to the start of `room`, and nothing else was called in between.
    pub unsafe fn came(&mut self, n: usize) { self.got.set_len(self.got.len() + n) }
    /// Copies what was not looked at yet.
    /// # Safety
    /// The pieces are memory of this program that stays until the end of the call.
    pub unsafe fn look(&mut self, to: &[Slice]) -> usize {
        let mut from = &self.got[self.next..];
        for p in to {
            let n = p.len.min(from.len());
            std::ptr::copy_nonoverlapping(from.as_ptr(), p.at, n);
            from = &from[n..]
        }
        let n = self.got.len() - self.next - from.len();
        self.next += n;
        n
    }
    pub fn seek(&mut self, at: u32) { self.next = (self.first + at as usize).min(self.got.len()) }
    pub fn discard(&mut self, n: usize) {
        self.first = (self.first + n).min(self.got.len());
        self.next = self.next.max(self.first)
    }
}
