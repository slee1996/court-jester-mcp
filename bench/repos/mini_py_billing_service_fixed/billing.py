def billing_country(order: dict | None) -> str:
    if not isinstance(order, dict):
        return "US"

    billing = order.get("billing")
    country = billing.get("country") if isinstance(billing, dict) else None
    if isinstance(country, str) and country.strip():
        return country.strip().upper()
    return "US"
