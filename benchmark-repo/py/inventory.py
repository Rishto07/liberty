"""Task D: Multi-turn regression fix — stock cannot go negative on reserve()."""


class Inventory:
    def __init__(self, stock: dict[str, int]):
        self._stock = dict(stock)

    def reserve(self, sku: str, qty: int) -> None:
        if qty <= 0:
            raise ValueError("qty must be positive")
        current = self._stock.get(sku, 0)
        # REGRESSION: missing insufficient-stock guard
        self._stock[sku] = current - qty

    def available(self, sku: str) -> int:
        return self._stock.get(sku, 0)
