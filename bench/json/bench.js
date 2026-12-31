const rounds = 5; const t0 = Date.now(); let total = 0, size = 0;
for (let r = 0; r < rounds; r++) {
  const list = [];
  for (let i = 0; i < 20000; i++) list.push({ id: i, name: "user " + i, score: i * 0.5, active: i % 2 === 0 });
  const text = JSON.stringify(list); size = text.length;
  for (const item of JSON.parse(text)) total += item.id;
}
console.log("bytes", size, "sum", total, "ms per round", (Date.now() - t0) / rounds);
