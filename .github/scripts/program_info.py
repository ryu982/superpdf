"""What a Windows program is built with and needs, one line each, to compare a build with the last release."""
import re
import struct
import sys


def info(path):
    b = open(path, "rb").read()
    pe = struct.unpack_from("<I", b, 0x3C)[0]
    machine, count, _, _, _, size, _ = struct.unpack_from("<HHIIIHH", b, pe + 4)
    opt = pe + 24
    _, major, minor = struct.unpack_from("<HBB", b, opt)
    dirs = [struct.unpack_from("<II", b, opt + 112 + 8 * i) for i in range(16)]
    sections = [struct.unpack_from("<8sIIII", b, opt + size + 40 * i) for i in range(count)]

    def at(rva):
        return next(rva - va + raw for _, vs, va, rs, raw in sections if va <= rva < va + max(vs, rs))

    needs, entry = set(), at(dirs[1][0])
    while (name := struct.unpack_from("<I", b, entry + 12)[0]) != 0:
        start = at(name)
        needs.add(b[start : b.index(0, start)].decode().lower())
        entry += 20
    version = b.find("VS_VERSION_INFO".encode("utf-16le"))
    strings = re.split("[\0-\x1f]+", b[version : version + 700].decode("utf-16le", "ignore"))
    fields = {k: strings[i + 1] for i, k in enumerate(strings[:-1]) if k in ("ProductName", "ProductVersion", "CompanyName")}
    return {"machine": hex(machine), "linker": f"{major}.{minor}", "bytes": len(b), "signed": dirs[4][1] > 0, **fields, "needs": sorted(needs)}


old, new = (info(p) for p in sys.argv[1:3])
for key in new:
    if key != "needs":
        print(f"{key}: {old.get(key)} -> {new[key]}")
print("needs no longer:", sorted(set(old["needs"]) - set(new["needs"])) or "-")
print("needs in addition:", sorted(set(new["needs"]) - set(old["needs"])) or "-")
