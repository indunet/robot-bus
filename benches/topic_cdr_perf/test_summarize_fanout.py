import unittest

from summarize_fanout import summarize_trial


class FanoutSummaryTest(unittest.TestCase):
    @staticmethod
    def trial(*readers):
        return {
            "data_bytes": 64,
            "target_hz": 3,
            "prefix": [0, 1] + [0] * 10 + [64, 0, 0, 0],
            "start_ns": 1,
            "send_end_ns": 1_000_000_001,
            "settled_ns": 1_100_000_001,
            "sent_ns": [1, 333_333_334, 666_666_667],
            "readers": [
                {"arrivals_ns": arrivals, "invalid": 0, "duplicates": 0}
                for arrivals in readers
            ],
        }

    def test_completion_is_per_sequence_and_uses_last_callback(self):
        trial = self.trial([1_000_001, 0, 667_000_000], [2_900_001, 334_000_000, 0])
        result = summarize_trial(trial, 64, 3, 2, 1)
        self.assertEqual(result["min_delivery_pct"], 200 / 3)
        self.assertEqual(result["all_delivery_pct"], 100 / 3)
        self.assertEqual(result["complete_samples"], 1)
        self.assertEqual(result["all_p50_us"], 2900)
        self.assertEqual(result["all_p99_us"], 2900)
        self.assertFalse(result["passed"])

    def test_window_and_settle_cutoffs(self):
        trial = self.trial([2, 333_333_335, 1_100_000_001], [2, 333_333_335, 1_100_000_002])
        result = summarize_trial(trial, 64, 3, 2, 1)
        self.assertEqual(result["min_recv_hz"], 2)
        self.assertEqual(result["min_delivery_pct"], 200 / 3)
        self.assertEqual(result["complete_samples"], 2)

    def test_rejects_callback_before_send(self):
        trial = self.trial([2, 333_333_333, 0])
        with self.assertRaisesRegex(ValueError, "callback precedes publish"):
            summarize_trial(trial, 64, 3, 1, 1)

    def test_no_complete_frame_has_no_latency(self):
        trial = self.trial([2, 0, 0], [0, 333_333_335, 0])
        result = summarize_trial(trial, 64, 3, 2, 1)
        self.assertEqual(result["complete_samples"], 0)
        self.assertIsNone(result["all_p50_us"])
        self.assertIsNone(result["all_p99_us"])

    def test_cpu_percentage_is_normalized_to_one_core(self):
        trial = self.trial([2, 333_333_335, 666_666_668])
        trial.update(process_cpu_ns=1_750_000_000, publisher_cpu_ns=800_000_000)
        result = summarize_trial(trial, 64, 3, 1, 1)
        self.assertEqual(result["process_cpu_pct"], 175)
        self.assertEqual(result["publisher_cpu_pct"], 80)
        self.assertEqual(result["other_threads_cpu_pct"], 95)

    def test_missing_cpu_is_supported_but_impossible_cpu_is_rejected(self):
        trial = self.trial([2, 333_333_335, 666_666_668])
        self.assertIsNone(summarize_trial(trial, 64, 3, 1, 1)["process_cpu_pct"])
        trial.update(process_cpu_ns=10, publisher_cpu_ns=11)
        with self.assertRaisesRegex(ValueError, "invalid CPU time"):
            summarize_trial(trial, 64, 3, 1, 1)


if __name__ == "__main__":
    unittest.main()
