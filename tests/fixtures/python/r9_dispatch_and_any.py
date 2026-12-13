import typing
from typing import Any


def add(a: int) -> int:
    return a


def sub(a: int) -> int:
    return a


def run(value: Any) -> typing.Any:
    table = {"add": add, "sub": sub}
    lambdas = {"one": lambda: 1, "two": lambda: 2}
    mixed = {"add": add, "two": 2}
    unknown = {"a": len, "b": print}
