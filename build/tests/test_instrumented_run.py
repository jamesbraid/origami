"""apps/android/ci/instrumented-run.sh turns an adb call that never answers into evidence and a failure."""
import os
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "apps" / "android" / "ci" / "instrumented-run.sh"

# The comma-separated globs in FAKE_ADB_HANG name the calls that never answer; the rest answer as a booted phone would.
FAKE_ADB = r"""#!/bin/sh
echo "$*" >> "$FAKE_ADB_LOG"
args="$*"
set -f
IFS=,
for pat in ${FAKE_ADB_HANG:-}; do
  case "$args" in
    $pat)
      [ -z "${FAKE_ADB_IGNORE_TERM:-}" ] || trap '' TERM
      exec sleep 600 ;;
  esac
done
for pat in ${FAKE_ADB_KILL:-}; do
  case "$args" in
    $pat) kill -9 $$ ;;
  esac
done
unset IFS
case "$*" in
  *"getprop sys.boot_completed"*) echo 1 ;;
  *get-serialno*) echo fake-1 ;;
  *"getprop ro.product.model"*) echo fakephone ;;
  *"getprop ro."*) echo x ;;
  *"wm size"*) echo "Physical size: 1080x2400" ;;
  *"wm density"*) echo "Physical density: 420" ;;
  *"devices -l"*) echo "List of devices attached" ;;
  *"logcat -d -t"*) echo "fake logcat line" ;;
  *"cat /data/anr"*) echo "fake anr trace" ;;
  *"ps -A"*) echo "4242 1 S futex_wait_queue 00:07 fake-qemu" ;;
  *"am instrument"*)
    echo "INSTRUMENTATION_STATUS: class=fans.irix.origami.FooTest"
    echo "INSTRUMENTATION_STATUS: test=works"
    echo "INSTRUMENTATION_STATUS_CODE: 1"
    echo "INSTRUMENTATION_STATUS: class=fans.irix.origami.FooTest"
    echo "INSTRUMENTATION_STATUS: test=works"
    echo "INSTRUMENTATION_STATUS_CODE: 0"
    echo "INSTRUMENTATION_CODE: -1" ;;
esac
exit 0
"""

# Slower than the 1 s bound plus the 5 s grace before a hung adb is killed, and far below the job's limit.
HARNESS_SECONDS = 30


class InstrumentedRun(unittest.TestCase):
    def run_script(self, hang=None, **env):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        tmp = Path(tmp.name)
        adb = tmp / "sdk" / "platform-tools" / "adb"
        adb.parent.mkdir(parents=True)
        adb.write_text(FAKE_ADB)
        adb.chmod(0o755)
        avd = tmp / "avd"
        avd.mkdir()
        (avd / "phone.log").write_text("emulator boot line\nemulator last line\n")
        self.out = tmp / "out"
        environ = {k: v for k, v in os.environ.items() if k not in ("ANDROID_SERIAL", "CLASS_TIMEOUT")}
        environ.update(ANDROID_HOME=str(tmp / "sdk"), ANDROID_AVD_HOME=str(avd), ANDROID_SERIAL="fake-1",
                       FAKE_ADB_LOG=str(tmp / "adb.log"), ADB_BOUND_CAP="1", **env)
        if hang:
            environ["FAKE_ADB_HANG"] = hang
        # Files, not pipes: a hung adb outliving the script must not hold the test.
        logs = (tmp / "stdout.txt", tmp / "stderr.txt")
        start = time.monotonic()
        with open(logs[0], "w") as stdout, open(logs[1], "w") as stderr:
            p = subprocess.Popen([str(SCRIPT), str(self.out), "FooTest"], env=environ, text=True,
                                 stdout=stdout, stderr=stderr, start_new_session=True)
            try:
                p.wait(timeout=HARNESS_SECONDS)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL)
                p.wait()
                self.fail(f"the script was still running after {HARNESS_SECONDS} s with {hang!r} hung")
        stdout, stderr = logs[0].read_text(), logs[1].read_text()
        self.elapsed = time.monotonic() - start
        self.read = lambda name: (self.out / name).read_text() if (self.out / name).exists() else ""
        return p.returncode, stdout, stderr

    def assert_stalled(self, rc, stderr, phase, call, answering=True, kind="STALLED"):
        self.assertNotEqual(rc, 0)
        self.assertLess(self.elapsed, HARNESS_SECONDS)
        self.assertIn(f"{phase} {kind}", self.read("results.txt"))
        self.assertIn(f"{phase} {kind}", self.read("final.txt"))
        self.assertNotIn("TIMEOUT", self.read("results.txt"))
        self.assertIn(kind, stderr)
        self.assertIn(call, stderr)
        evidence = self.read("evidence.txt")
        self.assertIn(call, evidence)
        self.assertIn("emulator last line", evidence)
        if answering:
            self.assertIn("fake logcat line", self.read("evidence-logcat.txt"))
            self.assertIn("fake anr trace", self.read("evidence-anr.txt"))
            self.assertIn("4242 1 S futex_wait_queue 00:07 fake-qemu", self.read("evidence-ps.txt"))

    def test_every_call_answering_passes(self):
        rc, stdout, stderr = self.run_script()
        self.assertEqual(rc, 0, stderr)
        self.assertIn("FooTest PASS FooTest#works", self.read("final.txt"))
        self.assertIn("together PASS FooTest#works", self.read("final.txt"))
        self.assertNotIn("STALLED", stdout + stderr)
        self.assertEqual(self.read("evidence.txt"), "")

    def test_a_logcat_clear_that_never_answers_is_a_stall(self):
        rc, stdout, stderr = self.run_script(hang="*logcat -c*")
        self.assert_stalled(rc, stderr, "FooTest", "logcat -c")

    def test_a_package_clear_that_never_answers_is_a_stall(self):
        rc, stdout, stderr = self.run_script(hang="*pm clear*")
        self.assert_stalled(rc, stderr, "FooTest", "pm clear")

    def test_a_stall_before_the_first_class_names_the_setup_phase(self):
        rc, stdout, stderr = self.run_script(hang="*wm size*")
        self.assert_stalled(rc, stderr, "setup", "wm size")

    def test_an_adb_that_ignores_the_stop_signal_is_still_ended(self):
        rc, stdout, stderr = self.run_script(hang="*get-serialno*", FAKE_ADB_IGNORE_TERM="1")
        self.assert_stalled(rc, stderr, "setup", "get-serialno")

    def test_a_force_stop_after_a_class_timeout_is_a_stall_not_a_pass(self):
        rc, stdout, stderr = self.run_script(hang="*am instrument*,*force-stop*", CLASS_TIMEOUT="1")
        self.assert_stalled(rc, stderr, "FooTest", "force-stop")

    def test_an_adb_that_answers_nothing_still_leaves_evidence(self):
        rc, stdout, stderr = self.run_script(hang="*")
        self.assert_stalled(rc, stderr, "setup", "wait-for-device", answering=False)

    def test_a_class_running_past_the_deadline_ends_the_script_at_the_deadline(self):
        rc, stdout, stderr = self.run_script(hang="*am instrument*", CLASS_TIMEOUT="600", DEADLINE_SECONDS="3")
        self.assert_stalled(rc, stderr, "FooTest", "FooTest was still running", kind="DEADLINE")
        self.assertGreaterEqual(self.elapsed, 2)  # the deadline counts whole seconds

    def test_a_deadline_that_passed_between_calls_ends_the_script_before_the_next_one(self):
        rc, stdout, stderr = self.run_script(DEADLINE_SECONDS="0")
        self.assert_stalled(rc, stderr, "setup", "the deadline passed before adb", kind="DEADLINE")

    def test_no_time_left_ends_the_script_instead_of_an_unbounded_call(self):
        # A call that returns in the deadline's last second leaves 0 s, and timeout 0 would never fire.
        out = Path(tempfile.mkdtemp())
        self.addCleanup(subprocess.run, ["rm", "-rf", str(out)])
        script = 'adb=true adb_out="$1"; . "$2"; adb_clamp 600 FooTest; echo "ran unbounded with $adb_secs s"'
        proc = subprocess.run(["sh", "-c", script, "sh", str(out), str(SCRIPT.parent / "adb-bound.sh")],
                              env=dict(os.environ, DEADLINE_SECONDS="0"), capture_output=True, text=True, timeout=HARNESS_SECONDS)
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn("ran unbounded", proc.stdout)
        self.assertIn("the deadline passed before FooTest", proc.stderr)
        self.assertIn("setup DEADLINE", (out / "results.txt").read_text())

    def test_an_instrumentation_killed_early_is_died_not_a_timeout(self):
        rc, stdout, stderr = self.run_script(FAKE_ADB_KILL="*am instrument*", CLASS_TIMEOUT="600")
        self.assertNotEqual(rc, 0)
        self.assertIn("FooTest DIED", self.read("final.txt"))
        self.assertNotIn("TIMEOUT", self.read("results.txt"))


if __name__ == "__main__":
    unittest.main()
