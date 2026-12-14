import unittest
from bank import Bank


class BankTests(unittest.TestCase):
    def test_cannot_overdraw(self):
        b = Bank()
        with self.assertRaises(ValueError):
            b.withdraw("a", 10)

    def test_transfer_is_atomic(self):
        b = Bank()
        b.deposit("a", 10)
        with self.assertRaises(ValueError):
            b.transfer("a", "b", 20)
        self.assertEqual(b.balances, {"a": 10})

    def test_transfer_moves_money(self):
        b = Bank()
        b.deposit("a", 10)
        b.transfer("a", "b", 4)
        self.assertEqual(b.balances, {"a": 6, "b": 4})

    def test_negative_deposit_rejected(self):
        b = Bank()
        with self.assertRaises(ValueError):
            b.deposit("a", -1)


if __name__ == "__main__":
    unittest.main()
