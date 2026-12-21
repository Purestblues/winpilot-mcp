import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
import zipfile


ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
ARCHIVE = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / f"winpilot-mcp-v{VERSION}-win-x64.zip"
OLD_ARCHIVE = ROOT / "winpilot-mcp-v0.5.0-win-x64.zip"
POWERSHELL = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"


def extract(archive, destination):
    with zipfile.ZipFile(archive) as source:
        for entry in source.infolist():
            relative = Path(entry.filename.replace("\\", "/"))
            if relative.is_absolute() or ".." in relative.parts:
                raise ValueError(entry.filename)
            target = destination / relative
            if entry.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(source.read(entry))


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def snapshot(root):
    return {
        str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in root.rglob("*") if path.is_file()
    }


class InstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.sandbox = Path(tempfile.mkdtemp(prefix="installer-regression-", dir=ROOT / "target"))
        cls.package = cls.sandbox / "package"
        extract(ARCHIVE, cls.package)
        cls.manifest = json.loads((cls.package / "manifest.json").read_text(encoding="utf-8"))
        print(f"Installer sandbox: {cls.sandbox}", flush=True)

    def setUp(self):
        self.case = Path(tempfile.mkdtemp(prefix=f"{self._testMethodName}-", dir=self.sandbox))
        self.home = self.case / "user home"
        self.appdata = self.case / "app data"
        self.home.mkdir()
        self.appdata.mkdir()

    @property
    def exe(self):
        return self.home / ".winpilot/bin/winpilot-mcp.exe"

    def install(self, *arguments, target="binary", package=None, expected=0):
        args = [str((package or self.package) / "install.ps1"), "-UserHome", str(self.home),
                "-AppDataDir", str(self.appdata), "-Target", target, "-Json", *arguments]
        quote = lambda value: "'" + value.replace("'", "''") + "'"
        invocation = "& " + quote(args[0]) + " " + " ".join(
            arg if arg.startswith("-") else quote(arg) for arg in args[1:]
        )
        command = "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); " + invocation + "; exit $LASTEXITCODE"
        result = subprocess.run([str(POWERSHELL), "-NoProfile", "-Command", command],
                                capture_output=True, text=True, encoding="utf-8", timeout=100)
        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
        report = json.loads(result.stdout)
        if expected:
            self.assertEqual(report["status"], "error")
        return report

    def test_payload_checksums_and_archive_hash(self):
        sums = (self.package / "SHA256SUMS.txt").read_text(encoding="utf-8")
        entries = dict(line.split("  ", 1)[::-1] for line in sums.splitlines() if line)
        actual = {str(path.relative_to(self.package)).replace("\\", "/")
                  for path in self.package.rglob("*") if path.is_file() and path.name != "SHA256SUMS.txt"}
        self.assertEqual(set(entries), actual)
        for relative, expected in entries.items():
            self.assertEqual(hashlib.sha256((self.package / relative).read_bytes()).hexdigest(), expected, relative)
        expected = Path(str(ARCHIVE) + ".sha256").read_text().split()[0]
        self.assertEqual(hashlib.sha256(ARCHIVE.read_bytes()).hexdigest(), expected)
        self.assertEqual(self.manifest["agent_entrypoint"], "README.md")
        self.assertEqual(len(self.manifest["tools"]), 8)
        self.assertEqual(self.manifest["screenshot_delivery"], ["file", "inline", "both"])

    def test_dry_run_and_print_config_do_not_write(self):
        before = snapshot(self.case)
        report = self.install("-DryRun", target="cursor")
        self.assertEqual(report["status"], "dry_run")
        self.assertEqual(report["changed_files"], [])
        self.assertEqual(report["smoke_test"]["status"], "not_run")
        config = self.install("-PrintConfig", target="codex")
        self.assertEqual(Path(config["mcpServers"]["gui_controller"]["command"]), self.exe)
        self.assertEqual(before, snapshot(self.case))
        self.assertFalse((self.home / ".winpilot").exists())

    def test_fresh_install_and_idempotent_repeat(self):
        report = self.install()
        self.assertEqual(report["status"], "installed")
        self.assertEqual(report["smoke_test"], {"status": "ok", "version": self.manifest["version"], "tools": 8})
        self.assertTrue(report["registration_required"])
        metadata = self.home / ".winpilot/version.json"
        before = metadata.read_bytes()
        report = self.install()
        self.assertEqual(report["status"], "already_current")
        self.assertEqual(report["changed_files"], [])
        self.assertEqual(report["backups"], [])
        self.assertEqual(before, metadata.read_bytes())
        self.assertEqual(list((self.home / ".winpilot").glob("*update*")), [])

    def test_same_version_binary_and_skill_repair(self):
        self.install()
        with self.exe.open("ab") as exe:
            exe.write(b"changed for repair regression")
        skill = self.home / ".agents/skills/gui-verify/SKILL.md"
        skill.write_text("old skill", encoding="utf-8")
        report = self.install()
        self.assertEqual(report["status"], "repaired")
        self.assertEqual(self.exe.read_bytes(), (self.package / "winpilot-mcp.exe").read_bytes())
        self.assertTrue(any(".old." in path for path in report["backups"]))
        self.assertTrue(any("SKILL.md.bak." in path for path in report["backups"]))
        self.assertEqual(self.install()["status"], "already_current")

    def test_cursor_preserves_custom_fields_backups_and_other_hosts(self):
        config = self.home / ".cursor/mcp.json"
        entry = {"command": "C:\\previous\\winpilot-mcp.exe", "args": ["old"],
                 "env": {"CUSTOM": "retained"}, "disabled": True, "autoApprove": ["gui_list_windows"]}
        original = {"custom": 19, "mcpServers": {"other": {"command": "other.exe"}, "gui_controller": entry}}
        write(config, json.dumps(original))
        unrelated = self.home / ".codex/config.toml"
        write(unrelated, '# untouched\nmodel = "test"\n')
        before = unrelated.read_bytes()
        report = self.install(target="cursor")
        updated = json.loads(config.read_text(encoding="utf-8"))
        self.assertEqual(updated["custom"], 19)
        self.assertEqual(updated["mcpServers"]["other"], original["mcpServers"]["other"])
        current = updated["mcpServers"]["gui_controller"]
        for key in ("env", "disabled", "autoApprove"):
            self.assertEqual(current[key], entry[key])
        self.assertEqual(current["args"], [])
        self.assertEqual(report["configured_hosts"], ["cursor"])
        self.assertFalse(report["registration_required"])
        self.assertEqual(unrelated.read_bytes(), before)
        backups = [Path(path) for path in report["backups"] if "mcp.json.bak." in path]
        self.assertEqual(json.loads(backups[0].read_text(encoding="utf-8")), original)
        self.assertEqual(self.install(target="cursor")["status"], "already_current")

    def test_bad_json_fails_before_any_write(self):
        config = self.home / ".cursor/mcp.json"
        for raw in ('{"broken":', '[]', '{"mcpServers":null}', '{"mcpServers":[]}'):
            with self.subTest(raw=raw):
                write(config, raw)
                before = snapshot(self.case)
                report = self.install(target="cursor", expected=1)
                self.assertEqual(report["changed_files"], [])
                self.assertEqual(snapshot(self.case), before)

    def test_connector_name_conflict_is_not_overwritten(self):
        config = self.home / ".cursor/mcp.json"
        for entry in ({"url": "http://127.0.0.1:12345/mcp"}, {"command": "another-product.exe"}):
            with self.subTest(entry=entry):
                write(config, json.dumps({"mcpServers": {"gui_controller": entry}}))
                before = snapshot(self.case)
                self.install(target="cursor", expected=1)
                self.assertEqual(snapshot(self.case), before)

    def test_codex_preserves_toml_comments_custom_fields_and_env(self):
        config = self.home / ".codex/config.toml"
        original = '''# root comment
model = "test"
[mcp_servers.other]
command = "other.exe"
[mcp_servers.gui_controller] # server comment
command = 'C:\\old\\winpilot-mcp.exe' # command comment
args = ["old"] # args comment
startup_timeout_sec = 90
enabled = false
# custom comment
[mcp_servers.gui_controller.env]
CUSTOM = "retain"
[features]
example = true
'''
        write(config, original)
        report = self.install(target="codex")
        text = config.read_text(encoding="utf-8")
        updated = tomllib.loads(text)
        entry = updated["mcp_servers"]["gui_controller"]
        self.assertEqual(Path(entry["command"]), self.exe)
        self.assertEqual(entry["args"], [])
        self.assertEqual(entry["startup_timeout_sec"], 90)
        self.assertFalse(entry["enabled"])
        self.assertEqual(entry["env"], {"CUSTOM": "retain"})
        self.assertTrue(updated["features"]["example"])
        for comment in ("root", "server", "command", "args", "custom"):
            self.assertIn(f"# {comment} comment", text)
        self.assertEqual(report["configured_hosts"], ["codex"])
        self.assertEqual(self.install(target="codex")["status"], "already_current")

    def test_unsupported_toml_is_untouched(self):
        config = self.home / ".codex/config.toml"
        for raw in ("[mcp_servers.'gui_controller']\ncommand='winpilot-mcp.exe'\n",
                    '[mcp_servers.gui_controller]\ncommand="""winpilot-mcp.exe"""\n',
                    '[mcp_servers.gui_controller]\nargs=[\n"a"\n]\n',
                    '[mcp_servers.gui_controller]\ncommand="different.exe"\n',
                    '[mcp_servers.gui_controller]\nargs=[]\nargs=[]\n',
                    '[mcp_servers.gui_controller]\nargs=[]\n[mcp_servers.gui_controller]\nargs=[]\n'):
            with self.subTest(raw=raw):
                write(config, raw)
                before = snapshot(self.case)
                self.install(target="codex", expected=1)
                self.assertEqual(snapshot(self.case), before)

    def test_toml_header_at_eof_and_basic_quoted_path(self):
        config = self.home / ".codex/config.toml"
        write(config, '[mcp_servers.gui_controller]')
        self.install(target="codex")
        self.assertEqual(Path(tomllib.loads(config.read_text())["mcp_servers"]["gui_controller"]["command"]), self.exe)
        write(config, '[mcp_servers.gui_controller]\ncommand="C:\\\\old\\\\winpilot-mcp.exe"\nargs=[]\n')
        self.install(target="codex")
        self.assertEqual(self.install(target="codex")["status"], "already_current")

    def test_qoder_registration_does_not_touch_internal_storage(self):
        internal = self.home / ".qoder/internal-sentinel.json"
        write(internal, '{"unrelated":"do not touch"}')
        before = snapshot(internal.parent)
        report = self.install(target="qoder")
        self.assertTrue(report["registration_required"])
        self.assertEqual(report["configured_hosts"], [])
        self.assertEqual(report["mcp_registration"]["name"], "gui_controller")
        self.assertEqual(snapshot(internal.parent), before)
        self.assertTrue((self.home / ".agents/skills/gui-verify/SKILL.md").is_file())

    def test_auto_multiple_hosts_only_installs_binary_and_shared_skill(self):
        (self.home / ".cursor").mkdir()
        (self.home / ".codex").mkdir()
        report = self.install(target="auto")
        self.assertEqual(report["target"], "binary")
        self.assertEqual(report["configured_hosts"], [])
        self.assertTrue(report["registration_required"])
        self.assertFalse((self.home / ".cursor/mcp.json").exists())
        self.assertFalse((self.home / ".codex/config.toml").exists())

    def test_auto_single_host_and_explicit_all(self):
        (self.home / ".cursor").mkdir()
        report = self.install(target="auto")
        self.assertEqual(report["target"], "cursor")
        self.assertFalse(report["registration_required"])
        (self.home / ".codex").mkdir()
        (self.home / ".qoder").mkdir()
        report = self.install(target="all")
        self.assertEqual(set(report["configured_hosts"]), {"codex", "cursor"})
        self.assertTrue(report["registration_required"])
        self.assertTrue((self.home / ".codex/skills/gui-verify/SKILL.md").exists())
        self.assertTrue((self.home / ".agents/skills/gui-verify/SKILL.md").exists())

    def test_other_host_targets(self):
        targets = {
            "antigravity": self.home / ".gemini/config/mcp_config.json",
            "claude": self.appdata / "Claude/claude_desktop_config.json",
            "windsurf": self.home / ".codeium/windsurf/mcp_config.json",
            "cline": self.appdata / "Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
            "roo": self.appdata / "Code/User/globalStorage/rooveterinaryinc.roo-cline/settings/mcp_settings.json",
        }
        for target, config in targets.items():
            with self.subTest(target=target):
                report = self.install(target=target)
                entry = json.loads(config.read_text(encoding="utf-8"))["mcpServers"]["gui_controller"]
                self.assertEqual(Path(entry["command"]), self.exe)
                self.assertEqual(entry["args"], [])
                if target in ("cline", "roo"):
                    self.assertFalse(entry["disabled"])
                    self.assertEqual(entry["autoApprove"], [])
                self.assertEqual(report["configured_hosts"], [target])
                self.assertEqual(self.install(target=target)["status"], "already_current")

    def test_running_old_binary_hot_swap(self):
        if not OLD_ARCHIVE.exists():
            self.skipTest("v0.5.0 archive required for the upgrade regression")
        with zipfile.ZipFile(OLD_ARCHIVE) as old:
            self.exe.parent.mkdir(parents=True)
            self.exe.write_bytes(old.read("winpilot-mcp.exe"))
        version = subprocess.check_output([str(self.exe), "--version"], text=True).strip()
        self.assertEqual(version, "winpilot-mcp 0.5.0")
        process = subprocess.Popen([str(self.exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, encoding="utf-8")
        try:
            report = self.install()
            self.assertEqual(report["status"], "updated")
            self.assertEqual(report["previous_version"], "0.5.0")
            self.assertIsNone(process.poll())
            self.assertTrue(any(".old." in backup for backup in report["backups"]))
            process.stdin.write('{"jsonrpc":"2.0","id":1,"method":"ping"}\n')
            process.stdin.flush()
            self.assertEqual(json.loads(process.stdout.readline())["id"], 1)
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            process.stdout.close()
            process.stderr.close()

    def test_downgrade_is_refused_before_any_write(self):
        self.exe.parent.mkdir(parents=True)
        shutil.copy2(POWERSHELL, self.exe)
        before = snapshot(self.case)
        report = self.install(expected=1)
        self.assertIn("downgrade refused", report["message"])
        self.assertEqual(snapshot(self.case), before)

    def test_corrupted_or_incomplete_package_is_refused(self):
        corrupt = self.case / "corrupt package"
        shutil.copytree(self.package, corrupt)
        with (corrupt / "README.md").open("a", encoding="utf-8") as readme:
            readme.write("corrupt")
        before = snapshot(self.home)
        self.assertIn("verification failed", self.install(package=corrupt, expected=1)["message"])
        (corrupt / "README.md").write_bytes((self.package / "README.md").read_bytes())
        (corrupt / "SHA256SUMS.txt").unlink()
        self.assertIn("missing", self.install(package=corrupt, expected=1)["message"])
        self.assertEqual(snapshot(self.home), before)

    def test_conflicting_operations_do_not_write(self):
        before = snapshot(self.case)
        self.assertIn("only one", self.install("-Uninstall", "-PrintConfig", expected=1)["message"])
        self.assertEqual(snapshot(self.case), before)

    def test_unicode_and_apostrophe_in_install_path(self):
        self.home = self.case / "user's home-\u6d4b\u8bd5"
        self.home.mkdir()
        report = self.install(target="codex")
        config = self.home / ".codex/config.toml"
        value = tomllib.loads(config.read_text(encoding="utf-8"))["mcp_servers"]["gui_controller"]["command"]
        self.assertEqual(Path(value), self.exe)
        self.assertEqual(report["smoke_test"]["status"], "ok")
        self.assertEqual(self.install(target="codex")["status"], "already_current")

    def test_uninstall_is_scoped_and_keeps_binary(self):
        self.install(target="cursor")
        config = self.home / ".cursor/mcp.json"
        obj = json.loads(config.read_text(encoding="utf-8"))
        obj["mcpServers"]["other"] = {"command": "other.exe"}
        write(config, json.dumps(obj))
        before = snapshot(self.case)
        self.assertEqual(self.install("-Uninstall", "-DryRun", target="cursor")["status"], "dry_run")
        self.assertEqual(snapshot(self.case), before)
        report = self.install("-Uninstall", target="cursor")
        self.assertEqual(report["status"], "unregistered")
        self.assertTrue(self.exe.is_file())
        self.assertTrue((self.home / ".winpilot/version.json").is_file())
        remaining = json.loads(config.read_text(encoding="utf-8"))
        self.assertEqual(remaining["mcpServers"], {"other": {"command": "other.exe"}})
        self.assertTrue(report["backups"])


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]], verbosity=2)
