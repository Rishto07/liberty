"""Task C (file 2 of 2): Format currency total using pricing.subtotal."""
from pricing import subtotal


def format_invoice(items: list[float], currency: str = "USD") -> str:
    amount = subtotal(items)
    # BUG: ignores currency parameter and always prints "$"
    return f"${amount:.2f}"
