package nbt

import (
	"bytes"
	"testing"
)

func TestRead(t *testing.T) {
	data := []byte{10, 0, 0,
		5, 0, 6, 'H', 'e', 'a', 'l', 't', 'h', 0x41, 0x98, 0, 0, // 19.0f
		9, 0, 3, 'P', 'o', 's', 6, 0, 0, 0, 1, 0x40, 0x24, 0, 0, 0, 0, 0, 0, // [10.0]
		10, 0, 1, 'v', 8, 0, 4, 'N', 'a', 'm', 'e', 0, 6, '1', '.', '2', '0', '.', '1', 0,
		11, 0, 1, 'i', 0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff,
		0}
	c, err := Read(bytes.NewReader(data))
	if err != nil {
		t.Fatal(err)
	}
	if h, ok := c.Number("Health"); !ok || h != 19 {
		t.Errorf("Health = %v", h)
	}
	if pos := c["Pos"].([]any); pos[0].(float64) != 10 {
		t.Errorf("Pos = %v", pos)
	}
	if got := c.Compound("v").String("Name"); got != "1.20.1" {
		t.Errorf("Name = %q", got)
	}
	if got := c["i"].([]int64); got[0] != -1 {
		t.Errorf("i = %v", got)
	}
	for i := range data {
		if _, err := Read(bytes.NewReader(data[:i])); err == nil {
			t.Errorf("cut at %d: no error", i)
		}
	}
}
