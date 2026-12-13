def f(n: int) -> int:
    return g(n)


def g(n: int) -> int:
    return f(n)


class Walker:
    def visit(self) -> None:
        self.visit()


def h(n: int) -> int:
    return n
