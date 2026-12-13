__all__ = ["f"]
NAMES = ["a"]
LOOKUP = {key: 1 for key in "ab"}
LIMIT = 4
PAIR = (1, 2)
counter = 0
counter += 1
SEEN = set()


def f() -> None:
    global counter


def g() -> None:
    def inner() -> None:
        nonlocal_value = 1
    inner()
