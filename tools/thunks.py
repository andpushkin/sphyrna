#!/usr/bin/env python3
"""Make the table of a library's functions from its C headers.

    thunks.py -o TABLE [-I DIR]... [-D NAME]... [--only NAMES] [--] HEADER...

The C++ compiler itself says what each argument is. A line of the table is

    name result:arguments

with v nothing, i integer or pointer, f float, d double, and (signature) a pointer to a function.
* at the end stands for variable arguments. A structure named with --pair, of 9 to 16 bytes without
floating point numbers, is ii as an argument and p as a result. l is a va_list. Functions with other
structures by value or long double get no line.
"""
import argparse, re, subprocess, sys, tempfile

p = argparse.ArgumentParser()
p.add_argument("-o", required=True); p.add_argument("-I", action="append", default=[])
p.add_argument("-D", action="append", default=[]); p.add_argument("--only")
p.add_argument("--pair", default="", help="structures that are passed in two registers")
p.add_argument("--match", default=".", help="names to take")
p.add_argument("header", nargs="+")
a = p.parse_args()
flags = [f"-I{i}" for i in a.I] + [f"-D{d}" for d in a.D]
includes = "".join(f"#include <{h}>\n" for h in a.header)

def cc(args, text):
    return subprocess.run(["g++", "-std=c++20", "-w", "-fmax-errors=0", "-x", "c++", *flags, *args, "-"], input=text, text=True, capture_output=True)

r = cc(["-E", "-P"], includes)
if r.returncode: sys.exit(r.stderr)
# Everything that looks like a function; the compiler throws out what is none.
names = sorted(set(re.findall(r"\b([A-Za-z_]\w*)\s*\)?\s*\(", r.stdout)))
names = [n for n in names if re.search(a.match, n)]
if a.only: names = [n for n in names if n in a.only.split(",")]

head = "#include <cstdio>\n#include <string>\n#include <type_traits>\n" + includes + r"""
#undef min
#undef max
template<class T> constexpr bool Pair = false PAIRS;
template<class T> std::string kind();
template<class T> struct Function { static std::string sig() { return "?"; } };
template<class R, class... A> std::string sig() { std::string s = (Pair<R> ? "p" : kind<R>()) + ":"; ((s += kind<A>()), ...); return s; }
template<class R, class... A> struct Function<R(A...)> { static std::string sig() { return ::sig<R, A...>(); } };
template<class R, class... A> struct Function<R(A..., ...)> { static std::string sig() { return ::sig<R, A...>() + "*"; } };
template<class R, class... A> struct Function<R(A...) noexcept> { static std::string sig() { return ::sig<R, A...>(); } };
template<class T> std::string kind() {
    using V = std::remove_cv_t<T>;
    if constexpr (Pair<V>) return "ii";
    else if constexpr (std::is_same_v<V, std::decay_t<__builtin_va_list>>) return "l";
    else if constexpr (std::is_void_v<T>) return "v";
    else if constexpr (std::is_same_v<V, float>) return "f";
    else if constexpr (std::is_same_v<V, double>) return "d";
    else if constexpr (std::is_integral_v<T> || std::is_enum_v<T>) return sizeof(T) <= 8 ? "i" : "?";
    else if constexpr (std::is_pointer_v<T> && std::is_function_v<std::remove_pointer_t<T>>) {
        // One that cannot be described is left to the fault handler, as if it were in a structure.
        std::string s = Function<std::remove_pointer_t<T>>::sig();
        return s.find('?') == s.npos ? "(" + s + ")" : "i";
    } else return std::is_pointer_v<T> ? "i" : "?";
}
template<class T> void show(const char *name) { if (std::is_function_v<T>) printf("%s %s\n", name, Function<T>::sig().c_str()); }
#define SHOW(f) show<std::remove_pointer_t<decltype(&::f)>>(#f);
int main() {
"""
head = head.replace("PAIRS", "".join(f"|| (std::is_same_v<T, {t}> && sizeof({t}) > 8 && sizeof({t}) <= 16)" for t in a.pair.split(",") if t))
lines = [f"SHOW({n})" for n in names]
while True:
    with tempfile.TemporaryDirectory() as d:
        r = cc(["-o", d + "/x"], head + "\n".join(lines) + "\n}\n")
        if r.returncode == 0:
            out = subprocess.run([d + "/x"], text=True, capture_output=True, check=True).stdout
            break
    at = head.count("\n") + 1
    wrong = {int(m) - at for m in re.findall(r"<stdin>:(\d+):\d+: (?:error|note: in expansion of macro)", r.stderr)}
    if not any(0 <= k < len(lines) for k in wrong): sys.exit(r.stderr[:3000])
    lines = [l for k, l in enumerate(lines) if k not in wrong]

table = dict(l.split(" ", 1) for l in out.splitlines())
left = sorted(n for n, s in table.items() if "?" in s)
with open(a.o, "w") as f:
    f.write("# Made by tools/thunks.py from " + " ".join(a.header) + "\n")
    f.writelines(f"{n} {s}\n" for n, s in sorted(table.items()) if "?" not in s)
print(f"{a.o}: {len(table) - len(left)} functions; left out: {len(left)} {' '.join(left[:40])}")
