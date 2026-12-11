import runpy
from pathlib import Path
import unittest


ci_rust = runpy.run_path(str(Path(__file__).with_name("ci-rust.py")))


class TestBackendShards(unittest.TestCase):
    def test_new_backend_member_is_covered_without_testing_the_legacy_desktop(self):
        names = [
            "omgui", "omgui-ui-kit", "omgui-workspace-hack", "omgui-harness",
            "omgui-surfaces", "omgui-mcp", "omgui-app", "omgui-future-backend",
        ]
        packages = ci_rust["backend_packages"]({"packages": [{"name": name} for name in names]})
        partition = ci_rust["shard_packages"]
        shards = partition(packages, 2)
        self.assertCountEqual([name for shard in shards for name in shard], names[3:])
        self.assertEqual(partition(reversed(packages), 2), shards)
        load = [sum(ci_rust["WEIGHTS"].get(name, ci_rust["OTHER_WEIGHT"]) for name in shard) for shard in shards]
        self.assertLessEqual(max(load) - min(load), ci_rust["OTHER_WEIGHT"], load)

    def test_fixture_counts_packages_once_even_when_multiple_units_recompile(self):
        def artifact(package_id, fresh):
            return {"reason": "compiler-artifact", "package_id": package_id, "fresh": fresh}

        workspace = "path+file:///repo/crates/omgui-app#0.1.0"
        rebuilt = "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.228"
        fresh = "registry+https://github.com/rust-lang/crates.io-index#tokio@1.52.0"
        messages = [
            artifact(workspace, False), artifact(rebuilt, False), artifact(rebuilt, False),
            artifact(fresh, True), {"reason": "build-script-executed"},
        ]
        self.assertEqual(ci_rust["compiled_dependencies"](messages, {workspace}), (1, 2))


if __name__ == "__main__":
    unittest.main()
