#!/usr/bin/env python3
"""Guard the desktop contract sample fixtures against drift and corruption.

Every JSON sample under `tests/fixtures/contract/samples/` must match its checked-in
SHA-256 digest. When a sibling `../somewhere/contract/samples/` checkout is present
(local development or CI with the canonical repo beside this one), each sample must
also be byte-identical to its canonical twin.

`--self-test` verifies that a missing file, a corrupted file and a drifted sibling
all fail with exit code 1.
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SAMPLES_REL = Path("tests/fixtures/contract/samples")
SAMPLES = ROOT / SAMPLES_REL
SIBLING_REPO = ROOT.parent / "somewhere"
SIBLING = SIBLING_REPO / "contract" / "samples"

MANIFEST = {
    "kernel-journal-start-machine.json": "11668004bf2c76eaab6792d377598fb88b0604286c5a7ce9e275dd55fcd3e76b",
    "kernel-operation-start-accepted.json": "e8621f5081c40888c2bd2d9b9b6eecd172ce658881d88f3b1f3194c00191552b",
    "kernel-view-daemon.json": "ba26efefda267d7d907f9eb60487a8d91a42a54de044b2d5d6f44fe5c64de14a",
    "kernel-view-decisions.json": "3b19ede47154c4535e7bc97ad92054519f671a96e7840dd48079d16c9e6979bb",
    "kernel-view-machines.json": "80e9ed6a8083fcfe0944750448ea7b578768938eb62c77d3d71391df1e3764ac",
    "kernel-view-providers.json": "1f6c14cc43407212c32fc33ff82e2d7c065db98f8cfa6847dc07a00cb130cc4b",
    "kernel-view-readiness.json": "a24ff73fdef21619e2234e93dc3a994ce25c37e771a9c814bd51ad3eec45bb74",
    "kernel-view-registry.json": "a17ec732360bea888b3f1e318fdb3eb5774c163e1626620ecd8d87eeecc79a73",
    "kernel-view-rules.json": "77f6f71646dc5c0d69502071e0ad6cad056f5429808c9e5f078996475d885a36",
    "kernel-view-vpn.json": "ff1470b6730cef7470f8aced22e9b02031a6d62385a9974c738f525a1a09fb44",
}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def check_samples(
    samples_dir: Path,
    sibling_dir: Path | None,
    manifest: dict[str, str] = MANIFEST,
) -> list[str]:
    errors: list[str] = []
    if not samples_dir.is_dir():
        return [f"{samples_dir}: contract samples directory is missing"]

    present = {
        path.name for path in samples_dir.iterdir() if path.is_file() and path.suffix == ".json"
    }
    for name in sorted(set(manifest) - present):
        errors.append(f"{name}: missing desktop contract sample")
    for name in sorted(present - set(manifest)):
        errors.append(f"{name}: unexpected desktop contract sample (not in manifest)")

    for name in sorted(set(manifest) & present):
        data = (samples_dir / name).read_bytes()
        digest = sha256(data)
        if digest != manifest[name]:
            errors.append(
                f"{name}: SHA-256 mismatch (expected {manifest[name]}, got {digest})"
            )

    if sibling_dir is not None:
        if not sibling_dir.is_dir():
            errors.append(
                f"{sibling_dir}: canonical sibling samples directory is missing"
            )
        else:
            for name in sorted(manifest):
                desktop = samples_dir / name
                canonical = sibling_dir / name
                if not desktop.is_file():
                    continue
                if not canonical.is_file():
                    errors.append(
                        f"{name}: canonical sibling sample is missing ({canonical})"
                    )
                    continue
                if desktop.read_bytes() != canonical.read_bytes():
                    errors.append(
                        f"{name}: drifted from canonical sibling {canonical}"
                    )

    return errors


def run(samples_dir: Path, sibling_dir: Path | None) -> int:
    errors = check_samples(samples_dir, sibling_dir)
    if errors:
        for error in errors:
            print(f"contract samples: {error}", file=sys.stderr)
        return 1
    sibling_note = (
        "byte-identical to canonical sibling"
        if sibling_dir is not None and sibling_dir.is_dir()
        else "sibling checkout absent; manifest hashes verified"
    )
    print(f"contract samples: OK ({len(MANIFEST)} samples, {sibling_note})")
    return 0


def quiet_run(samples_dir: Path, sibling_dir: Path | None) -> int:
    with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
        return run(samples_dir, sibling_dir)


def self_test() -> int:
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        desktop = base / "desktop" / SAMPLES_REL
        sibling = base / "somewhere" / "contract" / "samples"
        shutil.copytree(SAMPLES, desktop)
        shutil.copytree(SAMPLES, sibling)

        if check_samples(desktop, sibling):
            failures.append("baseline copy failed")
        if quiet_run(desktop, sibling) != 0:
            failures.append("baseline run did not return 0")

        target = desktop / "kernel-view-daemon.json"
        original = target.read_bytes()

        target.write_bytes(original + b"\n")
        if not check_samples(desktop, None):
            failures.append("drifted hash was not detected")
        if quiet_run(desktop, None) != 1:
            failures.append("drifted hash did not exit 1")
        target.write_bytes(original)

        target.unlink()
        if not check_samples(desktop, None):
            failures.append("missing sample was not detected")
        if quiet_run(desktop, None) != 1:
            failures.append("missing sample did not exit 1")
        target.write_bytes(original)

        sibling_target = sibling / "kernel-view-daemon.json"
        sibling_original = sibling_target.read_bytes()
        sibling_target.write_bytes(sibling_original + b"\n")
        if not check_samples(desktop, sibling):
            failures.append("sibling drift was not detected")
        if quiet_run(desktop, sibling) != 1:
            failures.append("sibling drift did not exit 1")
        sibling_target.write_bytes(sibling_original)

        sibling_target.unlink()
        if not check_samples(desktop, sibling):
            failures.append("missing sibling sample was not detected")
        if quiet_run(desktop, sibling) != 1:
            failures.append("missing sibling sample did not exit 1")
        sibling_target.write_bytes(sibling_original)

        missing_sibling_dir = base / "somewhere-missing-samples" / "contract" / "samples"
        missing_sibling_dir.parent.parent.mkdir(parents=True)
        if not check_samples(desktop, missing_sibling_dir):
            failures.append("missing sibling samples directory was not detected")
        if quiet_run(desktop, missing_sibling_dir) != 1:
            failures.append("missing sibling samples directory did not exit 1")

    if failures:
        for failure in failures:
            print(f"check-contract-samples self-test: {failure}", file=sys.stderr)
        return 1
    print("check-contract-samples self-test: OK")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print("usage: check-contract-samples.py [--self-test]", file=sys.stderr)
        return 2
    return run(SAMPLES, SIBLING if SIBLING_REPO.is_dir() else None)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
