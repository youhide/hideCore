"""Asks the API now and then, and works a little in between."""

import itertools
import random
import time
import urllib.request

PATHS = ["/products", "/products/42", "/cart", "/orders", "/search?q=lamp"]
held = bytearray(random.randbytes(48 << 20))
print("worker: ready")
for job in itertools.count(1):
    for _ in range(random.randint(1, 12)):
        urllib.request.urlopen("http://api:8000" + random.choice(PATHS)).read()
    sum(range(random.randint(1, 6) * 1_000_000))
    print(f"worker: job {job} done")
    time.sleep(random.random())
