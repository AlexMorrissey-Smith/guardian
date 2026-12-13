class StoreError(Exception):
    pass


class FullError(StoreError):
    pass


class UnusedError(StoreError):
    pass


class Helper:
    pass


def put() -> None:
    raise FullError("full")


def get() -> None:
    raise StoreError
