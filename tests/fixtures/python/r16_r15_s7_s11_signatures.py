def untyped(a, b: int):
    return a


def typed(a: int, *, verbose: bool = False) -> int:
    return a


def flags(path: str, verbose: bool) -> None:
    pass


def defaults(path: str, force=False) -> None:
    pass


def pair(width: int, height: int) -> None:
    pass


def anything(value: object) -> None:
    pass


class Shape:
    def __init__(self, size: int):
        self.size = size

    @classmethod
    def make(cls, size: int) -> "Shape":
        return cls(size)

    def area(self, scale) -> int:
        return self.size
