import unittest
from inventory import Inventory


class TestInventory(unittest.TestCase):
    def test_reserve_valid(self):
        inv = Inventory({"sku-1": 5})
        inv.reserve("sku-1", 3)
        self.assertEqual(inv.available("sku-1"), 2)

    def test_reserve_insufficient_raises_and_preserves_stock(self):
        inv = Inventory({"sku-1": 2})
        with self.assertRaises(ValueError):
            inv.reserve("sku-1", 5)
        self.assertEqual(inv.available("sku-1"), 2)


if __name__ == "__main__":
    unittest.main()
