//! Machines for x86-64 that are translated or interpreted. `sphyrna boot` starts this. On Windows nothing does, and it is only for tests of all that is around the processor.
fn main() {
    sphyrna::begin();
    sphyrna::boot::main(std::env::args_os().skip(1), sphyrna::engine::x86_64::ENGINE)
}
