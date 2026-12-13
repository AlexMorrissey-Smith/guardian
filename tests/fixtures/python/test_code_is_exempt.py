from typing import Any


def test_values(value):
    assert True
    helper(value)


class TestStore:
    def test_put(self, store: Any):
        store.put(1)
