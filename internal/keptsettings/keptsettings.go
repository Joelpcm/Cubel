// Package keptsettings remembers the values that a server's owner has changed
// in the settings of its mods, to put them back after the modpack replaces them.
package keptsettings

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"sync"

	"github.com/Joelpcm/cubel/pkg/configedit"
	"github.com/Joelpcm/cubel/pkg/files"
)

const (
	// Kept with the files it describes, so backups include it
	storePath = ".cubel/kept-settings.json"

	maxFileSize = 2 << 20
	maxKept     = 2000
	maxFiles    = 10000
)

// ErrUnsupported is returned for files whose format is not understood.
var ErrUnsupported = errors.New("this type of file is not supported")

// Setting is one value to keep.
type Setting struct {
	File  string `json:"file"` // Relative to the server directory, with slashes
	Key   string `json:"key"`
	Value string `json:"value"` // Text is quoted
}

// Problem is a setting that could not be put back.
type Problem struct {
	Setting
	Reason string
}

// Changes to the list of a server read it and write it again
var mu sync.Mutex

// Clean validates the path of a settings file and normalizes it.
func Clean(file string) (string, error) {
	clean := path.Clean(strings.TrimLeft(strings.ReplaceAll(file, `\`, "/"), "/"))
	if !filepath.IsLocal(filepath.FromSlash(clean)) || clean == "." {
		return "", errors.New("invalid path")
	}
	// The panel already owns the main settings of the server
	if clean == "server.properties" || strings.HasPrefix(clean, ".") ||
		configedit.DetectFormat(clean) == configedit.FormatUnknown {
		return "", ErrUnsupported
	}
	return clean, nil
}

// List returns the settings kept for a server.
func List(dataPath string) ([]Setting, error) {
	data, err := os.ReadFile(filepath.Join(dataPath, storePath))
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var settings []Setting
	if err := json.Unmarshal(data, &settings); err != nil {
		return nil, fmt.Errorf("the list of kept settings is damaged: %w", err)
	}
	// The file is within reach of whoever edits the server: check it again
	return slices.DeleteFunc(settings, func(s Setting) bool {
		clean, err := Clean(s.File)
		return err != nil || clean != s.File || s.Key == ""
	}), nil
}

func save(dataPath string, settings []Setting) error {
	slices.SortFunc(settings, func(a, b Setting) int {
		if c := strings.Compare(a.File, b.File); c != 0 {
			return c
		}
		return strings.Compare(a.Key, b.Key)
	})
	data, err := json.MarshalIndent(settings, "", "  ")
	if err != nil {
		return err
	}
	file := filepath.Join(dataPath, storePath)
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		return err
	}
	partial := file + ".partial"
	if err := os.WriteFile(partial, data, 0644); err != nil {
		return err
	}
	return os.Rename(partial, file)
}

// Keep adds settings to the list, replacing the values of those already in it.
func Keep(dataPath string, added []Setting) error {
	if len(added) == 0 {
		return nil
	}
	mu.Lock()
	defer mu.Unlock()

	settings, err := List(dataPath)
	if err != nil {
		return err
	}
	for _, s := range added {
		file, err := Clean(s.File)
		if err != nil {
			return err
		}
		s.File = file
		if err := configedit.ValidateKey(configedit.DetectFormat(file), s.Key); err != nil {
			return err
		}
		if strings.ContainsAny(s.Value, "\r\n") {
			return errors.New("the value must be a single line")
		}
		i := slices.IndexFunc(settings, func(k Setting) bool { return k.File == s.File && k.Key == s.Key })
		if i >= 0 {
			settings[i].Value = s.Value
		} else {
			settings = append(settings, s)
		}
	}
	if len(settings) > maxKept {
		return fmt.Errorf("a server can keep up to %d settings", maxKept)
	}
	return save(dataPath, settings)
}

// Forget removes a setting from the list. The file keeps its current value.
func Forget(dataPath, file, key string) error {
	mu.Lock()
	defer mu.Unlock()

	settings, err := List(dataPath)
	if err != nil {
		return err
	}
	return save(dataPath, slices.DeleteFunc(settings, func(s Setting) bool { return s.File == file && s.Key == key }))
}

// RecordEdit keeps the values that differ between two versions of a file.
// Files that are not settings, or cannot be read, are ignored.
func RecordEdit(dataPath, file string, before, after []byte) error {
	clean, err := Clean(file)
	if err != nil || len(before) > maxFileSize || len(after) > maxFileSize {
		return nil
	}
	changed, err := configedit.Changed(configedit.DetectFormat(clean), before, after)
	if err != nil {
		return nil
	}
	settings := make([]Setting, 0, len(changed))
	for _, e := range changed {
		settings = append(settings, Setting{File: clean, Key: e.Key, Value: e.Value})
	}
	return Keep(dataPath, settings)
}

// Apply puts the kept settings back into the files. Returns how many hold
// their value now, and the ones that no longer fit.
func Apply(dataPath string) (int, []Problem, error) {
	settings, err := List(dataPath)
	if err != nil {
		return 0, nil, err
	}
	byFile := make(map[string][]Setting)
	var order []string
	for _, s := range settings {
		if byFile[s.File] == nil {
			order = append(order, s.File)
		}
		byFile[s.File] = append(byFile[s.File], s)
	}

	applied := 0
	var problems []Problem
	for _, file := range order {
		kept := byFile[file]
		fail := func(reason string) {
			for _, s := range kept {
				problems = append(problems, Problem{Setting: s, Reason: reason})
			}
		}
		data, err := read(dataPath, file)
		if errors.Is(err, fs.ErrNotExist) {
			fail("the file no longer exists")
			continue
		}
		if err != nil {
			fail(err.Error())
			continue
		}
		entries := make([]configedit.Entry, len(kept))
		for i, s := range kept {
			entries[i] = configedit.Entry{Key: s.Key, Value: s.Value}
		}
		result, err := configedit.Apply(configedit.DetectFormat(file), data, entries)
		if err != nil {
			fail(err.Error())
			continue
		}
		for _, e := range result.Errors {
			i := slices.IndexFunc(kept, func(s Setting) bool { return s.Key == e.Key })
			problems = append(problems, Problem{Setting: kept[i], Reason: e.Err.Error()})
		}
		if result.Changed {
			if err := os.WriteFile(filepath.Join(dataPath, filepath.FromSlash(file)), result.Data, 0644); err != nil {
				fail(err.Error())
				continue
			}
		}
		applied += result.Applied
	}
	return applied, problems, nil
}

func read(dataPath, file string) ([]byte, error) {
	full, err := files.Within(dataPath, filepath.FromSlash(file))
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(full)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, errors.New("it is not a regular file")
	}
	if info.Size() > maxFileSize {
		return nil, errors.New("the file is too big")
	}
	return os.ReadFile(full)
}

// Values lists the settings in a file with their current values.
func Values(dataPath, file string) ([]Setting, error) {
	clean, err := Clean(file)
	if err != nil {
		return nil, err
	}
	data, err := read(dataPath, clean)
	if err != nil {
		return nil, err
	}
	leaves, err := configedit.Leaves(configedit.DetectFormat(clean), data)
	if err != nil {
		return nil, err
	}
	settings := make([]Setting, len(leaves))
	for i, e := range leaves {
		settings[i] = Setting{File: clean, Key: e.Key, Value: e.Value}
	}
	return settings, nil
}

// Folders that hold things other than settings
var skipped = map[string]bool{
	"mods": true, "logs": true, "libraries": true, "versions": true, "crash-reports": true,
	"resourcepacks": true, "shaderpacks": true, "cache": true, "modernfix": true, "bundler": true,
}

// Files lists the settings files of a server.
func Files(dataPath string) ([]string, error) {
	var found []string
	err := filepath.WalkDir(dataPath, func(full string, d fs.DirEntry, err error) error {
		if err != nil {
			if d != nil && d.IsDir() {
				return fs.SkipDir
			}
			return nil
		}
		rel, _ := filepath.Rel(dataPath, full)
		if d.IsDir() {
			if rel == "." {
				return nil
			}
			if strings.HasPrefix(d.Name(), ".") || skipped[rel] {
				return fs.SkipDir
			}
			if _, err := os.Stat(filepath.Join(full, "level.dat")); err == nil {
				return fs.SkipDir
			}
			return nil
		}
		if clean, err := Clean(filepath.ToSlash(rel)); err == nil && d.Type().IsRegular() && strings.Contains(clean, "/") {
			found = append(found, clean)
		}
		if len(found) >= maxFiles {
			return fs.SkipAll
		}
		return nil
	})
	return found, err
}
