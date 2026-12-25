#!/usr/bin/env python3
"""Write the machine lists the unit tests read, describe-ARCH.json, from what
a real qemu-system-ARCH answers.

    tests/fixtures/generate-machines.py QEMU-SYSTEM-MIPS64 > tests/fixtures/describe-mips64.json

Each file is the `query-sgi-machines` reply, with the `check-sgi-machine`
answers for the machines the tests use beside it as `configurations`. No value
is edited. Regenerate them whenever the QEMU pin moves.
"""
import json
import subprocess
import sys

# Machine, processors, node boards and, where it is not the default, the
# processor module.
STANDARD = """
fuel.1.1 o2.1.1 o2.1.1.r5000-200mhz-1mb o2.1.1.r12000-400mhz-2mb o2plus.1.1
octane.1.1 octane.2.1 octane2.1.1 octane2.2.1 indigo.1.1 indigo.1.1.r3000a-33-0m
onyx2-deskside.4.2 onyx2-deskside.2.1 onyx2-rack.1.1 onyx2-rack.2.2
onyx2-rack.4.2 onyx2-rack.3.2 onyx3000.8.2 onyx3000.8.2.r14000-600mhz-8mb
onyx3400.16.4 onyx350.4.1 onyx350.4.1.r16000-1000mhz-16mb onyx4.4.1
origin200.1.1 origin200.2.1 origin200.2.1.r12000-270mhz-4mb
origin200.2.1.r10000-180mhz-2mb origin200.4.2 origin2000-deskside.2.1
origin2000-deskside.4.2 origin2000-rack.8.4 origin300.2.1 origin300.4.1
origin300.4.2 origin3200.8.2 origin3200.4.2 origin3200.8.2.r14000-600mhz-8mb
origin3400.16.4 origin350.4.1 origin350.4.1.r16000-1000mhz-16mb
origin3900.16.4 origin3900.192.48 origin3900.512.128 tezro.4.1 tezro.2.1 tezro.1.1
tezro.4.1.r16000-800mhz-8mb-rev22 tezro.4.1.r16000-1000mhz-16mb
tezro-rack.4.1 magnum.1.1
""".split()

C_BRICKS = [{"type": "c-brick", "at": at, "nodes": [4]} for at in ("001c04", "001c07")]
ORIGIN3400 = [{"type": "c-brick", "at": at, "nodes": [4]} for at in ("001c04", "001c07", "001c10", "001c13")] + [
    {"type": "i-brick", "at": "001i16"},
    {"type": "r-brick", "at": "001r20"},
]
# The Origin 3400 that docs/usage.md makes and changes.
USAGE = [
    {"type": "c-brick", "at": "001c10", "nodes": [4]},
    {"type": "c-brick", "at": "001c04", "nodes": [2]},
    {"type": "i-brick", "at": "001i14"},
    {"type": "r-brick", "at": "001r19"},
]
ONYX2 = [{"type": "onyx2", "at": at, "nodes": [2, 2]} for at in "123"]
# Machines that list their modules.
LISTED = [
    ("origin200", [{"type": "origin200-gigachannel-module", "at": "0", "nodes": [1]}]),
    ("origin200", [{"type": "origin200-gigachannel-module", "at": "0", "nodes": [2]}]),
    ("origin3200", C_BRICKS + [{"type": "i-brick", "at": "001i14"}, {"type": "i-brick", "at": "001i11"}]),
    ("origin3200", C_BRICKS + [{"type": "i-brick", "at": "001i11"}]),
    ("origin3200", C_BRICKS[::-1] + [{"type": "i-brick", "at": "001i14"}]),
    ("origin3200", C_BRICKS[:1] + [{"type": "i-brick", "at": "001i14"}]),
    ("origin3200", C_BRICKS + [{"type": "i-brick", "at": "001i17"}, {"type": "i-brick", "at": "001i11"}]),
    (
        "origin3400",
        [
            {"type": "c-brick", "at": "001c10", "nodes": [4]},
            {"type": "i-brick", "at": "001i14"},
            {"type": "r-brick", "at": "001r19"},
            {"type": "c-brick", "at": "001c04", "nodes": [2]},
        ],
    ),
    (
        "origin3900",
        [{"type": "cx-brick", "at": "001c07", "nodes": [4, 4, 4, 0]}, {"type": "i-brick", "at": "001i16"}],
    ),
    ("origin3400", [brick for brick in ORIGIN3400 if brick["at"] != "001c07"]),
    ("origin3400", USAGE),
    ("origin3400", USAGE + [{"type": "i-brick", "at": "001i11"}]),
    ("origin3400", USAGE + [{"type": "i-brick", "at": "001i17"}]),
    ("origin300", [{"type": "origin300-module", "at": "2", "nodes": [2]}]),
    ("onyx2-rack", ONYX2),
    ("onyx2-rack", ONYX2[:2]),
    ("onyx2-rack", ONYX2[:1]),
    ("onyx2-rack", ONYX2[::2]),
]


def main():
    child = subprocess.Popen(
        [sys.argv[1], "-M", "none", "-qmp", "stdio", "-nodefaults", "-display", "none"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    child.stdout.readline()

    def ask(command, **arguments):
        json.dump({"execute": command, "arguments": arguments}, child.stdin)
        child.stdin.write("\n")
        child.stdin.flush()
        reply = json.loads(child.stdout.readline())
        return reply.get("return") or sys.exit(f"{arguments}: {reply}")

    def configuration(**request):
        answer = ask("check-sgi-machine", **request)
        if answer["problems"]:
            sys.exit(f"{request}: {answer['problems']}")
        return {"machine": request["machine"], **answer["configuration"]}

    child.stdin.write('{"execute": "qmp_capabilities"}\n')
    child.stdin.flush()
    child.stdout.readline()
    reply = ask("query-sgi-machines")
    known = {machine["name"] for machine in reply["machines"]}
    configurations = []
    for text in STANDARD:
        name, smp, nodes, *processor = text.split(".")
        if name in known:
            request = {"machine": name, "smp": int(smp), "nodes": int(nodes)}
            request.update(processor=processor[0]) if processor else None
            configurations.append(configuration(**request))
    configurations += [
        {"listed": True, **configuration(machine=name, modules=modules)}
        for name, modules in LISTED
        if name in known
    ]
    child.kill()
    child.wait()

    # One record to a line, so a regenerated fixture diffs by record.
    print("{")
    print(f' "schema": {json.dumps(reply["schema"])},')
    print(f' "target": {json.dumps(reply["target"])},')
    fields = {key: reply[key] for key in ("machines", "modules", "properties")}
    fields["configurations"] = configurations
    print(
        ",\n".join(
            f' "{key}": [\n' + ",\n".join(" " + json.dumps(r, sort_keys=True) for r in records) + "\n ]"
            for key, records in fields.items()
        )
    )
    print("}")


main()
