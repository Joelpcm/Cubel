package files

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
)

// ErrOutside is returned for paths that lead out of the folder they belong to.
var ErrOutside = errors.New("path leads outside the server directory")

// Within joins a path from a user to root and checks that it stays inside, also
// after following symbolic links: servers run plugins that can create them, and
// the panel can read more of the machine than they can.
//
// The path may not exist yet. In that case its closest existing folder is checked.
func Within(root, path string) (string, error) {
	full := filepath.Join(root, path)
	if !inside(root, full) {
		return "", ErrOutside
	}
	realRoot, err := filepath.EvalSymlinks(root)
	if err != nil {
		return "", err
	}
	for current := full; ; current = filepath.Dir(current) {
		real, err := filepath.EvalSymlinks(current)
		if err == nil {
			if !inside(realRoot, real) {
				return "", ErrOutside
			}
			return full, nil
		}
		if !errors.Is(err, fs.ErrNotExist) {
			return "", err
		}
		// A link to something missing: writing to it would create its target
		if _, err := os.Lstat(current); err == nil {
			return "", ErrOutside
		}
		if current == root || current == filepath.Dir(current) {
			return "", err
		}
	}
}

// EntryWithin is like Within for operations on the entry itself, such as
// deleting or renaming it: a link is a valid entry wherever it points to.
func EntryWithin(root, path string) (string, error) {
	full := filepath.Join(root, path)
	if full == filepath.Clean(root) {
		return full, nil
	}
	if !inside(root, full) {
		return "", ErrOutside
	}
	rel, err := filepath.Rel(root, filepath.Dir(full))
	if err != nil {
		return "", err
	}
	if _, err := Within(root, rel); err != nil {
		return "", err
	}
	return full, nil
}

func inside(root, path string) bool {
	root = filepath.Clean(root)
	return path == root || strings.HasPrefix(path, strings.TrimSuffix(root, string(filepath.Separator))+string(filepath.Separator))
}
