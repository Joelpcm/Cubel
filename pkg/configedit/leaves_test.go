package configedit

import (
	"testing"
)

var leafFiles = map[string]struct {
	format  Format
	text    string
	changes [2]string // Replacement to make in the text
	want    []Entry
}{
	"toml": {FormatTOML, "# top\nname = \"a \\\"b\\\"\"\nlist = [1, 2]\n[rates.\"x.y\"]\nspeed = 1.5 # fast\non = true\n[[rules]]\nid = 1\n",
		[2]string{"1.5", "2.25"}, []Entry{{`rates."x.y".speed`, "2.25"}}},
	"json": {FormatJSON, "{\"a\": {\"b\": 1, \"c\": \"t\", \"n\": null}, \"list\": [\n 1,\n 2\n]}",
		[2]string{`"t"`, `"u v"`}, []Entry{{"a.c", `"u v"`}}},
	"json5":      {FormatJSON, "{ // note\n  a: { b: 0x10, 'c': 'it', },\n}", [2]string{"'it'", "'at'"}, []Entry{{"a.c", `"at"`}}},
	"snbt":       {FormatSNBT, "{\n\tdepth: 3b\n\tsize: 1.5d\n\tname: \"x\"\n}", [2]string{"3b", "4b"}, []Entry{{"depth", "4"}}},
	"yaml":       {FormatYAML, "a:\n  b: 1 # c\n  s: 'yes'\nl:\n  - 1\n", [2]string{"b: 1", "b: 2"}, []Entry{{"a.b", "2"}}},
	"cfg":        {FormatCFG, "general {\n    I:count=3\n    S:name=hey you\n    S:list <\n        a\n     >\n}\n", [2]string{"hey you", "bye"}, []Entry{{"general.name", `"bye"`}}},
	"properties": {FormatProperties, "a.b=1\npath=C\\:\\\\x\n", [2]string{"a.b=1", "a.b=2"}, []Entry{{"a.b", `"2"`}}},
}

func TestApplyingItsOwnLeavesChangesNothing(t *testing.T) {
	for name, f := range leafFiles {
		leaves, err := Leaves(f.format, []byte(f.text))
		if err != nil || len(leaves) == 0 {
			t.Errorf("%s: %v, %v", name, leaves, err)
			continue
		}
		for _, leaf := range leaves {
			if leaf.Key == "list" || leaf.Key == "path" {
				continue // Rewritten in another layout, checked below by value
			}
			res, err := Apply(f.format, []byte(f.text), []Entry{leaf})
			if err != nil || len(res.Errors) > 0 {
				t.Errorf("%s: %+v: %v %v", name, leaf, err, res)
				continue
			}
			again, _ := Changed(f.format, []byte(f.text), res.Data)
			if len(again) > 0 {
				t.Errorf("%s: applying %+v changed %+v", name, leaf, again)
			}
		}
		res, err := Apply(f.format, []byte(f.text), leaves)
		if err != nil || len(res.Errors) > 0 {
			t.Errorf("%s: all: %v %+v", name, err, res.Errors)
			continue
		}
		if again, _ := Changed(f.format, []byte(f.text), res.Data); len(again) > 0 {
			t.Errorf("%s: applying all changed %+v", name, again)
		}
	}
}

func TestChanged(t *testing.T) {
	for name, f := range leafFiles {
		updated := replaceOnce(f.text, f.changes[0], f.changes[1])
		got, err := Changed(f.format, []byte(f.text), []byte(updated))
		if err != nil || len(got) != len(f.want) || got[0] != f.want[0] {
			t.Errorf("%s: got %+v (%v), want %+v", name, got, err, f.want)
			continue
		}
		res, err := Apply(f.format, []byte(f.text), got)
		if err != nil {
			t.Fatal(err)
		}
		if left, _ := Changed(f.format, []byte(updated), res.Data); len(left) > 0 {
			t.Errorf("%s: still different: %+v", name, left)
		}
	}
}

func TestFormatKeyPath(t *testing.T) {
	for _, path := range [][]string{{"a", "b"}, {"a.b", "c"}, {`q"x`, `b\s`}, {"/pointer", "x"}, {" space ", "y"}, {"", "z"}} {
		key := FormatKeyPath(path)
		got, err := ParseKeyPath(key)
		if err != nil || len(got) != len(path) || got[0] != path[0] || got[1] != path[1] {
			t.Errorf("%q -> %s -> %q (%v)", path, key, got, err)
		}
	}
}

func replaceOnce(s, old, new string) string {
	for i := 0; i+len(old) <= len(s); i++ {
		if s[i:i+len(old)] == old {
			return s[:i] + new + s[i+len(old):]
		}
	}
	return s
}
