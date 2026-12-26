import unittest
from formatter import format_invoice


class TestInvoice(unittest.TestCase):
    def test_usd_default(self):
        self.assertEqual(format_invoice([10.0, 5.5]), "USD 15.50")

    def test_eur_currency(self):
        self.assertEqual(format_invoice([20.0, 2.25], "EUR"), "EUR 22.25")


if __name__ == "__main__":
    unittest.main()
