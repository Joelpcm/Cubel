package configedit

import (
	"bytes"
	"encoding/json"
	"fmt"
	"strconv"
	"strings"

	"gopkg.in/yaml.v3"
)

// Leaves lists the values of a file. Keys and values are in the form that Apply
// takes, so applying a leaf to its own file changes nothing. Text values are
// quoted. Values that Apply cannot set are left out.
func Leaves(format Format, data []byte) ([]Entry, error) {
	if err := CheckText(data); err != nil {
		return nil, fmt.Errorf("%w: %v", ErrParse, err)
	}
	_, body := splitBOM(data)
	s := string(body)

	var leaves []Entry
	add := func(path []string, value string) {
		if value != "" && !strings.ContainsAny(value, "\r\n") {
			leaves = append(leaves, Entry{Key: FormatKeyPath(path), Value: value})
		}
	}

	switch format {
	case FormatProperties:
		lines, err := scanProperties(s)
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		for _, l := range lines {
			if strings.TrimSpace(l.key) == l.key && l.key != "" {
				leaves = append(leaves, Entry{Key: l.key, Value: strconv.Quote(unescapePropertyValue(s[l.valueStart:l.end]))})
			}
		}

	case FormatTOML:
		if err := (tomlEditor{}).check(body); err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		doc, err := scanTOML(s)
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		for _, kv := range doc.kvs {
			if kv.table >= 0 && doc.tables[kv.table].array {
				continue
			}
			lit := strings.TrimSpace(s[kv.valueStart:kv.valueEnd])
			if tomlKind(lit) == kindString {
				text, ok := tomlText(lit)
				if !ok {
					continue
				}
				lit = strconv.Quote(text)
			}
			add(kv.path, lit)
		}

	case FormatJSON, FormatSNBT:
		d := jsonDialect
		if format == FormatSNBT {
			d = snbtDialect
		}
		root, err := parseTree(d, s)
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		treeLeaves(treeEditor{d: d}, s, root, nil, add)

	case FormatYAML:
		docs, err := decodeYAML(body)
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		if len(docs) > 0 && len(docs[0].Content) > 0 {
			yamlLeaves(docs[0].Content[0], nil, add)
		}

	case FormatCFG:
		doc, err := scanCFG(s)
		if err != nil {
			return nil, fmt.Errorf("%w: %v", ErrParse, err)
		}
		for _, e := range doc.entries {
			if e.list {
				continue
			}
			value := strings.TrimSpace(strings.TrimRight(doc.lines[e.line], "\r")[e.valueFrom:])
			if cfgKind(e.typ) == kindString {
				value = strconv.Quote(value)
			}
			add(e.path, value)
		}

	default:
		return nil, fmt.Errorf("unsupported config format")
	}
	return leaves, nil
}

// Changed returns the values of updated that current does not have.
func Changed(format Format, current, updated []byte) ([]Entry, error) {
	before, err := Leaves(format, current)
	if err != nil {
		return nil, err
	}
	after, err := Leaves(format, updated)
	if err != nil {
		return nil, err
	}
	previous := make(map[string]string, len(before))
	for _, e := range before {
		previous[e.Key] = e.Value
	}
	var changed []Entry
	for _, e := range after {
		if old, ok := previous[e.Key]; !ok || old != e.Value {
			changed = append(changed, e)
		}
	}
	return changed, nil
}

// FormatKeyPath joins segments into a key that ParseKeyPath splits back.
func FormatKeyPath(path []string) string {
	parts := make([]string, len(path))
	for i, segment := range path {
		if segment == "" || strings.ContainsAny(segment, `."\`) || strings.TrimSpace(segment) != segment ||
			(i == 0 && segment[0] == '/') {
			segment = `"` + strings.NewReplacer(`\`, `\\`, `"`, `\"`).Replace(segment) + `"`
		}
		parts[i] = segment
	}
	return strings.Join(parts, ".")
}

func child(path []string, segment string) []string {
	return append(append(make([]string, 0, len(path)+1), path...), segment)
}

func treeLeaves(e treeEditor, s string, n *node, path []string, add func([]string, string)) {
	lit := s[n.start:n.end]
	switch n.kind {
	case nodeObject:
		for _, m := range n.members {
			treeLeaves(e, s, m.value, child(path, m.key), add)
		}
	case nodeArray:
		if len(path) == 0 {
			return
		}
		if strings.ContainsAny(lit, "\r\n") {
			var compact bytes.Buffer
			if e.d.snbt || json.Compact(&compact, []byte(lit)) != nil {
				return
			}
			lit = compact.String()
		}
		add(path, lit)
	default:
		if len(path) == 0 {
			return
		}
		switch kind := e.scalarKind(lit); {
		case kind == kindNone: // null
			return
		case kind == kindString && (lit[0] == '"' || lit[0] == '\''):
			p := &treeParser{d: e.d, s: lit}
			text, err := p.str()
			if err != nil {
				return
			}
			lit = strconv.Quote(text)
		case kind == kindString: // SNBT bare word
			lit = strconv.Quote(lit)
		case e.d.snbt && kind == kindInt:
			lit = strings.TrimRight(lit, "bBsSlL")
		case e.d.snbt && kind == kindFloat:
			lit = strings.TrimRight(lit, "fFdD")
		}
		add(path, lit)
	}
}

func yamlLeaves(n *yaml.Node, path []string, add func([]string, string)) {
	switch n.Kind {
	case yaml.MappingNode:
		for i := 0; i+1 < len(n.Content); i += 2 {
			if key := n.Content[i]; key.Kind == yaml.ScalarNode && key.ShortTag() != "!!merge" {
				yamlLeaves(n.Content[i+1], child(path, key.Value), add)
			}
		}
	case yaml.ScalarNode:
		if len(path) == 0 {
			return
		}
		switch yamlKind(n) {
		case kindNone:
		case kindString:
			add(path, strconv.Quote(n.Value))
		default:
			add(path, n.Value)
		}
	}
}

func tomlText(lit string) (string, bool) {
	if strings.HasPrefix(lit, `"""`) || strings.HasPrefix(lit, `'''`) || len(lit) < 2 {
		return "", false
	}
	if lit[0] == '\'' {
		return lit[1 : len(lit)-1], true
	}
	text, err := strconv.Unquote(strings.ReplaceAll(lit, `\e`, `\x1b`))
	return text, err == nil
}

func unescapePropertyValue(v string) string {
	if !strings.Contains(v, `\`) {
		return v
	}
	var b strings.Builder
	for i := 0; i < len(v); i++ {
		c := v[i]
		if c != '\\' || i+1 == len(v) {
			b.WriteByte(c)
			continue
		}
		i++
		switch {
		case v[i] == 'u' && i+4 < len(v):
			if r, err := strconv.ParseUint(v[i+1:i+5], 16, 16); err == nil {
				b.WriteRune(rune(r))
				i += 4
				continue
			}
			b.WriteByte(v[i])
		case v[i] == '\r' || v[i] == '\n':
			// Continuation: the indentation of the next line is not part of the value
			for i+1 < len(v) && strings.IndexByte(" \t\f\r\n", v[i+1]) >= 0 {
				i++
			}
		default:
			b.WriteByte(unescapePropertyChar(v[i]))
		}
	}
	return b.String()
}
