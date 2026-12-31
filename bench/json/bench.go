package main

import (
	"encoding/json"
	"fmt"
	"strconv"
	"time"
)

func main() {
	rounds := 5
	start := time.Now()
	total, size := 0, 0
	for r := 0; r < rounds; r++ {
		list := make([]map[string]any, 0, 20000)
		for i := 0; i < 20000; i++ {
			list = append(list, map[string]any{"id": i, "name": "user " + strconv.Itoa(i), "score": float64(i) * 0.5, "active": i%2 == 0})
		}
		text, _ := json.Marshal(list)
		size = len(text)
		var back []map[string]any
		json.Unmarshal(text, &back)
		for _, item := range back {
			total += int(item["id"].(float64))
		}
	}
	fmt.Println("bytes", size, "sum", total, "ms per round", time.Since(start).Milliseconds()/int64(rounds))
}
