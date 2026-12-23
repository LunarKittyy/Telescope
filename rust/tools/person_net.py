#!/usr/bin/env python3
"""Writes crates/core/assets/person_net.f16, the weights core::person_net runs: every convolution's weights and offsets of MediaPipe's
selfie_segmenter_landscape.tflite (Apache 2.0) in the order the model runs them, as little-endian 16-bit floats.
Usage: person_net.py selfie_segmenter_landscape.tflite"""
import struct
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates/core/assets/person_net.f16"
CONV, DEPTHWISE, CUSTOM, DEQUANTIZE, FLOAT16 = 3, 4, 32, 6, 1


def main() -> None:
    data = Path(sys.argv[1]).read_bytes()

    def at(fmt, o):
        return struct.unpack_from("<" + fmt, data, o)[0]

    def field(table, k):
        vtable = table - at("i", table)
        offset = at("H", vtable + 4 + 2 * k) if 4 + 2 * k < at("H", vtable) else 0
        return table + offset if offset else 0

    def vector(table, k):
        f = field(table, k)
        return (f + at("I", f) + 4, at("I", f + at("I", f))) if f else (0, 0)

    def tables(table, k):
        start, n = vector(table, k)
        return [start + 4 * i + at("I", start + 4 * i) for i in range(n)]

    def number(table, k, fmt="i"):
        return at(fmt, field(table, k)) if field(table, k) else 0

    model = at("I", 0)
    codes = [max(number(c, 0, "b"), number(c, 3)) for c in tables(model, 1)]
    graph, buffers = tables(model, 2)[0], tables(model, 4)
    tensors = tables(graph, 0)
    halves, out = {}, bytearray()
    for op in tables(graph, 3):
        start, n = vector(op, 1)
        inputs = [at("i", start + 4 * i) for i in range(n)]
        code = codes[number(op, 0)]
        if code == DEQUANTIZE:
            halves[at("i", vector(op, 2)[0])] = inputs[0]
        elif code in (CONV, DEPTHWISE, CUSTOM):
            for tensor in inputs[1:3]:
                tensor = tensors[halves.get(tensor, tensor)]
                if number(tensor, 1, "b") != FLOAT16:
                    sys.exit("This model's weights aren't 16-bit floats, so it isn't the one person_net.rs describes")
                start, n = vector(buffers[number(tensor, 2, "I")], 0)
                out += data[start:start + n]
    OUT.write_bytes(out)
    print(f"{OUT.name}: {len(out)} bytes")


if __name__ == "__main__":
    main()
