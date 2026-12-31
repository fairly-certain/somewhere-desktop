#!/usr/bin/env python3
"""Unit and CLI tests for scripts/check-codesign.py.

Run: python3 -B scripts/test_check_codesign.py
"""

from __future__ import annotations

import importlib.util
import json
import os
import pathlib
import plistlib
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "check-codesign.py"
REPO_ROOT = SCRIPT.parent.parent

_SPEC = importlib.util.spec_from_file_location("check_codesign", SCRIPT)
assert _SPEC is not None and _SPEC.loader is not None
check_codesign = importlib.util.module_from_spec(_SPEC)
sys.modules["check_codesign"] = check_codesign
_SPEC.loader.exec_module(check_codesign)

BUNDLE_ID = check_codesign.EXPECTED_BUNDLE_ID
DEV_TEAM = "ABC1234567"
OTHER_TEAM = "XYZ9876543"


def dev_designated(
    bundle_id: str = BUNDLE_ID,
    team_id: str = DEV_TEAM,
    *,
    quoted_ou: bool = True,
) -> str:
    ou = f'"{team_id}"' if quoted_ou else team_id
    return (
        f'identifier "{bundle_id}" and anchor apple generic and '
        f"certificate 1[field.1.2.840.113635.100.6.2.6] and "
        f"certificate leaf[field.1.2.840.113635.100.6.1.13] and "
        f"certificate leaf[subject.OU] = {ou}"
    )


def adhoc_designated(cdhash_hex: str) -> str:
    return f'cdhash H"{cdhash_hex}"'


def make_app(
    root: pathlib.Path,
    name: str,
    bundle_id: str | None = BUNDLE_ID,
    *,
    corrupt_plist: bool = False,
    omit_plist: bool = False,
) -> pathlib.Path:
    app = root / name
    contents = app / "Contents"
    contents.mkdir(parents=True, exist_ok=True)
    plist_path = contents / "Info.plist"
    if omit_plist:
        return app
    if corrupt_plist:
        plist_path.write_bytes(b"<<<not-a-plist>>>")
        return app
    data = {"CFBundleName": "Somewhere"}
    if bundle_id is not None:
        data["CFBundleIdentifier"] = bundle_id
    plist_path.write_bytes(plistlib.dumps(data))
    return app


def make_runner(bundles: dict[str, dict[str, object]]):
    def runner(args: list[str]) -> tuple[int, str, str]:
        target = args[-1]
        info = bundles[target]
        if args[:3] == ["--verify", "--deep", "--strict"]:
            rc = int(info.get("verify_rc", 0))
            return rc, "", str(info.get("verify_err", "a sealed resource is missing or invalid"))
        if args[0] == "-dvv":
            ident = info.get("identifier", BUNDLE_ID)
            team = info.get("team_id", DEV_TEAM)
            stderr = (
                f"Executable={target}/Contents/MacOS/somewhere-desktop\n"
                f"Identifier={ident}\n"
                f"Format=app bundle with Mach-O thin (arm64)\n"
                f"TeamIdentifier={team}\n"
            )
            return int(info.get("dvv_rc", 0)), "", stderr
        if args[:2] == ["-dr", "-"]:
            req = str(info.get("designated", dev_designated()))
            prefix = str(info.get("dr_prefix", "designated => "))
            stdout = f"{prefix}{req}\n"
            return int(info.get("dr_rc", 0)), stdout, ""
        raise AssertionError(f"unexpected codesign args: {args}")

    return runner


def write_codesign_stub(bin_dir: pathlib.Path, spec_path: pathlib.Path) -> pathlib.Path:
    stub = bin_dir / "codesign"
    stub.write_text(
        "#!/usr/bin/env python3\n"
        "import json, sys\n"
        f"spec = json.loads(open({str(spec_path)!r}, encoding='utf-8').read())\n"
        "args = sys.argv[1:]\n"
        "target = args[-1]\n"
        "info = spec[target]\n"
        "if args[:3] == ['--verify', '--deep', '--strict']:\n"
        "    rc = int(info.get('verify_rc', 0))\n"
        "    if rc != 0:\n"
        "        print(info.get('verify_err', 'verify failed'), file=sys.stderr)\n"
        "    raise SystemExit(rc)\n"
        "if args[0] == '-dvv':\n"
        "    print(f\"Identifier={info['identifier']}\", file=sys.stderr)\n"
        "    print(f\"TeamIdentifier={info['team_id']}\", file=sys.stderr)\n"
        "    raise SystemExit(0)\n"
        "if args[:2] == ['-dr', '-']:\n"
        "    prefix = info.get('dr_prefix', 'designated => ')\n"
        "    print(f\"{prefix}{info['designated']}\")\n"
        "    raise SystemExit(0)\n"
        "raise SystemExit(2)\n",
        encoding="utf-8",
    )
    stub.chmod(stub.stat().st_mode | stat.S_IEXEC)
    return stub


class StaticRepoChecksTest(unittest.TestCase):
    def test_real_repo_passes_static_checks(self) -> None:
        errors = check_codesign.check_static_repo(REPO_ROOT)
        self.assertEqual(errors, [], f"expected no errors, got: {errors}")

    def test_cli_zero_arg_passes(self) -> None:
        proc = subprocess.run(
            [sys.executable, "-B", str(SCRIPT)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn(BUNDLE_ID, proc.stdout)

    def test_workflows_catch_mutations(self) -> None:
        for rel in check_codesign.WORKFLOW_PATHS:
            wf = REPO_ROOT / rel
            original = wf.read_text(encoding="utf-8")
            with self.subTest(workflow=rel):
                self.assertEqual(check_codesign.check_workflow_tcc(wf, original), [])

                wrong_id = original.replace(
                    f"<string>{BUNDLE_ID}</string>", "<string>com.example.drifted</string>"
                )
                self.assertTrue(
                    any("CFBundleIdentifier" in e for e in check_codesign.check_workflow_tcc(wf, wrong_id))
                )

                no_plist_id = original.replace(
                    f"<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>", ""
                )
                self.assertTrue(
                    any("CFBundleIdentifier" in e for e in check_codesign.check_workflow_tcc(wf, no_plist_id))
                )

                no_ident_flag = original.replace(f"--identifier {BUNDLE_ID} ", "")
                self.assertTrue(
                    any("--identifier" in e for e in check_codesign.check_workflow_tcc(wf, no_ident_flag))
                )

                no_runtime = original.replace("--options runtime ", "")
                self.assertTrue(
                    any("--options runtime" in e for e in check_codesign.check_workflow_tcc(wf, no_runtime))
                )

                no_timestamp = original.replace("--timestamp ", "")
                self.assertTrue(
                    any("--timestamp" in e for e in check_codesign.check_workflow_tcc(wf, no_timestamp))
                )

                no_verify = original.replace('codesign --verify --deep --strict "$app"', "true")
                self.assertTrue(
                    any("codesign --verify --deep --strict" in e for e in check_codesign.check_workflow_tcc(wf, no_verify))
                )

                no_team_pin = original.replace(
                    "SOMEWHERE_APPLE_TEAM_ID: ${{ vars.APPLE_TEAM_ID }}", ""
                )
                self.assertTrue(
                    any("SOMEWHERE_APPLE_TEAM_ID" in e for e in check_codesign.check_workflow_tcc(wf, no_team_pin))
                )

                for bad_team in (
                    "SOMEWHERE_APPLE_TEAM_ID:",
                    'SOMEWHERE_APPLE_TEAM_ID: ""',
                    "SOMEWHERE_APPLE_TEAM_ID: ''",
                    "SOMEWHERE_APPLE_TEAM_ID: # ${{ vars.APPLE_TEAM_ID }}",
                ):
                    mutated = original.replace(
                        "SOMEWHERE_APPLE_TEAM_ID: ${{ vars.APPLE_TEAM_ID }}", bad_team
                    )
                    self.assertTrue(
                        any(
                            "SOMEWHERE_APPLE_TEAM_ID" in e
                            for e in check_codesign.check_workflow_tcc(wf, mutated)
                        ),
                        f"{rel}: expected failure for {bad_team!r}",
                    )

                for adhoc_flag in ('--sign "-"', "--sign '-'", '-s "-"', "-s '-'", "-s -", "-s-"):
                    mutated = original.replace('--sign "$IDENTITY"', adhoc_flag)
                    self.assertTrue(
                        any(
                            "Developer ID" in e
                            for e in check_codesign.check_workflow_tcc(wf, mutated)
                        ),
                        f"{rel}: expected failure for {adhoc_flag!r}",
                    )

                no_sign_flag = original.replace('--sign "$IDENTITY" ', "")
                self.assertTrue(
                    any(
                        "Developer ID" in e
                        for e in check_codesign.check_workflow_tcc(wf, no_sign_flag)
                    ),
                    f"{rel}: expected failure when --sign is removed",
                )

                commented_strict = original.replace(
                    'codesign --verify --deep --strict "$app"',
                    'codesign --verify --deep # --strict "$app"',
                )
                self.assertTrue(
                    any(
                        "codesign --verify --deep --strict" in e
                        for e in check_codesign.check_workflow_tcc(wf, commented_strict)
                    ),
                    f"{rel}: expected failure when --strict is moved into inline comment",
                )

                quoted_hash = original.replace(
                    '--sign "$IDENTITY"', '--sign "Developer ID #1"'
                )
                self.assertEqual(
                    check_codesign.check_workflow_tcc(wf, quoted_hash),
                    [],
                    f"{rel}: # inside quotes must not be stripped as a comment",
                )

    def test_missing_updater_verifier_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "scripts").mkdir()
            (root / ".github/workflows").mkdir(parents=True)
            (root / "scripts/install-macos.sh").write_bytes(
                (REPO_ROOT / "scripts/install-macos.sh").read_bytes()
            )
            (root / "Cargo.toml").write_bytes((REPO_ROOT / "Cargo.toml").read_bytes())
            for rel in check_codesign.WORKFLOW_PATHS:
                (root / rel).write_bytes((REPO_ROOT / rel).read_bytes())
            errors = check_codesign.check_static_repo(root)
            self.assertTrue(
                any("missing verifier" in e for e in errors),
                f"expected missing verifier error, got: {errors}",
            )

    def test_updater_verifier_catches_mutations(self) -> None:
        verify_rs = REPO_ROOT / "crates/sw-desktop-updater/src/verify.rs"
        original = verify_rs.read_text(encoding="utf-8")
        self.assertEqual(check_codesign.check_updater_verifier(verify_rs, original), [])

        wrong_bundle = original.replace(
            f'const BUNDLE_ID: &str = "{BUNDLE_ID}";',
            'const BUNDLE_ID: &str = "com.example.other";',
        )
        self.assertTrue(
            any("BUNDLE_ID" in e for e in check_codesign.check_updater_verifier(verify_rs, wrong_bundle))
        )

        # Removing subject.OU from production while keeping it in #[cfg(test)] must fail.
        no_ou = original.replace(
            'certificate leaf[subject.OU] = \\"{team_id}\\"',
            'certificate leaf[common.name] = \\"{team_id}\\"',
            1,
        )
        self.assertIn("certificate leaf[subject.OU]", no_ou)
        self.assertTrue(
            any("subject.OU" in e for e in check_codesign.check_updater_verifier(verify_rs, no_ou))
        )

        no_team_env = original.replace('option_env!("SOMEWHERE_APPLE_TEAM_ID")', "None", 1)
        self.assertTrue(
            any("SOMEWHERE_APPLE_TEAM_ID" in e for e in check_codesign.check_updater_verifier(verify_rs, no_team_env))
        )

        # Removing -R from production while tests still mention -R must fail.
        no_r_flag = original.replace(
            'format!("-R{}", macos_requirement(team_id)),',
            "",
            1,
        )
        self.assertTrue(
            any("-R" in e for e in check_codesign.check_updater_verifier(verify_rs, no_r_flag))
        )

        # Removing --verify, --deep, or --strict from production while #[cfg(test)] retains them must fail.
        for flag in ("--verify", "--deep", "--strict"):
            mutated = original.replace(f'"{flag}".into(),', "", 1)
            if f'"{flag}"' not in mutated:
                mutated += f'\n#[cfg(test)]\nmod extra_test {{ const _F: &str = "{flag}"; }}\n'
            self.assertIn(f'"{flag}"', mutated)
            self.assertTrue(
                any("--strict" in e for e in check_codesign.check_updater_verifier(verify_rs, mutated)),
                f"expected failure when {flag} is removed",
            )

        # Removing CFBundleIdentifier comparison from production must fail.
        no_id_cmp = original.replace("if id != BUNDLE_ID {", "if false {", 1)
        self.assertTrue(
            any("CFBundleIdentifier" in e for e in check_codesign.check_updater_verifier(verify_rs, no_id_cmp))
        )

        # Changing the plist lookup key from CFBundleIdentifier to CFBundleName (while
        # #[cfg(test)] retains "<key>CFBundleIdentifier</key>") must fail.
        wrong_plist_key = original.replace(
            "<key>CFBundleIdentifier</key>", "<key>CFBundleName</key>", 1
        )
        if "<key>CFBundleIdentifier</key>" not in wrong_plist_key:
            wrong_plist_key += '\n#[cfg(test)]\nmod extra_plist_test { const _K: &str = "<key>CFBundleIdentifier</key>"; }\n'
        self.assertIn("<key>CFBundleIdentifier</key>", wrong_plist_key)
        self.assertTrue(
            any("CFBundleIdentifier" in e for e in check_codesign.check_updater_verifier(verify_rs, wrong_plist_key))
        )

        # Hardcoded Team ID instead of {team_id} in macos_requirement must fail.
        hardcoded_ou = original.replace(
            'certificate leaf[subject.OU] = \\"{team_id}\\"',
            'certificate leaf[subject.OU] = \\"AB12CD34EF\\"',
            1,
        )
        self.assertTrue(
            any("subject.OU" in e for e in check_codesign.check_updater_verifier(verify_rs, hardcoded_ou))
        )

        # Standalone "-R" without macos_requirement(team_id) must fail.
        standalone_r = original.replace(
            'format!("-R{}", macos_requirement(team_id)),',
            '"-R".into(),',
            1,
        )
        self.assertTrue(
            any("-R" in e for e in check_codesign.check_updater_verifier(verify_rs, standalone_r))
        )

        # Slicing &args[..2] when calling run("/usr/bin/codesign", ...) must fail.
        sliced_args = original.replace(
            'run("/usr/bin/codesign", &args, &[])',
            'run("/usr/bin/codesign", &args[..2], &[])',
            1,
        )
        self.assertTrue(
            any("--strict" in e for e in check_codesign.check_updater_verifier(verify_rs, sliced_args))
        )

        # Bypassing read_bundle_identifier(bundle)? with BUNDLE_ID.to_owned() must fail
        # even when #[cfg(test)] calls read_bundle_identifier(bundle).
        bypassed_plist = original.replace(
            "read_bundle_identifier(bundle)?", "BUNDLE_ID.to_owned()", 1
        )
        bypassed_plist += "\n#[cfg(test)]\nmod extra_call_test { fn _f() { let _ = read_bundle_identifier; } }\n"
        self.assertIn("read_bundle_identifier", bypassed_plist)
        self.assertTrue(
            any("CFBundleIdentifier" in e for e in check_codesign.check_updater_verifier(verify_rs, bypassed_plist))
        )

        # Moving --strict into a block comment must fail.
        commented_strict = original.replace(
            '"--strict".into(),', '/* "--strict".into(), */', 1
        )
        self.assertTrue(
            any("--strict" in e for e in check_codesign.check_updater_verifier(verify_rs, commented_strict))
        )

        # A commented #[cfg(test)] above production code must not truncate production checks.
        with_commented_cfg = "// #[cfg(test)]\n" + original
        self.assertEqual(
            check_codesign.check_updater_verifier(verify_rs, with_commented_cfg),
            [],
        )


class BundleAndUpgradeChecksTest(unittest.TestCase):
    def test_default_codesign_bin_is_absolute_usr_bin(self) -> None:
        self.assertEqual(check_codesign.DEFAULT_CODESIGN_BIN, "/usr/bin/codesign")

    def test_extract_subject_ou_quoted_and_unquoted(self) -> None:
        quoted = dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=True)
        unquoted = dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=False)
        self.assertEqual(check_codesign.extract_subject_ou(quoted), DEV_TEAM)
        self.assertEqual(check_codesign.extract_subject_ou(unquoted), DEV_TEAM)
        self.assertIsNone(
            check_codesign.extract_subject_ou(dev_designated(BUNDLE_ID, "ABC12345678", quoted_ou=False))
        )
        self.assertIsNone(
            check_codesign.extract_subject_ou(dev_designated(BUNDLE_ID, "SHORT", quoted_ou=True))
        )

    def test_identical_developer_id_upgrade_passes_quoted_and_unquoted_ou(self) -> None:
        for quoted_ou in (True, False):
            with self.subTest(quoted_ou=quoted_ou):
                with tempfile.TemporaryDirectory() as tmp:
                    root = pathlib.Path(tmp)
                    old_app = make_app(root, "Old.app")
                    new_app = make_app(root, "New.app")
                    req = dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=quoted_ou)
                    runner = make_runner(
                        {
                            str(old_app): {
                                "identifier": BUNDLE_ID,
                                "team_id": DEV_TEAM,
                                "designated": req,
                            },
                            str(new_app): {
                                "identifier": BUNDLE_ID,
                                "team_id": DEV_TEAM,
                                "designated": req,
                            },
                        }
                    )
                    errors = check_codesign.compare_upgrade_pair(
                        old_app, new_app, expect_team_id=DEV_TEAM, runner=runner
                    )
                    self.assertEqual(errors, [])

    def test_drifted_team_id_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            old_app = make_app(root, "Old.app")
            new_app = make_app(root, "New.app")
            runner = make_runner(
                {
                    str(old_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": DEV_TEAM,
                        "designated": dev_designated(BUNDLE_ID, DEV_TEAM),
                    },
                    str(new_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": OTHER_TEAM,
                        "designated": dev_designated(BUNDLE_ID, OTHER_TEAM),
                    },
                }
            )
            errors = check_codesign.compare_upgrade_pair(old_app, new_app, runner=runner)
            self.assertTrue(any("TeamIdentifier drifted" in e for e in errors), errors)
            self.assertTrue(any("designated requirement drifted" in e for e in errors), errors)

    def test_drifted_bundle_id_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            old_app = make_app(root, "Old.app", BUNDLE_ID)
            new_app = make_app(root, "New.app", "com.example.renamed")
            runner = make_runner(
                {
                    str(old_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": DEV_TEAM,
                        "designated": dev_designated(BUNDLE_ID, DEV_TEAM),
                    },
                    str(new_app): {
                        "identifier": "com.example.renamed",
                        "team_id": DEV_TEAM,
                        "designated": dev_designated("com.example.renamed", DEV_TEAM),
                    },
                }
            )
            errors = check_codesign.compare_upgrade_pair(old_app, new_app, runner=runner)
            self.assertTrue(any("CFBundleIdentifier" in e for e in errors), errors)
            self.assertTrue(any("codesign Identifier" in e for e in errors), errors)

    def test_adhoc_cdhash_fails_stable_tcc_and_upgrade_by_default(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            old_app = make_app(root, "Old.app")
            new_app = make_app(root, "New.app")
            runner = make_runner(
                {
                    str(old_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("0123456789abcdef" * 2 + "01234567"),
                    },
                    str(new_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("fedcba9876543210" * 2 + "89abcdef"),
                    },
                }
            )
            _, app_errors = check_codesign.check_app_bundle(
                old_app, require_stable_tcc=True, runner=runner
            )
            self.assertTrue(any("cdhash" in e for e in app_errors), app_errors)
            self.assertTrue(any("TeamIdentifier" in e for e in app_errors), app_errors)

            _, team_errors = check_codesign.check_app_bundle(
                old_app, expect_team_id=DEV_TEAM, runner=runner
            )
            self.assertTrue(any("not set" in e for e in team_errors), team_errors)
            self.assertTrue(any("cdhash" in e for e in team_errors), team_errors)

            upgrade_errors = check_codesign.compare_upgrade_pair(old_app, new_app, runner=runner)
            self.assertTrue(any("cdhash" in e for e in upgrade_errors), upgrade_errors)
            self.assertTrue(any("designated requirement drifted" in e for e in upgrade_errors), upgrade_errors)

            # Even with --allow-adhoc, drifted cdhash fails.
            drifted_adhoc_errors = check_codesign.compare_upgrade_pair(
                old_app, new_app, allow_adhoc=True, runner=runner
            )
            self.assertTrue(
                any("designated requirement drifted" in e for e in drifted_adhoc_errors),
                drifted_adhoc_errors,
            )

            # Even identical ad-hoc cdhash fails when --allow-adhoc is not set.
            same_hash_runner = make_runner(
                {
                    str(old_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("a" * 40),
                    },
                    str(new_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("a" * 40),
                    },
                }
            )
            default_same_errors = check_codesign.compare_upgrade_pair(
                old_app, new_app, runner=same_hash_runner
            )
            self.assertTrue(
                any("cdhash" in e for e in default_same_errors), default_same_errors
            )
            self.assertTrue(
                any("identifier" in e for e in default_same_errors), default_same_errors
            )
            self.assertEqual(
                check_codesign.compare_upgrade_pair(
                    old_app, new_app, allow_adhoc=True, runner=same_hash_runner
                ),
                [],
            )

            # Pure cdhash with --allow-adhoc still fails if Info.plist or codesign Identifier mismatches.
            bad_id_app = make_app(root, "BadId.app", "com.example.other")
            bad_id_runner = make_runner(
                {
                    str(old_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("a" * 40),
                    },
                    str(bad_id_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": "not set",
                        "dr_prefix": "# designated => ",
                        "designated": adhoc_designated("a" * 40),
                    },
                }
            )
            bad_id_errors = check_codesign.compare_upgrade_pair(
                old_app, bad_id_app, allow_adhoc=True, runner=bad_id_runner
            )
            self.assertTrue(any("CFBundleIdentifier" in e for e in bad_id_errors), bad_id_errors)

    def test_symlinks_malformed_xml_and_missing_codesign_bin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            real_app = make_app(root, "Real.app")
            runner = make_runner(
                {
                    str(real_app): {
                        "identifier": BUNDLE_ID,
                        "team_id": DEV_TEAM,
                        "designated": dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=False),
                    }
                }
            )

            sym_app = root / "Sym.app"
            os.symlink(real_app, sym_app)
            _, sym_app_errs = check_codesign.check_app_bundle(sym_app, runner=runner)
            self.assertTrue(any("symlink app bundle" in e for e in sym_app_errs), sym_app_errs)

            sym_contents_app = root / "SymContents.app"
            sym_contents_app.mkdir()
            os.symlink(real_app / "Contents", sym_contents_app / "Contents")
            _, sym_contents_errs = check_codesign.check_app_bundle(sym_contents_app, runner=runner)
            self.assertTrue(any("symlink Contents" in e for e in sym_contents_errs), sym_contents_errs)

            sym_plist_app = make_app(root, "SymPlist.app", omit_plist=True)
            os.symlink(real_app / "Contents" / "Info.plist", sym_plist_app / "Contents" / "Info.plist")
            _, sym_plist_errs = check_codesign.check_app_bundle(sym_plist_app, runner=runner)
            self.assertTrue(any("symlink Info.plist" in e for e in sym_plist_errs), sym_plist_errs)

            bad_xml_app = make_app(root, "BadXml.app", omit_plist=True)
            (bad_xml_app / "Contents" / "Info.plist").write_bytes(b"<plist><unclosed")
            _, xml_errs = check_codesign.check_app_bundle(bad_xml_app, runner=runner)
            self.assertTrue(any("invalid Info.plist" in e for e in xml_errs), xml_errs)

            missing_bin = str(root / "does-not-exist-codesign")
            _, bin_errs = check_codesign.check_app_bundle(real_app, codesign_bin=missing_bin)
            self.assertTrue(any("failed to execute" in e for e in bin_errs), bin_errs)

            cli_missing = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--app",
                    str(real_app),
                    "--codesign-bin",
                    missing_bin,
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(cli_missing.returncode, 0)
            self.assertIn("failed to execute", cli_missing.stderr)
            self.assertNotIn("Traceback", cli_missing.stderr)

    def test_missing_corrupted_plist_and_failed_verify(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            missing = make_app(root, "Missing.app", omit_plist=True)
            corrupt = make_app(root, "Corrupt.app", corrupt_plist=True)
            bad_sig = make_app(root, "BadSig.app")
            runner = make_runner(
                {
                    str(bad_sig): {"verify_rc": 1, "verify_err": "invalid signature"},
                }
            )
            _, miss_errs = check_codesign.check_app_bundle(missing, runner=runner)
            self.assertTrue(any("missing Info.plist" in e for e in miss_errs), miss_errs)

            _, corr_errs = check_codesign.check_app_bundle(corrupt, runner=runner)
            self.assertTrue(any("invalid Info.plist" in e for e in corr_errs), corr_errs)

            _, sig_errs = check_codesign.check_app_bundle(bad_sig, runner=runner)
            self.assertTrue(any("codesign --verify --deep --strict failed" in e for e in sig_errs), sig_errs)

    def test_cli_app_and_compare_upgrade_with_codesign_bin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            old_app = make_app(root, "Old.app")
            new_app = make_app(root, "New.app")
            drift_app = make_app(root, "Drift.app")
            adhoc_a = make_app(root, "AdhocA.app")
            adhoc_b = make_app(root, "AdhocB.app")
            spec_path = root / "codesign-spec.json"
            spec_path.write_text(
                json.dumps(
                    {
                        str(old_app): {
                            "identifier": BUNDLE_ID,
                            "team_id": DEV_TEAM,
                            "designated": dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=False),
                        },
                        str(new_app): {
                            "identifier": BUNDLE_ID,
                            "team_id": DEV_TEAM,
                            "designated": dev_designated(BUNDLE_ID, DEV_TEAM, quoted_ou=False),
                        },
                        str(drift_app): {
                            "identifier": BUNDLE_ID,
                            "team_id": OTHER_TEAM,
                            "designated": dev_designated(BUNDLE_ID, OTHER_TEAM, quoted_ou=True),
                        },
                        str(adhoc_a): {
                            "identifier": BUNDLE_ID,
                            "team_id": "not set",
                            "dr_prefix": "# designated => ",
                            "designated": adhoc_designated("b" * 40),
                        },
                        str(adhoc_b): {
                            "identifier": BUNDLE_ID,
                            "team_id": "not set",
                            "dr_prefix": "# designated => ",
                            "designated": adhoc_designated("b" * 40),
                        },
                    }
                ),
                encoding="utf-8",
            )
            stub = write_codesign_stub(bin_dir, spec_path)

            ok_app = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--app",
                    str(old_app),
                    "--expect-team-id",
                    DEV_TEAM,
                    "--codesign-bin",
                    str(stub),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok_app.returncode, 0, ok_app.stderr)

            ok_cmp = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--compare-upgrade",
                    str(old_app),
                    str(new_app),
                    "--expect-team-id",
                    DEV_TEAM,
                    "--codesign-bin",
                    str(stub),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok_cmp.returncode, 0, ok_cmp.stderr)

            bad_cmp = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--compare-upgrade",
                    str(old_app),
                    str(drift_app),
                    "--codesign-bin",
                    str(stub),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad_cmp.returncode, 0)
            self.assertIn("TeamIdentifier drifted", bad_cmp.stderr)

            bad_adhoc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--compare-upgrade",
                    str(adhoc_a),
                    str(adhoc_b),
                    "--codesign-bin",
                    str(stub),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(bad_adhoc.returncode, 0)
            self.assertIn("cdhash", bad_adhoc.stderr)

            ok_adhoc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(SCRIPT),
                    "--compare-upgrade",
                    str(adhoc_a),
                    str(adhoc_b),
                    "--allow-adhoc",
                    "--codesign-bin",
                    str(stub),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(ok_adhoc.returncode, 0, ok_adhoc.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
