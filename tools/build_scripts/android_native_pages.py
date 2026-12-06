#!/usr/bin/env python3
"""Verify Android 64-bit ELF load segments and APK native library ZIP alignment."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import struct
import sys
from typing import BinaryIO
import zipfile

PAGE_SIZE = 16384
ABI_MACHINES = {"arm64-v8a": 183, "x86_64": 62}


def verify_elf(source: BinaryIO, size: int, machine: int) -> None:
    """Read ELF headers without loading large native binaries into memory."""
    header = source.read(64)
    if len(header) != 64 or header[:7] != b"\x7fELF\x02\x01\x01":
        raise ValueError("expected a complete little-endian ELF64 header")
    elf_type, actual_machine, version = struct.unpack_from("<HHI", header, 16)
    if elf_type not in (2, 3) or actual_machine != machine or version != 1:
        raise ValueError(f"invalid ELF type, version or ABI (machine={actual_machine})")
    phoff = struct.unpack_from("<Q", header, 32)[0]
    ehsize, phsize, phnum = struct.unpack_from("<HHH", header, 52)
    if ehsize != 64 or phsize != 56 or not 0 < phnum < 0xFFFF:
        raise ValueError("invalid ELF program header table")
    if phoff < 64 or phoff + phsize * phnum > size:
        raise ValueError("ELF program header table is outside the file")
    source.seek(phoff)
    table = source.read(phsize * phnum)
    if len(table) != phsize * phnum:
        raise ValueError("truncated ELF program header table")
    load_count = 0
    for index in range(phnum):
        kind, _, offset, address, _, filesz, memsz, alignment = struct.unpack_from(
            "<IIQQQQQQ", table, index * phsize,
        )
        if kind != 1:
            continue
        load_count += 1
        if alignment < PAGE_SIZE or alignment & (alignment - 1):
            raise ValueError(f"LOAD[{index}] alignment is {alignment:#x}; requires >= 0x4000")
        if offset % alignment != address % alignment:
            raise ValueError(f"LOAD[{index}] file offset and virtual address are incongruent")
        if filesz > memsz or offset + filesz > size:
            raise ValueError(f"LOAD[{index}] has invalid file or memory bounds")
    if not load_count:
        raise ValueError("ELF has no LOAD segments")


def axml_set_application_debuggable(data: bytes) -> bytes:
    """Sets android:debuggable=true on <application> in binary AndroidManifest.

    Handles both cases: attribute already present (flip typed boolean) or
    absent (append 'debuggable' to the string pool, extend the resource-id map
    with android.R.attr.debuggable=0x0101000f, insert the attribute). Pure byte
    surgery — no aapt2 dependency. Raises on unsupported layouts instead of
    silently no-op'ing (the failure mode of the old ASCII text-replace).
    """
    import struct

    DEBUGGABLE_RES_ID = 0x0101000F  # android.R.attr.debuggable

    def u16(b, o):
        return struct.unpack_from("<H", b, o)[0]

    def u32(b, o):
        return struct.unpack_from("<I", b, o)[0]

    if u16(data, 0) != 0x0003:
        raise RuntimeError("AndroidManifest.xml is not binary XML (AXML)")
    sp = u16(data, 2)
    if u16(data, sp) != 0x0001:
        raise RuntimeError("string pool chunk not at expected offset")
    sp_size = u32(data, sp + 4)
    string_count = u32(data, sp + 8)
    style_count = u32(data, sp + 12)
    flags = u32(data, sp + 16)
    strings_start = u32(data, sp + 20)
    is_utf8 = bool(flags & (1 << 8))
    offsets_base = sp + 28
    strings_base = sp + strings_start

    def get_string(b, idx, sbase):
        off = sbase + u32(b, offsets_base + idx * 4)
        if is_utf8:
            n = b[off]
            off += 2 if n & 0x80 else 1
            ln = b[off]
            off += 2 if ln & 0x80 else 1
            return b[off:off + ln].decode("utf-8", "replace")
        ln = u16(b, off)
        off += 2
        if ln & 0x8000:
            ln = ((ln & 0x7FFF) << 16) | u16(b, off)
            off += 2
        return b[off:off + ln * 2].decode("utf-16-le", "replace")

    debuggable_idx = None
    for i in range(string_count):
        if get_string(data, i, strings_base) == "debuggable":
            debuggable_idx = i
            break

    buf = bytearray(data)

    if debuggable_idx is None:
        # 1) Append 'debuggable' to the string pool.
        new_idx = string_count
        new_offset_rel = sp_size - strings_start  # old chunk end, relative to strings start
        word = "debuggable"
        if is_utf8:
            entry = bytes([len(word), len(word)]) + word.encode("utf-8") + b"\x00"
        else:
            entry = struct.pack("<H", len(word)) + word.encode("utf-16-le") + b"\x00\x00"
        entry += b"\x00" * (-len(entry) % 4)
        # Insert the offset slot after the last string offset AND after the
        # style-offset array (offsets_base + (string_count+style_count)*4);
        # styles_start (if any) shifts by 4 as well.
        slot_at = offsets_base + (string_count + style_count) * 4
        buf[slot_at:slot_at] = struct.pack("<I", new_offset_rel)
        # Append entry bytes at (shifted) old chunk end.
        end_at = sp + sp_size + 4
        buf[end_at:end_at] = entry
        delta_pool = 4 + len(entry)
        struct.pack_into("<I", buf, sp + 8, string_count + 1)
        struct.pack_into("<I", buf, sp + 20, strings_start + 4)
        if style_count:
            styles_start = u32(buf, sp + 24)
            if styles_start:
                struct.pack_into("<I", buf, sp + 24, styles_start + 4)
        struct.pack_into("<I", buf, sp + 4, sp_size + delta_pool)
        struct.pack_into("<I", buf, 4, u32(buf, 4) + delta_pool)
        debuggable_idx = new_idx
        strings_base += 4  # stringsStart shifted by the inserted offset slot
        # 2) Extend the resource-id map so the framework resolves the attribute.
        rm = sp + sp_size + delta_pool
        if u16(buf, rm) != 0x0180:
            raise RuntimeError("resource map chunk not found after string pool")
        rm_size = u32(buf, rm + 4)
        rm_count = (rm_size - 8) // 4
        if new_idx < rm_count:
            struct.pack_into("<I", buf, rm + 8 + new_idx * 4, DEBUGGABLE_RES_ID)
        else:
            pad = new_idx - rm_count  # zero entries for non-attribute strings
            extra = b"\x00\x00\x00\x00" * pad + struct.pack("<I", DEBUGGABLE_RES_ID)
            rm_end = rm + rm_size
            buf[rm_end:rm_end] = extra
            struct.pack_into("<I", buf, rm + 4, rm_size + len(extra))
            struct.pack_into("<I", buf, 4, u32(buf, 4) + len(extra))
        pool_end = rm + u32(buf, rm + 4)
    else:
        pool_end = sp + sp_size

    # 3) Find <application> and flip/insert the attribute.
    pos = pool_end
    patched = False
    while pos + 8 <= len(buf):
        ctype = u16(buf, pos)
        csize = u32(buf, pos + 4)
        if csize == 0:
            break
        if ctype == 0x0102:  # START_ELEMENT
            body = pos + u16(buf, pos + 2)
            name_idx = u32(buf, body + 4)
            astart = u16(buf, body + 8)
            asize = u16(buf, body + 10) or 20
            acount = u16(buf, body + 12)
            if get_string(buf, name_idx, strings_base) == "application":
                base = body + astart
                found = False
                for a in range(acount):
                    ao = base + a * asize
                    if u32(buf, ao + 4) == debuggable_idx:
                        struct.pack_into("<I", buf, ao + 16, 0xFFFFFFFF)
                        buf[ao + 15] = 0x12  # TYPE_INT_BOOLEAN
                        found = True
                if not found:
                    if acount == 0:
                        raise RuntimeError("application element has no attributes")
                    ns_idx = u32(buf, base)  # android namespace, same as siblings
                    insert_at = base + acount * asize
                    attr = struct.pack(
                        "<IIIHBBI",
                        ns_idx, debuggable_idx, 0xFFFFFFFF,
                        0x0008, 0, 0x12, 0xFFFFFFFF,
                    )
                    buf[insert_at:insert_at] = attr
                    struct.pack_into("<H", buf, body + 12, acount + 1)
                    struct.pack_into("<I", buf, pos + 4, csize + asize)
                    struct.pack_into("<I", buf, 4, u32(buf, 4) + asize)
                patched = True
                break
        pos += csize
    if not patched:
        raise RuntimeError("application element not found in binary manifest")
    if u32(buf, 4) != len(buf):
        raise RuntimeError("AXML size field inconsistent after patch")
    return bytes(buf)


def apk_patch_manifest_debuggable(apk: Path) -> None:
    """Flips android:debuggable to true in a built APK and re-signs it in place.

    Implementation: extract the binary AndroidManifest.xml, inject/flip the
    android:debuggable boolean attribute via AXML surgery (string pool append +
    attribute insert), then re-sign with the release key so the certificate
    chain stays identical to a normal release build.
    """
    import shutil as _shutil
    from pathlib import Path as _Path

    marker_dir = _Path(apk).parent / ".operit-debuggable-patch"
    marker_dir.mkdir(parents=True, exist_ok=True)
    manifest_path = marker_dir / "AndroidManifest.xml"
    with zipfile.ZipFile(apk) as archive:
        manifest_path.write_bytes(archive.read("AndroidManifest.xml"))

    data = axml_set_application_debuggable(manifest_path.read_bytes())
    manifest_path.write_bytes(data)
    print(f"G9: binary manifest debuggable=true ({len(data)} bytes)", flush=True)

    # Rewrite the APK with the patched manifest and re-sign.
    import tempfile as _tempfile
    with _tempfile.TemporaryDirectory(prefix="operit-debuggable-resign-") as tmp:
        out_apk = _Path(tmp) / "patched.apk"
        with zipfile.ZipFile(apk, "r") as zin, zipfile.ZipFile(out_apk, "w") as zout:
            for item in zin.infolist():
                data_item = zin.read(item.filename)
                if item.filename == "AndroidManifest.xml":
                    data_item = manifest_path.read_bytes()
                zout.writestr(item, data_item)
        # Re-sign with apksigner (replaces the v1/v2/v3 signatures).
        signing = _read_signing_properties()
        apksigner = _find_apksigner()
        if apksigner is None or signing is None:
            raise RuntimeError("apksigner or signing properties unavailable for debuggable patch")
        _shutil.copyfile(out_apk, apk)
        _subprocess_run_apksigner(apksigner, signing, apk)


def _read_signing_properties():
    import common as _common
    p = _common.RELEASE_DIR / "secrets" / "android-signing.properties"
    if not p.exists():
        return None
    # utf-8-sig: PowerShell Set-Content -Encoding utf8 writes a BOM; plain utf-8
    # would leave it glued to the first key and drop RELEASE_STORE_FILE.
    out = {}
    for line in p.read_text(encoding="utf-8-sig").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        k, v = line.split("=", 1)
        out[k.strip()] = v.strip()
    return out


def _find_apksigner():
    import shutil as _shutil
    import re as _re
    from pathlib import Path as _Path
    sdk = None
    try:
        import common as _common
        sdk = _common.read_properties(_common.ANDROID_LOCAL_PROPERTIES).get("sdk.dir")
    except Exception:
        pass
    if sdk:
        candidates = sorted(
            _Path(sdk).glob("build-tools/*/apksigner" + (".bat" if os.name == "nt" else "")),
            key=lambda p: tuple(map(int, _re.findall(r"\d+", p.parent.name))),
        )
        if candidates:
            return str(candidates[-1])
    return _shutil.which("apksigner")


def _subprocess_run_apksigner(apksigner, signing, apk):
    import subprocess as _sp
    import shutil as _shutil
    from pathlib import Path as _Path
    # Gradle reads the signing config from local.properties where
    # ensure_android_signing wrote the RESOLVED ABSOLUTE keystore path.
    # Use the same source so the re-sign certificate matches the build exactly
    # (raw android-signing.properties may carry a BOM from PowerShell and a
    # relative store path that does not resolve from the repo-root cwd).
    import common as _common
    local = _common.read_properties(_common.ANDROID_LOCAL_PROPERTIES)
    missing = [k for k in ("RELEASE_STORE_FILE", "RELEASE_STORE_PASSWORD",
                           "RELEASE_KEY_ALIAS", "RELEASE_KEY_PASSWORD") if not local.get(k)]
    if missing:
        raise RuntimeError("local.properties missing signing keys for debuggable re-sign: " + ", ".join(missing))
    ks = _Path(local["RELEASE_STORE_FILE"])
    if not ks.is_file():
        raise RuntimeError(f"release keystore not found for re-sign: {ks}")
    cmd = [
        apksigner, "sign", "--ks", str(ks),
        "--ks-key-alias", local["RELEASE_KEY_ALIAS"],
        "--ks-pass", "env:OPERIT_APKSIGNER_STORE_PASSWORD",
        "--key-pass", "env:OPERIT_APKSIGNER_KEY_PASSWORD",
        "--out", str(apk) + ".signed",
        str(apk),
    ]
    env = {
        **os.environ,
        "OPERIT_APKSIGNER_STORE_PASSWORD": local["RELEASE_STORE_PASSWORD"],
        "OPERIT_APKSIGNER_KEY_PASSWORD": local["RELEASE_KEY_PASSWORD"],
    }
    _sp.run(cmd, check=True, env=env)
    _shutil.move(str(apk) + ".signed", str(apk))
    # Post-sign self-check: print the actual signer so a mismatch fails here
    # with the digest visible, not later in verify with no context.
    verify = _sp.run([apksigner, "verify", "--print-certs", str(apk)],
                     capture_output=True, text=True)
    print("G9: post-resign verify rc=" + str(verify.returncode), flush=True)
    for line in verify.stdout.splitlines():
        if "SHA-256 digest" in line:
            print("G9: " + line.strip(), flush=True)
    if verify.returncode:
        raise RuntimeError("G9 re-signed APK failed apksigner verify: " + verify.stderr.strip())


def verify_apk(apk: Path) -> int:
    """Reject all incompatible 64-bit libraries and unaligned uncompressed ZIP entries."""
    errors = []
    count = 0
    with zipfile.ZipFile(apk) as archive, apk.open("rb") as raw:
        for entry in archive.infolist():
            parts = entry.filename.split("/")
            if len(parts) != 3 or parts[0] != "lib" or parts[1] not in ABI_MACHINES or not parts[2].endswith(".so"):
                continue
            count += 1
            try:
                with archive.open(entry) as source:
                    verify_elf(source, entry.file_size, ABI_MACHINES[parts[1]])
                if entry.compress_type == zipfile.ZIP_STORED:
                    raw.seek(entry.header_offset)
                    header = raw.read(30)
                    if len(header) != 30 or header[:4] != b"PK\x03\x04":
                        raise ValueError("invalid ZIP local header")
                    name_size, extra_size = struct.unpack_from("<HH", header, 26)
                    data_offset = entry.header_offset + 30 + name_size + extra_size
                    if data_offset % PAGE_SIZE:
                        raise ValueError(f"uncompressed ZIP data offset {data_offset:#x} is not 16 KB aligned")
            except ValueError as error:
                errors.append(f"{entry.filename}: {error}")
    if errors:
        raise ValueError(f"{apk}: Android 16 KB compatibility failed:\n" + "\n".join(errors))
    return count


def verify_directory(directory: Path) -> int:
    """Inspect merged JNI libraries, including all bundled native executables."""
    errors = []
    count = 0
    for library in sorted(directory.rglob("*.so")):
        abi = library.parent.name
        if abi not in ABI_MACHINES:
            continue
        count += 1
        try:
            with library.open("rb") as source:
                verify_elf(source, library.stat().st_size, ABI_MACHINES[abi])
        except ValueError as error:
            errors.append(f"{library}: {error}")
    if errors:
        raise ValueError("Android 16 KB compatibility failed:\n" + "\n".join(errors))
    return count


def main() -> int:
    """Check APKs or Gradle merged JNI directories with no external tool dependencies."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path)
    args = parser.parse_args()
    for path in args.paths:
        if path.is_dir():
            count = verify_directory(path)
        elif path.is_file():
            count = verify_apk(path)
        else:
            raise FileNotFoundError(path)
        print(f"Android 16 KB: verified {count} native libraries in {path}", flush=True)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1)
