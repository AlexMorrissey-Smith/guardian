import importlib
import os


def run(name: str, target: object) -> None:
    eval(name)
    exec(name)
    getattr(target, name)
    getattr(target, "size")
    setattr(target, "size", 1)
    importlib.import_module(name)
    importlib.import_module("json")
    globals()["x"] = 1
    globals().update({})
    print(locals())
    os.sep = "/"


class Model(Base, metaclass=Registry):
    def __getattr__(self, name: str) -> int:
        return 1
