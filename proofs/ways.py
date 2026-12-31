#!/usr/bin/env python3
"""Writes proofs/NAME/Ways.lean: the results of every function, as formulas of its arguments, one for each way through it.

    proofs/ways.py NAME...

It asks Anneal what the compiler made of the functions, runs that with names in place of the arguments, and prints the results.
Nothing depends on this being right, because the proofs let Lean check that these are the ways through the function.
Needed after a change of a function. Works with the version of Anneal that proofs/verify.sh asks for.
"""
import os
import pathlib
import re
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
OUT = HERE.parent / "target/ways"
WIDTH = {"i8": "8", "i16": "16", "i32": "32", "i64": "64", "i128": "128", "isize": "size"}
SCALAR = {"add": "+", "sub": "-", "mul": "*", "bitAnd": "&&&", "bitOr": "|||", "bitXor": "^^^", "shl": "<<<", "shr": ">>>",
          "eq": "=.", "ne": "≠.", "lt": "<.", "le": "≤.", "gt": ">.", "ge": "≥."}
BOOL = {"eq": "==.", "ne": "!=.", "bitAnd": "&&.", "bitOr": "||."}
OPEN = "open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers\n"
PRINT = "module\nprelude\npublic import Captured\npublic import Numbers\nimport Init\n" + OPEN + """
set_option maxRecDepth 100000
noncomputable def ways (b : Body) := symRunPaths b 200 (.lit true) (symEntry b (names 0 ((b.locals.drop 1).take b.argumentCount)))
"""


class Text:
    """Reads what `#reduce` prints: applications, tuples, lists and structures."""
    def __init__(self, text):
        text = re.sub(r"!\.", " !. ", text)
        self.words = re.findall(r"[{}()\[\],⟨⟩]|:=|[^\s{}()\[\],⟨⟩]+", text)
        self.at = 0

    def peek(self): return self.words[self.at] if self.at < len(self.words) else None

    def next(self):
        self.at += 1
        return self.words[self.at - 1]

    def expect(self, word):
        got = self.next()
        if got != word: raise SyntaxError(f"{got} where {word} should be")

    def many(self, end):
        found = []
        while self.peek() != end:
            found.append(self.whole())
            if self.peek() == ",": self.next()
        self.next()
        return found

    def part(self):
        word = self.next()
        if word == "(":
            found = self.many(")")
            r = found[0] if len(found) == 1 else ("tuple", *found)
        elif word == "[": r = ("list", *self.many("]"))
        elif word == "⟨": r = self.many("⟩")[0]
        elif word == "!.": r = ("not", self.part())
        elif word == "{":
            r = {}
            while self.peek() != "}":
                name = self.next()
                self.expect(":=")
                r[name] = self.whole()
                if self.peek() == ",": self.next()
            self.next()
        else: r = word
        while self.peek() == ".not":
            self.next()
            r = ("not", r)
        return r

    def whole(self):
        parts = [self.part()]
        while self.peek() not in (None, ")", "]", "}", ",", "⟩", "some", "none"): parts.append(self.part())
        return parts[0] if len(parts) == 1 else tuple(parts)


def last(name): return name.split(".")[-1]


def formula(e):
    """The text, and whether it can be an operand as it is."""
    if isinstance(e, str): return "." + last(e) if "." in e else e, True
    head, args = last(e[0]), e[1:]
    if head == "not": return "!." + argument(args[0]), True
    if head == "var" and len(args) == 1: return f"abool {args[0]}", True
    if head == "var": return f"a{'s' * (args[2] == 'true')}{WIDTH[last(args[1])]} {args[0]}", True
    if head == "lit" and isinstance(args[0], dict): return constant("c", args[0]), True
    if head == "lit": return f"SymBool.lit {args[0]}", True
    if head in ("binOp", "shift", "cmp"): return f"{operand(args[1])} {SCALAR[last(args[0])]} {operand(args[2])}", False
    if head == "bin": return f"{operand(args[1])} {BOOL[last(args[0])]} {operand(args[2])}", False
    if head == "unOp" and last(args[0]) == "not": return f"~~~{operand(args[1])}", False
    if head == "cast": return f"SymScalar.cast .{last(args[0])} {args[1]} {argument(args[2])}", True
    raise ValueError(e)


def constant(letter, v): return f"{letter}{'s' * (v['signed'] == 'true')}{WIDTH[last(v['width'])]} {v['bits']['toFin']}"


def operand(e):
    text, alone = formula(e)
    return text if alone else f"({text})"


def argument(e): return f"({formula(e)[0]})"


def result(v):
    head, v = last(v[0]), v[1]
    if head != "conc": return f".{head} {argument(v)}"
    if last(v[0]) == "bool": return f".conc (.bool {v[1]})"
    v = v[1]
    return f".conc (.scalar (word .{last(v['width'])} {v['signed']} {v['bits']['toFin']}))"


def lean(tools, where, *args):
    return subprocess.run([tools / "lean/bin/lean", *args], cwd=where, capture_output=True, text=True,
                          env=os.environ | {"LEAN_PATH": f"{tools}/share/anneal/prebuilt/lib:{where}"})


def make(name, tools):
    # That there is no proof yet does not matter here. The formulas must not be of an older version, though.
    out = OUT / name
    shutil.rmtree(out / "lean", ignore_errors=True)
    out.mkdir(parents=True, exist_ok=True)
    request = HERE / name / "request.json"
    r = subprocess.run(["cargo", "anneal", "verify", "--request", request, "--artifacts", out / "run", "--overwrite-artifacts"],
                       capture_output=True, text=True)
    captured = out / "run/capture/Captured.lean"
    if not captured.exists(): sys.exit(r.stdout + r.stderr)
    where = out / "lean"
    where.mkdir()
    shutil.copy(captured, where)
    for m in ("Words", "Numbers"): shutil.copy(HERE / f"{m}.lean", where)
    for m in ("Captured", "Words", "Numbers"):
        r = lean(tools, where, "-o", f"{m}.olean", "-i", f"{m}.ilean", f"{m}.lean")
        if r.returncode: sys.exit(r.stdout + r.stderr)
    text = captured.read_text()
    names = []
    for part in text.split("\ndef body_")[1:]:
        if not re.match(r"\d+ :", part): continue
        letters = re.search(r"identity := (.*)", part[part.index("identity"):] + "\n", re.S)[1].split("isExternal")[0]
        names.append("".join(chr(int(c)) for c in re.findall(r"Char\.ofNat (\d+)", letters)).split("::")[-1])
    (where / "Print.lean").write_text(PRINT + "".join(f"#reduce (proofs := false) ways Captured.body_{k}\n" for k in range(len(names))))
    printed = Text(lean(tools, where, "Print.lean").stdout)
    lines = ["/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/",
             "module\nprelude\npublic import Numbers\n\n@[expose] public section\n\nnamespace Ways\n\n" + OPEN]
    for k, function in enumerate(names):
        if printed.next() != "some": sys.exit(f"{name}: {function} has something that cannot be run with names")
        found = printed.part()[1:]
        body = ",\n   ".join(f"({formula(w[1])[0]}, {result(w[2])})" for w in found)
        lines.append(f"/-- Function {k}. -/\ndef {function} : List (SymBool × SymVal) :=\n  [{body}]\n")
        print(f"{name}: {function}, {len(found)} ways")
    lines.append(f"def every : List (List (SymBool × SymVal)) := [{', '.join(names)}]\n")
    (HERE / name / "Ways.lean").write_text("\n".join(lines) + "\nend Ways\n\nend\n")


cache = pathlib.Path(os.environ.get("XDG_CACHE_HOME", pathlib.Path.home() / ".cache")) / "anneal/toolchain"
found = [p.parent for p in cache.glob("*/lean")]
if len(found) != 1: sys.exit(f"there should be one version of Anneal in {cache}")
for n in sys.argv[1:] or sys.exit(__doc__): make(n, found[0])
