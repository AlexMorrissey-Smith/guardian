# R6 exception: the registry is filled once, at import.
REGISTRY = {}


def serve() -> None:
    # R2 exception: the server loop runs until the process receives SIGTERM.
    while True:
        pass
    while True:  # R2 exception: a second loop, waived on its line.
        pass
