def copy(src: bytes, max_size: int) -> bytes:
    tmp = src[:max_size]
    tmp = tmp + b""
    size_max = max_size
    return tmp
