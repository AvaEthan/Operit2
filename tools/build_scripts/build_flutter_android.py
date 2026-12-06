#!/usr/bin/env python3
from app_build_options import add_app_build_options, apply_app_build_options, flutter_build_options

import argparse
import hashlib
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory

from android_native_pages import verify_apk
from common import (
    ANDROID_LOCAL_PROPERTIES,
    DIST_DIR,
    FLUTTER_APP_DIR,
    RELEASE_DIR,
    release_asset_name,
    copy_required_file,
    flutter_command,
    flutter_pub_get,
    generate_dart_proxy_artifacts,
    prepare_plugin_assets,
    read_properties,
    require_command,
    run,
    write_properties,
)


# Configures Gradle signing and returns the certificate of the selected release key.
def ensure_android_signing() -> str:
    signing_properties = RELEASE_DIR / "secrets" / "android-signing.properties"
    if not signing_properties.exists():
        raise RuntimeError(f"Android signing properties not found: {signing_properties}")

    signing = read_properties(signing_properties)
    local = read_properties(ANDROID_LOCAL_PROPERTIES)
    local["RELEASE_STORE_FILE"] = str(android_release_store_file(signing, signing_properties))
    for key in (
        "RELEASE_STORE_PASSWORD",
        "RELEASE_KEY_ALIAS",
        "RELEASE_KEY_PASSWORD",
    ):
        if key not in signing:
            raise RuntimeError(f"Android signing property missing from {signing_properties}: {key}")
        local[key] = signing[key]
    write_properties(ANDROID_LOCAL_PROPERTIES, local)
    certificate = subprocess.run(
        [
            require_command("keytool"), "-exportcert", "-keystore", local["RELEASE_STORE_FILE"],
            "-alias", signing["RELEASE_KEY_ALIAS"], "-storepass:env", "OPERIT_KEYTOOL_STORE_PASSWORD",
        ],
        env={**os.environ, "OPERIT_KEYTOOL_STORE_PASSWORD": signing["RELEASE_STORE_PASSWORD"]},
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return hashlib.sha256(certificate).hexdigest()


# Configures Android Gradle to use the project Flutter SDK selected by FVM.
def configure_android_flutter_sdk(flutter: str) -> None:
    flutter_sdk = Path(flutter).parent.parent
    local = read_properties(ANDROID_LOCAL_PROPERTIES)
    local["flutter.sdk"] = str(flutter_sdk)
    write_properties(ANDROID_LOCAL_PROPERTIES, local)


# pub get with retries: hosted git deps (gitee.com/openharmony-sig) reset
# connections from US runners intermittently (CI 47703936678/47706120338 both
# died on `curl 56 Recv failure` mid-clone). Deterministic failures still burn
# all attempts and fail the build; transient resets get 4 tries with backoff.
def pub_get_with_retry(enforce_lockfile: bool, attempts: int = 4) -> None:
    import time
    for attempt in range(1, attempts + 1):
        try:
            flutter_pub_get(enforce_lockfile=enforce_lockfile)
            return
        except Exception as error:
            if attempt == attempts:
                raise
            delay = 20 * attempt
            print(f"pub get attempt {attempt}/{attempts} failed ({error}); retrying in {delay}s", flush=True)
            time.sleep(delay)


# Reads the Android release keystore path from signing properties.
def android_release_store_file(signing: dict[str, str], signing_properties: Path) -> Path:
    key = "RELEASE_STORE_FILE"
    value = signing.get(key)
    if not value:
        raise RuntimeError(f"Android signing property missing from {signing_properties}: {key}")
    store_file = Path(value)
    if not store_file.is_absolute():
        store_file = signing_properties.parent / store_file
    if not store_file.is_file():
        raise RuntimeError(f"Android release keystore not found: {store_file}")
    return store_file


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Build the Operit2 Android Flutter app.")
    parser.add_argument("--build-name")
    parser.add_argument("--application-id", default=None, help="Override the Android applicationId for isolated test builds")
    parser.add_argument("--build-number")
    parser.add_argument("--enforce-lockfile", action="store_true")
    parser.add_argument("--skip-proxy-generation", action="store_true")
    parser.add_argument("--skip-signing", action="store_true")
    parser.add_argument(
        "--make-debuggable",
        action="store_true",
        help="Patch the release APK manifest to android:debuggable=true and re-sign "
        "(G9: run-as for app.operit.test; flutter --release keeps a release-class APK).",
    )
    parser.add_argument(
        "--foreground-chain-tags",
        default=None,
        help="Comma-separated chain tags whose events must also be duplicated to the "
        "shared foreground marker log when the app is backgrounded (stuck-generating probe).",
    )
    parser.add_argument(
        "--impeller-backend",
        choices=["vulkan", "opengles"],
        help="Force an Impeller rendering backend in the packaged APK; default keeps engine autoselection",
    )
    parser.add_argument("--dist-dir", type=Path, default=DIST_DIR)
    add_app_build_options(parser)
    return parser.parse_args()


# Rejects release APKs whose terminal assets do not match the requested ABI.
def verify_android_runtime_assets(apk_path: Path, abi: str) -> None:
    prefix = "assets/android-runtime/"
    with zipfile.ZipFile(apk_path) as archive:
        if "assets/operit-android-module.json" in archive.namelist():
            raise RuntimeError("Ordinary Android App release must not contain the module runtime")
        asset_names = {
            entry.filename for entry in archive.infolist()
            if not entry.is_dir() and entry.filename.startswith(prefix)
        }
    packaged_abis = {name[len(prefix):].split("/", 1)[0] for name in asset_names}
    if packaged_abis != {abi}:
        raise RuntimeError(
            f"Android APK runtime asset ABIs must be exactly {abi}: "
            f"{sorted(packaged_abis)} ({apk_path})"
        )
    required_assets = {
        f"{prefix}{abi}/rootfs.tar.gz.bin",
        f"{prefix}{abi}/rootfs.tar.gz.bin.sha256",
    }
    missing_assets = required_assets - asset_names
    if missing_assets:
        raise RuntimeError(
            f"Android APK is missing required runtime assets: {sorted(missing_assets)} ({apk_path})"
        )


# Verifies the sole signing certificate of the final APK and its embedded companion.
def verify_android_release_signatures(apk_path: Path, expected_signer: str) -> None:
    import traceback
    traceback.print_stack()  # G9-DEBUG: which call site failed (pre-patch vs post-resign)
    print(f"G9-DEBUG: verify {apk_path.name} expected={expected_signer}", flush=True)
    sdk = read_properties(ANDROID_LOCAL_PROPERTIES).get("sdk.dir")
    if not sdk:
        raise RuntimeError("Android SDK path is required to verify release APK signatures")
    tool = "apksigner.bat" if os.name == "nt" else "apksigner"
    signers = sorted(
        Path(sdk).glob(f"build-tools/*/{tool}"),
        key=lambda path: tuple(map(int, re.findall(r"\d+", path.parent.name))),
    )
    if not signers:
        raise RuntimeError(f"Android SDK Build Tools with {tool} not found in {sdk}")
    with TemporaryDirectory(prefix="operit-apk-signatures-") as directory:
        companion = Path(directory) / "operit-accessibility.apk"
        with zipfile.ZipFile(apk_path) as archive:
            companion.write_bytes(archive.read("assets/companions/operit-accessibility.apk"))
        for apk in (apk_path, companion):
            result = subprocess.run(
                [str(signers[-1]), "verify", "--print-certs", str(apk)],
                capture_output=True,
                text=True,
            )
            if result.returncode:
                raise RuntimeError(f"Invalid Android APK signature in {apk.name}: {result.stderr.strip()}")
            certificates = parse_apksigner_cert_digests(result.stdout)
            print(f"G9-DEBUG: {apk.name} signer tool={signers[-1]} certs={certificates}", flush=True)
            if set(certificates) != {expected_signer.lower()}:
                # G9-DEBUG: dump the raw tool output so format drift is diagnosable from CI logs.
                print(f"G9-DEBUG: {apk.name} raw stdout={result.stdout!r}", flush=True)
                print(f"G9-DEBUG: {apk.name} raw stderr={result.stderr!r}", flush=True)
                raise RuntimeError(f"Android APK signing certificate does not match the configured release key: {apk.name}")


# Parses `apksigner verify --print-certs` certificate fingerprints across tool
# output formats: legacy "Signer #N [in lineage] certificate SHA-256 digest: …"
# and per-scheme "V2/V3/V3.1/V3.2 Signer [(minSdkVersion=…, maxSdkVersion=…)]
# certificate SHA-256 digest: …" emitted by newer build-tools. Only certificate
# lines are matched (public-key / SourceStamp digests are excluded by the
# literal "certificate SHA-256 digest:" marker). The same certificate printed
# once per signing scheme dedupes via set() at the call site; a genuinely
# different signer certificate still fails verification.
_APKSIGNER_CERT_LINE = re.compile(
    r"^(?:Signer(?:\s+#\d+(?:\s+in\s+lineage)?)?|V[\d.]+\s+Signer(?::|\b))"
    r"(?:\s*\([^)]*\))?:?\s+certificate\s+SHA-256\s+digest:\s*([0-9a-fA-F]{64})\s*$"
)


def parse_apksigner_cert_digests(output: str) -> list[str]:
    digests = []
    for line in output.splitlines():
        match = _APKSIGNER_CERT_LINE.match(line.strip())
        if match:
            digests.append(match.group(1).lower())
    return digests


# G9: flips android:debuggable=true in the built APK manifest and re-signs it.
def patch_apk_debuggable(apk_path: Path) -> None:
    from android_native_pages import apk_patch_manifest_debuggable
    apk_patch_manifest_debuggable(apk_path)
    print(f"G9: patched android:debuggable=true and re-signed {apk_path}", flush=True)


# stuck-generating probe: writes which chain tags to mirror to the foreground marker log.
def patch_foreground_chain_tags(tags: str) -> None:
    marker = RELEASE_DIR / "dist" / "foreground-chain-tags.txt"
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text(tags, encoding="utf-8")
    print(f"probe: foreground chain tags -> {marker}", flush=True)


# Publishes the APK with the shared full release version in its filename.
def publish_android_apk(apk_path: Path, dist_dir: Path) -> Path:
    destination = dist_dir / release_asset_name("app", "android", "arm64-v8a", "apk")
    copy_required_file(apk_path, destination)
    print(f"Android APK: {destination}", flush=True)
    return destination


# Builds and verifies the ABI-specific Android release before publishing it.
def main() -> int:
    args = parse_args()
    apply_app_build_options(args)
    prepare_plugin_assets(flutter_assets=True)
    expected_signer = None if args.skip_signing else ensure_android_signing()
    flutter = flutter_command()
    configure_android_flutter_sdk(flutter)
    require_command("cargo")
    if not args.skip_proxy_generation:
        generate_dart_proxy_artifacts()
    pub_get_with_retry(enforce_lockfile=args.enforce_lockfile)
    # Omit `--no-pub` on purpose: this build rewrites GeneratedPluginRegistrant.java
    # for release mode, dropping dev-only plugins (integration_test) that
    # `flutter pub get` leaves in. Gradle excludes dev-dependency modules from release
    # builds, so a registrant written by pub get alone cannot resolve those classes.
    command = [
        flutter,
        "build",
        "apk",
        "--release",
        "--split-per-abi",
        "--target-platform",
        "android-arm64",
        "--android-project-arg=operitRuntime=app",
    ]
    if args.application_id:
        command.append(f"--android-project-arg=operitApplicationId={args.application_id}")
    # G9: ORG_GRADLE_PROJECT_* env did not reach the release variant on CI
    # (2070 APK lacked DEBUGGABLE). Pass the opt-in explicitly like applicationId.
    if os.environ.get("ORG_GRADLE_PROJECT_operitDebuggableRelease") == "true":
        command.append("--android-project-arg=operitDebuggableRelease=true")
    command.extend(flutter_build_options(args))
    if args.build_name:
        command.extend(["--build-name", args.build_name])
    if args.build_number:
        command.extend(["--build-number", args.build_number])
    build_env = None
    if args.impeller_backend:
        # Gradle project properties also arrive through ORG_GRADLE_PROJECT_*
        # environment variables, so the flutter CLI needs no extra flag.
        build_env = {"ORG_GRADLE_PROJECT_operitImpellerBackend": args.impeller_backend}
    run(command, cwd=FLUTTER_APP_DIR, env=build_env)

    apk_dir = FLUTTER_APP_DIR / "build" / "app" / "outputs" / "flutter-apk"
    apk_path = apk_dir / "app-arm64-v8a-release.apk"
    verify_android_runtime_assets(apk_path, "arm64-v8a")
    verify_apk(apk_path)
    if expected_signer is not None:
        verify_android_release_signatures(apk_path, expected_signer)
    if args.make_debuggable:
        patch_apk_debuggable(apk_path)
        verify_android_release_signatures(apk_path, expected_signer)
    if args.foreground_chain_tags:
        patch_foreground_chain_tags(args.foreground_chain_tags)
    publish_android_apk(apk_path, args.dist_dir)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1)
