# SPDX-License-Identifier: MPL-2.0
"""Read-only dispatch inventory. A matching arm is NOT a semantic pass.

Python >= 3.11. Optional --player uses pefile and capstone for x86 immediate
comparisons. Do not infer absence from those comparisons: code generators
may also use subtraction chains and indexed branches.
"""
import argparse
import re
import struct
from pathlib import Path

SRC = Path(__file__).resolve().parents[1] / "src"


def arms(file, begin, indent, lengths=False):
    text = (SRC / (file+".rs")).read_text()
    body = text.split(begin, 1)[1].split("\n"+" "*indent+"_ =>", 1)[0]
    if lengths:
        # rustfmt wraps a literal on its own line after long alternatives.
        body = re.sub(r"=> \{\s*(\d+)\s*\}", r"=> \1,", body)
    result = {}
    # Restrict to rustfmt's top-level arms. Include wrapped alternatives.
    pending = ""
    for line in body.splitlines():
        if not re.match(r"^ {%d}[0-9|]" % indent, line):
            continue
        lhs, arrow, rhs = line.partition("=>")
        pending += lhs.strip()
        if not arrow:
            continue
        if pending:
            for field in pending.split(" if ")[0].split("|"):
                limits = [int(s, 0) for s in field.split("..=")]
                for opcode in range(limits[0], limits[-1]+1):
                    value = int(rhs.strip().rstrip(",")) if lengths else None
                    if opcode in result and result[opcode] != value:
                        raise ValueError(f"{file} conflicting arity {opcode:#x}")
                    result[opcode] = value
        pending = ""
    if pending or not result:
        raise ValueError(f"Check {file} match formatting")
    return result


def scenario(path):
    with path.open("rb") as f:
        magic, n = struct.unpack("<12sI", f.read(16))
        if magic == b"GAMEDAT PAC2" and n <= 1000000:
            names = [f.read(32).split(b"\0")[0].lower() for _ in range(n)]
            i = next(i for i, name in enumerate(names)
                     if name in (b"scenario.dat", b"dlscenario.dat"))
            f.seek(16 + 32*n + 8*i)
            off, size = struct.unpack("<II", f.read(8))
            f.seek(16 + 40*n + off)
        else:
            f.seek(0)
            size = path.stat().st_size
        if size > 256 * 1024**2:
            raise ValueError("scenario too large")
        data = f.read(size)
    if len(data) != size or not data.startswith(b"PJADV_SF0001"):
        raise ValueError("missing SF0001")
    pos, codes, invalid = 32, set(), set()
    extended = dual = elapsed = False
    while pos < size:
        op, = struct.unpack_from("<I", data, pos)
        length = {0x80030B14: 21, 0x01040805: 6, 0x00200C02: 1, 0x00201B02: 1, 0x01008103: 1, 0x80030E02: 3, 0x80000202: 3, 0x04020408: 9, 0x04031505: 3, 0x04050203: 4}.get(op, op & 255)
        extended |= op in (0x00100D02, 0x00200D01, 0x05020005, 0x00101B02)
        dual |= op in (0x00101902, 0x00101C02, 0x05020005, 0x05060404, 0x05040002)
        elapsed |= op == 0x00410103
        if op == 0x01002701 and extended and not (dual or elapsed):
            length = 2
        if op == 0x01008002:
            count, = struct.unpack_from("<I", data, pos+4)
            codes.add(op)
            pos += 4*(count+2)
            continue
        if not 1 <= length <= 127:
            invalid.add(op)
            length = 1
        else:
            codes.add(op)
        pos += length*4
    if pos != size:
        raise ValueError("truncated operands")
    if invalid:
        print("non-instruction words", sorted(map(hex, invalid)))
    return codes


def dispatch_words(instructions):
    """Include fall-through subtract chains like 4077C8 in the 2004 player.

    Only carry a difference across equal/not-equal branches. No arithmetic
    state survives a call or another instruction that could clobber EAX.
    """
    base = None
    for addr, size, mnemonic, operand in instructions:
        if mnemonic in ("je", "jne"):
            continue
        if mnemonic in ("cmp", "sub") and re.fullmatch("eax, (0x[0-9a-f]+|[0-9]+)", operand):
            immediate = int(operand[5:], 0)
            value = (immediate + (base or 0)) & 0xffffffff
            if 0x100000 <= value and 1 <= (value & 255) <= 127:
                yield value
            if mnemonic == "sub":
                base = value
        else:
            base = None


def comparisons(path):
    import capstone
    import pefile
    lo, hi = DISPATCH[path.name.lower()]
    with pefile.PE(str(path), fast_load=True) as pe:
        base = pe.OPTIONAL_HEADER.ImageBase
        data = pe.get_data(lo-base, hi-lo)
    md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_32)
    md.skipdata = True
    instructions = list(md.disasm_lite(data, lo))
    candidates = set(dispatch_words(instructions))
    # Keep these in the raw inventory, but show where the compared register
    # came from. These constants are not evidence of an opcode handler.
    for i, (address, _, op, operand) in enumerate(instructions):
        if op != "cmp" or i < 4:
            continue
        before = [x[2:] for x in instructions[i-4:i]]
        if operand == "eax, 0x40000001" and ("add", "esi, 4") in before:
            print(f"PJADV {path.name} {address:#x} weather operand comparison {operand[5:]}")
        if operand in ("eax, 0xffff0001", "eax, 0xffff0004") and (
                "mov", "eax, dword ptr [0x44f314]") in before:
            print(f"PJADV {path.name} {address:#x} button destination comparison {operand[5:]}")
    if len(candidates) < 100:
        raise ValueError("unrecognized dispatcher build")
    return candidates


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--pajamas", type=Path, nargs="+", default=[])
    args.add_argument("--player", type=Path, nargs="+", default=[])
    args.add_argument("--list-missing", action="store_true")
    args.add_argument("--require-dispatch", action="store_true",
                      help="fail on absent dispatch, independent of gameplay")
    opt = args.parse_args()
    if opt.require_dispatch and not (opt.pajamas and opt.player):
        args.error("--require-dispatch requires --pajamas and --player")
    incomplete = False

    def report(label, reference, impl):
        nonlocal incomplete
        absent = sorted(reference - impl.keys())
        incomplete |= bool(absent)
        print(label, "arms", len(reference)-len(absent), "of", len(reference), "absent", len(absent))
        if opt.list_missing:
            print(" ".join(map(hex, absent)))

    pj = arms("pajamas", "s.pc += 4 * instruction_words(op);\n        match op {", 12)
    print("PJADV dispatch", len(pj))
    scenarios = set()
    for kind, paths, read in [("scenarios", opt.pajamas, scenario),
                              ("comparison candidates", opt.player, comparisons)]:
        union = set()
        for path in paths:
            codes = read(path)
            report(f"PJADV {kind} {path.parent.name}", codes, pj)
            union.update(codes)
        if union:
            report("PJADV "+kind+" union", union, pj)
            if kind == "scenarios":
                scenarios = union
            elif scenarios:
                report("PJADV candidates absent from scenarios", union - scenarios, pj)
                report("PJADV scenarios and candidates combined", union | scenarios, pj)

    if opt.require_dispatch and incomplete:
        raise SystemExit("Incomplete dispatch")


if __name__ == "__main__":
    main()
