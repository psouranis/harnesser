import unittest
from stats import mean, median


class Stats(unittest.TestCase):
    def test_mean_empty(self):
        self.assertEqual(mean([]), 0)

    def test_mean_rounding(self):
        self.assertEqual(mean([1, 2]), 1.5)

    def test_median_even(self):
        self.assertEqual(median([4, 1, 3, 2]), 2.5)

    def test_median_odd(self):
        self.assertEqual(median([3, 1, 2]), 2)


if __name__ == "__main__":
    unittest.main()
