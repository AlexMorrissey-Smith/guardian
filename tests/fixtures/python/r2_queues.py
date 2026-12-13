import asyncio
import queue
from collections import deque
from queue import LifoQueue

a = queue.Queue()
b = queue.Queue(maxsize=10)
c = queue.Queue(0)
d = asyncio.Queue(maxsize=0)
e = LifoQueue(5)
f = queue.SimpleQueue()
g = deque()
h = deque(maxlen=8)
i = deque([], 8)
j = deque(maxlen=None)
