class Store:
    def put(self, value: int) -> None:
        self.count = value
        if value < 0:
            raise ValueError("negative")
        raise ValueError("twice")

    def get(self, value: int) -> None:
        if value < 0:
            raise ValueError("negative")
        self.count = value
