import itertools
from itertools import cycle, repeat

items = (1, 2)
while True:
    break
while 1:
    break
for _ in itertools.count():
    break
for _ in cycle(items):
    break
for _ in repeat(1):
    break
for _ in repeat(1, 3):
    break
for _ in zip(items, itertools.count()):
    break
