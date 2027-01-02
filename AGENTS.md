# Before a pull request

For AI agents that change this repository, and good for people too. Go through the list before `gh pr create`. What does not apply to the change may be skipped;
what applies and could not be done has to be said in the pull request, with the reason.

## The list

1. **The branch is new and comes from the newest `main`.** `git fetch`, then branch from `origin/main`. Never push to `main`, and never rewrite it.
2. **It compiles without warnings on both architectures**, as in CI. Each of them leaves out code of the other:

   ```sh
   RUSTFLAGS="-D warnings" cargo check --tests --examples --workspace
   RUSTFLAGS="-D warnings" cargo check --tests --examples --target x86_64-unknown-linux-musl -p sphyrna -p sphyrna-kvm -p sphyrna-x86 -p sphyrna-bridge
   dev/run.sh cargo check --target x86_64-pc-windows-gnu -p sphyrna --bin sphyrna
   ```

   The second is for arm64 computers. `gui` is a workspace of its own: `gui/in-container.sh cargo test --locked --features driver`.
3. **The unit tests pass**: `cargo test --release --workspace`. No computer runs all of them: [which run where](docs/STATUS.md#unit-tests).
   Say which did not run here.
4. **What is new has a test, and a repaired bug has one that failed before.** Run it once without the repair to see that.
   Translated code is compared with the interpreter, as in `crates/sphyrna-kvm/src/x86/tests.rs`.
5. **New arithmetic is proven with Anneal**: [see below](#what-to-prove-with-anneal).
6. **The whole thing was tried, not only its parts**: for machines `tests/machine/run.py GUEST` and `tests/machine/image.py GUEST`, for programs
   `tests/programs.sh`, for 32-bit code `tests/test386.sh`, for packages `packaging/build.sh` and `packaging/test.sh`.
7. **Nothing became slower.** For changes of a translator, an engine, memory or a device, measure the old and the new build by turns
   [on one computer](docs/SPEED_HISTORY.md#by-hand). Numbers of two different runs or computers say nothing. CI fails at 7 % for one test or 4 % for a group. Whether a slowdown is worth
   it is the owner's decision.
8. **No `unsafe` and no copying of memory that could be avoided.** Each new `unsafe` has a `// SAFETY:` comment that says why it is right.
9. **Modules stay apart**: one program has one engine, and what Linux and Windows do in different ways is in `sphyrna-host`. See [docs/MODULES.md](docs/MODULES.md).
10. **The documentation is still true**: README for users and short, details in `docs/`. Numbers in it change too: how many tests there are
    and how many functions are proven. Known gaps are in [docs/STATUS.md](docs/STATUS.md#known-gaps).
11. **Nothing private is in it**: no keys, e-mail addresses, names of computers or paths of a home directory. Read `git diff origin/main` once as a whole.

## What to prove with Anneal

[Anneal](https://github.com/google/anneal) lets Lean check a proof about what the compiler made of a function. Ask for every change: **is there new arithmetic that a wrong
bit would turn into a wrong address, a wrong instruction or a wrong place on a disk?** Then it belongs in a proof, in the same pull request:

- addresses of the guest and of the host, page tables, limits of memory
- fields of instructions, flags, masks, shifts, extended signs
- places in caches and tables, tags, numbers of registers

How, with all details in [docs/STATUS.md](docs/STATUS.md#proofs):

1. Move the arithmetic into a small function in `src/numbers.rs` of its crate, and call that everywhere instead of writing it again.
   Anneal takes whole numbers, `bool` and `char` only: no calls, loops, division, structures, `Option` or pointers.
2. Add the function **at the end** of the file. Proofs know functions by their order there, so one in the middle breaks all that follow.
3. Say in `proofs/NAME/Spec.lean` what it should do, in natural numbers and not as a copy of the Rust code. If a comment claims
   more, such as "no address gets the same place twice", state and prove that as well.
4. Add it to `roots` in `request.json`, run `proofs/ways.py NAME`, and write `Proof.lean`.
5. Run `proofs/docker.sh`. It needs x86-64; elsewhere the job "Proofs" in CI decides, and until then the proof is not checked.

No `sorry` and no new `axiom`. Do not make a specification weaker to get a proof through: then the code or the specification is wrong, and that is worth knowing.

What Anneal cannot take needs a unit test that compares many values with a simple version, and a line in the pull request that it is tested and not proven.

## The pull request

- One subject. Small commits, whose first line says what is different now for somebody who uses or reads it.
- The text says what changed, why, how it was checked, and what was not. Results are those of commands that really ran.
- It describes the change, not the tool that wrote it: no lines about AI as author.
- `gh pr merge --auto --rebase` merges it when the required checks are green. If one fails, read its log before starting it again. Never switch off
  a check or a test to get through.
- Releases and tags only when the owner asks for them.
