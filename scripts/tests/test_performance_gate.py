import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("performance_gate", Path(__file__).parents[1] / "performance-gate.py")
GATE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GATE)


class PerformanceGateTests(unittest.TestCase):
    def test_metric_units_and_required_set(self):
        output = "buffer/load/100000-lines: median=1.5ms, min=1ms, max=2ms, samples=5\nbm25/rare-symbol: median=900ns, min=800ns, max=1µs, samples=5"
        actual = GATE.parse_metrics(output, ["buffer/load/100000-lines", "bm25/rare-symbol"])
        self.assertAlmostEqual(actual["buffer/load/100000-lines"], 1.5)
        self.assertAlmostEqual(actual["bm25/rare-symbol"], 0.0009)
        self.assertEqual(GATE.parse_metrics("  Time:       0.7s", ["chunk/go"]), {"chunk/go": 700.0})
        with self.assertRaises(ValueError):
            GATE.parse_metrics(output, ["missing"])

    def test_relative_absolute_and_noise_floor(self):
        self.assertEqual(GATE.compare(10, 11.5, 100, 0.1), "WARN")
        self.assertEqual(GATE.compare(10, 13, 100, 0.1), "FAIL")
        self.assertEqual(GATE.compare(100, 101, 100, 10), "FAIL")
        self.assertEqual(GATE.compare(0.001, 0.0015, 1, 0.001), "PASS")
        self.assertEqual(GATE.compare(20, 10, 100, 0.1), "PASS")

    def test_duplicate_and_zero_metrics_fail_closed(self):
        label = "bm25/rare-symbol: median=1µs\n"
        with self.assertRaises(ValueError):
            GATE.parse_metrics(label * 2, ["bm25/rare-symbol"])
        with self.assertRaises(ValueError):
            GATE.parse_metrics("bm25/rare-symbol: median=0ns", ["bm25/rare-symbol"])

    def test_p95_requires_enough_samples_and_valid_order(self):
        valid = "bm25/rare-symbol: median=1µs, p95=2µs, min=1µs, max=3µs, samples=31"
        self.assertEqual(GATE.parse_metrics(valid, ["bm25/rare-symbol"], True), {"bm25/rare-symbol": 0.001, "bm25/rare-symbol/p95": 0.002})
        with self.assertRaises(ValueError):
            GATE.parse_metrics(valid.replace("samples=31", "samples=5"), ["bm25/rare-symbol"], True)
        with self.assertRaises(ValueError):
            GATE.parse_metrics(valid.replace("p95=2µs", "p95=500ns"), ["bm25/rare-symbol"], True)

    def test_all_expected_metrics_have_budgets(self):
        actual = {metric for _, _, tests in GATE.SUITES.values() for metrics in tests.values() for metric in metrics}
        actual.update(metric for _, tests in GATE.EXTENDED.values() for metrics in tests.values() for metric in metrics)
        self.assertEqual(actual, set(GATE.BUDGETS))


if __name__ == "__main__":
    unittest.main()
