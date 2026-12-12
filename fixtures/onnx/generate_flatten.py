"""Regenerate the small ONNX Flatten graph used by the CPU integration test."""

from pathlib import Path


def varint(value):
    encoded = bytearray()
    while value >= 128:
        encoded.append((value & 127) | 128)
        value >>= 7
    encoded.append(value)
    return bytes(encoded)


def integer(field, value):
    return varint(field << 3) + varint(value)


def message(field, value):
    return varint((field << 3) | 2) + varint(len(value)) + value


def tensor_info(name, dimensions):
    shape = b"".join(message(1, integer(1, dimension)) for dimension in dimensions)
    tensor_type = integer(1, 1) + message(2, shape)
    return message(1, name) + message(2, message(1, tensor_type))


def main():
    node = message(1, b"pixels") + message(2, b"embedding") + message(4, b"Flatten")
    graph = (
        message(1, node)
        + message(2, b"OpenLensFixture")
        + message(11, tensor_info(b"pixels", [1, 3, 2, 2]))
        + message(12, tensor_info(b"embedding", [1, 12]))
    )
    model = integer(1, 8) + message(7, graph) + message(8, integer(2, 13))
    Path(__file__).with_name("flatten.onnx").write_bytes(model)


if __name__ == "__main__":
    main()
