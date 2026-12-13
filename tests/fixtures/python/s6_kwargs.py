def outer(name: str, **options: int) -> None:
    inner(name, **options)
    inner(name, **{"size": 1})


def inner(name: str, **sizes: int) -> None:
    pass
