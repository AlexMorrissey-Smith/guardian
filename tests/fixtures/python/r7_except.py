def a() -> None:
    try:
        work()
    except:
        raise


def b() -> None:
    try:
        work()
    except ValueError:
        pass


def c() -> None:
    try:
        work()
    except OSError:
        ...


def d() -> None:
    try:
        work()
    except (ValueError, Exception):
        log()


def e() -> None:
    try:
        work()
    except Exception:
        raise


def f() -> None:
    try:
        work()
    except KeyError as error:
        log(error)
