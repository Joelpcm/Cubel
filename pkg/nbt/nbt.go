// Package nbt reads the binary format in which Minecraft saves its data.
package nbt

import (
	"bufio"
	"compress/gzip"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
)

// Compound is a set of named values: int64 for whole numbers, float64 for
// decimals, string, []byte, []int64, []any and Compound.
type Compound map[string]any

const (
	maxDepth = 512
	maxBytes = 64 << 20
)

// ReadFile reads a compressed file such as level.dat or a player's data.
func ReadFile(path string) (Compound, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	zr, err := gzip.NewReader(bufio.NewReader(f))
	if err != nil {
		return nil, err
	}
	defer zr.Close()
	return Read(zr)
}

// Read reads an uncompressed root compound.
func Read(r io.Reader) (Compound, error) {
	d := &decoder{r: bufio.NewReader(io.LimitReader(r, maxBytes))}
	id, err := d.r.ReadByte()
	if err != nil {
		return nil, err
	}
	if id != 10 {
		return nil, errors.New("not an NBT file")
	}
	if _, err := d.text(); err != nil {
		return nil, err
	}
	value, err := d.value(id, 0)
	if err != nil {
		return nil, err
	}
	return value.(Compound), nil
}

// Compound returns a nested compound, or nil.
func (c Compound) Compound(name string) Compound {
	v, _ := c[name].(Compound)
	return v
}

// String returns a text value, or an empty one.
func (c Compound) String(name string) string {
	v, _ := c[name].(string)
	return v
}

// Number returns a numeric value of any type.
func (c Compound) Number(name string) (float64, bool) {
	return Number(c[name])
}

// Number converts any numeric value.
func Number(v any) (float64, bool) {
	switch n := v.(type) {
	case int64:
		return float64(n), true
	case float64:
		return n, true
	}
	return 0, false
}

type decoder struct {
	r *bufio.Reader
}

func (d *decoder) read(n int) ([]byte, error) {
	b := make([]byte, n)
	_, err := io.ReadFull(d.r, b)
	return b, err
}

func (d *decoder) text() (string, error) {
	size, err := d.read(2)
	if err != nil {
		return "", err
	}
	b, err := d.read(int(binary.BigEndian.Uint16(size)))
	return string(b), err
}

func (d *decoder) length() (int, error) {
	b, err := d.read(4)
	if err != nil {
		return 0, err
	}
	n := int32(binary.BigEndian.Uint32(b))
	if n < 0 || n > maxBytes {
		return 0, errors.New("invalid length")
	}
	return int(n), nil
}

func (d *decoder) value(id byte, depth int) (any, error) {
	if depth > maxDepth {
		return nil, errors.New("nested too deeply")
	}
	switch id {
	case 1, 2, 3, 4, 5, 6:
		b, err := d.read([]int{0, 1, 2, 4, 8, 4, 8}[id])
		if err != nil {
			return nil, err
		}
		switch id {
		case 1:
			return int64(int8(b[0])), nil
		case 2:
			return int64(int16(binary.BigEndian.Uint16(b))), nil
		case 3:
			return int64(int32(binary.BigEndian.Uint32(b))), nil
		case 4:
			return int64(binary.BigEndian.Uint64(b)), nil
		case 5:
			return float64(math.Float32frombits(binary.BigEndian.Uint32(b))), nil
		default:
			return math.Float64frombits(binary.BigEndian.Uint64(b)), nil
		}
	case 7:
		n, err := d.length()
		if err != nil {
			return nil, err
		}
		return io.ReadAll(io.LimitReader(d.r, int64(n)))
	case 8:
		return d.text()
	case 9:
		item, err := d.r.ReadByte()
		if err != nil {
			return nil, err
		}
		return d.list(item, depth)
	case 10:
		c := Compound{}
		for {
			id, err := d.r.ReadByte()
			if err != nil {
				return nil, err
			}
			if id == 0 {
				return c, nil
			}
			name, err := d.text()
			if err != nil {
				return nil, err
			}
			if c[name], err = d.value(id, depth+1); err != nil {
				return nil, err
			}
		}
	case 11, 12:
		n, err := d.length()
		if err != nil {
			return nil, err
		}
		var values []int64
		for range n {
			v, err := d.value(id-8, depth)
			if err != nil {
				return nil, err
			}
			values = append(values, v.(int64))
		}
		return values, nil
	}
	return nil, fmt.Errorf("unknown value type %d", id)
}

func (d *decoder) list(item byte, depth int) (any, error) {
	n, err := d.length()
	if err != nil {
		return nil, err
	}
	var values []any
	if item == 0 {
		return values, nil
	}
	for range n {
		v, err := d.value(item, depth+1)
		if err != nil {
			return nil, err
		}
		values = append(values, v)
	}
	return values, nil
}
