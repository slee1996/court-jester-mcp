def display_handle(user: dict | None) -> str:
    if not isinstance(user, dict):
        return "guest"

    profile = user.get("profile")
    handle = profile.get("handle") if isinstance(profile, dict) else None
    if isinstance(handle, str) and handle.strip():
        return handle.strip().lower()

    username = user.get("username")
    if isinstance(username, str) and username.strip():
        return username.strip().lower()
    return "guest"
