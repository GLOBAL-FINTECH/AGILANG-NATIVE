import json, time
rounds = 5; t0 = time.perf_counter(); total = 0; size = 0
for r in range(rounds):
    lst = [{"id": i, "name": "user " + str(i), "score": i * 0.5, "active": i % 2 == 0} for i in range(20000)]
    text = json.dumps(lst, separators=(",", ":")); size = len(text)
    for item in json.loads(text): total += item["id"]
print("bytes", size, "sum", total, "ms per round", int((time.perf_counter() - t0) * 1000 / rounds))
