package minecraft

import (
	"encoding/json"
	"testing"
)

func TestParseTPS(t *testing.T) {
	for output, want := range map[string]float64{
		"§6TPS from last 1m, 5m, 15m: §a19.5, §a20.0, §a20.0":                                                                 20 - 0.5,
		"§6TPS from last 1m, 5m, 15m: §a*20.0, §a*20.0, §a*20.0":                                                              20,
		"§6TPS from last 5s, 1m, 5m, 15m: §c8.2, §a20.0, §a20.0, §a20.0":                                                      8.2,
		"Overall: 19.900 TPS (3.1 ms/tick)":                                                                                   19.9,
		"The game is running normallyTarget tick rate: 20.0 per second.Average time per tick: 3.5ms (Target: 50.0ms)":         20,
		"The game is running normally\nTarget tick rate: 20.0 per second.\nAverage time per tick: 100.0ms (Target: 50.0ms)\n": 10,
		"Unknown or incomplete command, see below for errortick query<--[HERE]":                                               0,
	} {
		if got := ParseTPSFromOutput(output); got != want {
			t.Errorf("%q: got %v, want %v", output, got, want)
		}
	}
}

func TestParseDescription(t *testing.T) {
	for raw, want := range map[string]string{
		`"A Minecraft Server"`:                                                "A Minecraft Server",
		`{"text":"","extra":["A Minecraft Server"]}`:                          "A Minecraft Server",
		`{"text":"a","extra":[{"text":"b","extra":["c",{"text":"d"}]}," e"]}`: "abcd e",
		`["x",{"text":"y"}]`:                                                  "xy",
	} {
		if got := parseDescription(json.RawMessage(raw)); got != want {
			t.Errorf("%s: got %q, want %q", raw, got, want)
		}
	}
}
