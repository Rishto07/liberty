import unittest
from calc import calculate_discount


class TestCalc(unittest.TestCase):
    def test_ten_percent_discount(self):
        self.assertEqual(calculate_discount(100.0, 10.0), 90.0)

    def test_zero_percent_discount(self):
        self.assertEqual(calculate_discount(49.99, 0.0), 49.99)

    def test_invalid_percent(self):
        with self.assertRaises(ValueError):
            calculate_discount(100.0, 150.0)


if __name__ == "__main__":
    unittest.main()
