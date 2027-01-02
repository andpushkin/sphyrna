//! Not there yet.
use super::Event;
use crate::Slice;
use std::io::{ErrorKind, Result};
use std::net::{SocketAddrV4, TcpStream};
use std::os::windows::io::AsSocket;
use std::sync::Arc;
use std::time::Duration;

/// What can be watched.
pub trait Source: AsSocket {}
impl<T: AsSocket> Source for T {}

fn later<T>() -> Result<T> { Err(ErrorKind::Unsupported.into()) }
pub struct Waiter(());
impl Waiter {
    pub fn new() -> Result<Arc<Waiter>> { later() }
    pub fn watch<S: Source>(self: &Arc<Self>, _s: S, _id: u64) -> Result<Watched<S>> { later() }
    pub fn wait(&self, _most: Duration, _to: &mut Vec<Event>) -> Result<()> { later() }
}
pub struct Watched<S>(S);
impl<S> Watched<S> { pub fn again(&self, _input: bool, _output: bool) {} }
impl<S> std::ops::Deref for Watched<S> { type Target = S; fn deref(&self) -> &S { &self.0 } }
pub struct Stream(());
impl Stream {
    pub fn connect(_to: SocketAddrV4, _w: &Arc<Waiter>, _id: u64) -> Result<Stream> { later() }
    pub fn from_tcp(_s: TcpStream, _w: &Arc<Waiter>, _id: u64) -> Result<Stream> { later() }
    pub fn connected(&self) -> Result<()> { later() }
    /// # Safety
    /// As on Linux.
    pub unsafe fn send(&self, _from: &[Slice]) -> Result<usize> { later() }
    pub fn write(&self, _b: &[u8]) -> Result<usize> { later() }
    /// # Safety
    /// As on Linux.
    pub unsafe fn peek(&mut self, _to: &[Slice]) -> Result<usize> { later() }
    pub fn seek(&mut self, _at: u32) {}
    pub fn discard(&mut self, _n: usize) {}
    pub fn shutdown(&self) {}
}
