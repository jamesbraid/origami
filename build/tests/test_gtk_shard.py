"""crates/origami-gtk/ci/shard.sh deals every session to exactly one of a job's N shards."""
import subprocess
import unittest
from pathlib import Path

SHARD = Path(__file__).resolve().parents[2] / "crates" / "origami-gtk" / "ci" / "shard.sh"
ALL = "first-light settings layout hidpi-2x behaviour pointer-sway"


def taken(shard):
    script = f'ALL="{ALL}"; . {SHARD}; SHARD={shard}\nfor n in $ALL; do if mine "$n"; then echo "$n"; fi; done'
    out = subprocess.run(["sh", "-c", script], capture_output=True, text=True, check=True).stdout
    return out.split()


class GtkShard(unittest.TestCase):
    def test_every_session_runs_in_exactly_one_shard(self):
        shards = [taken(f"{i}/3") for i in range(3)]
        self.assertEqual(sorted(sum(shards, [])), sorted(ALL.split()))
        self.assertEqual([len(s) for s in shards], [2, 2, 2])

    def test_without_a_shard_every_session_runs(self):
        script = f'ALL="{ALL}"; . {SHARD}; for n in $ALL; do if mine "$n"; then echo "$n"; fi; done'
        out = subprocess.run(["sh", "-c", script], capture_output=True, text=True, check=True).stdout
        self.assertEqual(out.split(), ALL.split())


if __name__ == "__main__":
    unittest.main()
