#!/usr/bin/env python3
"""Verify the five network runtimes embedded in an RC49.1 ELF."""

from pathlib import Path
import sys


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def c_string(value):
    # The binary contains a NUL byte, not the printable text \x00.
    return value.encode("ascii") + bytes((0,))


def main():
    if len(sys.argv) != 3:
        raise SystemExit(
            "Usage: verify_rc491_elf.py <monkey-mount-root> <elf>"
        )

    root = Path(sys.argv[1]).resolve()
    elf = Path(sys.argv[2])

    if not elf.is_absolute():
        elf = root / elf

    data = elf.read_bytes()

    require(
        data.startswith(b"\x7fELF") and b"Dual ON" in data,
        "Invalid RC49.1 Dual ELF",
    )

    base = root / "vendor/kraken-runtime/vendor"

    for i in range(5):
        suffix = "" if i == 2 else "-05" + str(i)

        network = (
            base
            / ("banana-ampr-network" + suffix)
            / "libSceAmpr.sprx"
        )

        normal = (
            base / "ampr-emu-ng"
            / (
                "libSceAmpr"
                + ("" if i == 0 else "-0.5." + str(i))
                + ".sprx"
            )
        )

        for p in (network, normal):
            blob = p.read_bytes()

            require(
                len(blob) >= 100000 and blob in data,
                f"Missing embedded runtime: {p}",
            )

            print("EMBEDDED", p)

            if p == network:
                banner = (
                    f"BNET connected AMPR 0.5.{i} Network"
                ).encode("ascii")

                require(
                    banner in blob,
                    f"Incorrect network runtime identity: {p}",
                )

                for marker in (
                    "/app0/banana-replicas-2.bin",
                    "/app0/banana-dual.stats",
                ):
                    require(
                        c_string(marker) in blob,
                        f"Missing binary marker {marker}: {p}",
                    )

                    print("VERIFIED C STRING", marker)

    print("ALL FIVE NETWORK RUNTIMES VERIFIED")
    print("ELF:", elf)
    print("Bytes:", len(data))


if __name__ == "__main__":
    main()
