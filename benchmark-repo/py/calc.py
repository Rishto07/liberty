"""Task A: Fix the bug in calculate_discount()."""


def calculate_discount(price: float, percent: float) -> float:
    if price < 0 or percent < 0 or percent > 100:
        raise ValueError("price and percent must be valid non-negative values")
    return round(price - price * (percent / 100.0), 2)
