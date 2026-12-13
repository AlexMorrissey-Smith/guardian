
def first(value: int) -> int:
    total = value
    total = total + 1
    total = total * 2
    total = total - 1
    return total


def second(value: int) -> int:
    assert value > 0
    total = value
    total = total + 1
    total = total * 2
    return total


def short(value: int) -> int:
    return value
