package backup

import (
	"archive/zip"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"

	"github.com/Joelpcm/cubel/pkg/files"
)

const (
	// Working directory of a restore, inside the server directory so that
	// moving files in and out of it never crosses file systems
	stagingDirName = ".cubel-restore"
	stagedDirName  = "new"
	replacedDir    = "old"
	journalName    = "journal.json"
)

// Top-level entries that full backups skip and full restores leave alone
var fullBackupExcluded = map[string]bool{
	"logs":          true,
	"crash-reports": true,
	stagingDirName:  true,
}

// journal lists what a restore replaces, to undo it if it is interrupted
type journal struct {
	Items []journalItem `json:"items"`
}

type journalItem struct {
	Path    string `json:"path"`
	Existed bool   `json:"existed"`
}

// fullBackupPaths lists the top-level entries of a server worth backing up.
func fullBackupPaths(dataPath string) ([]string, error) {
	entries, err := os.ReadDir(dataPath)
	if err != nil {
		return nil, fmt.Errorf("failed to read server directory: %w", err)
	}
	var paths []string
	for _, entry := range entries {
		if !fullBackupExcluded[entry.Name()] {
			paths = append(paths, entry.Name())
		}
	}
	if len(paths) == 0 {
		return nil, errors.New("the server directory is empty")
	}
	return paths, nil
}

// archivePath validates the name of an archive entry and cleans it.
func archivePath(name string) (string, error) {
	// Archives made on Windows by older versions used backslashes
	clean := path.Clean(strings.ReplaceAll(name, `\`, "/"))
	if !filepath.IsLocal(filepath.FromSlash(clean)) || clean == "." {
		return "", fmt.Errorf("invalid path in backup: %q", name)
	}
	if clean == stagingDirName || strings.HasPrefix(clean, stagingDirName+"/") {
		return "", fmt.Errorf("invalid path in backup: %q", name)
	}
	return clean, nil
}

// archiveRoots returns the paths that were chosen when the archive was made:
// entries whose parent folder is not itself in the archive. Restoring replaces
// exactly those, so a backup of config/foo leaves the rest of config alone.
func archiveRoots(entries []*zip.File) ([]string, error) {
	dirs := make(map[string]bool)
	var names []string
	for _, f := range entries {
		name, err := archivePath(f.Name)
		if err != nil {
			return nil, err
		}
		if strings.HasSuffix(f.Name, "/") {
			dirs[name] = true
		}
		names = append(names, name)
	}

	seen := make(map[string]bool)
	var roots []string
	for _, name := range names {
		nested := false
		for parent := path.Dir(name); parent != "."; parent = path.Dir(parent) {
			if dirs[parent] {
				nested = true
				break
			}
		}
		if !nested && !seen[name] {
			seen[name] = true
			roots = append(roots, name)
		}
	}
	sort.Strings(roots)
	return roots, nil
}

func backupRoots(archive string) ([]string, error) {
	zr, err := zip.OpenReader(archive)
	if err != nil {
		return nil, fmt.Errorf("the backup cannot be read: %w", err)
	}
	defer zr.Close()
	return archiveRoots(zr.File)
}

// restoreArchive replaces the contents of dataPath with those of the archive.
// Everything is extracted and verified first; the server files are only
// touched once that has worked, and put back if anything fails.
func restoreArchive(archive, dataPath string, full bool) (int, error) {
	zr, err := zip.OpenReader(archive)
	if err != nil {
		return 0, fmt.Errorf("the backup cannot be read: %w", err)
	}
	defer zr.Close()

	roots, err := archiveRoots(zr.File)
	if err != nil {
		return 0, err
	}
	if len(roots) == 0 {
		return 0, errors.New("the backup is empty")
	}

	var size uint64
	for _, f := range zr.File {
		size += f.UncompressedSize64
	}
	if err := checkFreeSpace(dataPath, int64(size)); err != nil {
		return 0, err
	}

	if err := RecoverInterrupted(dataPath); err != nil {
		return 0, err
	}
	staging := filepath.Join(dataPath, stagingDirName)
	if err := os.MkdirAll(filepath.Join(staging, replacedDir), 0755); err != nil {
		return 0, fmt.Errorf("failed to prepare the restore: %w", err)
	}

	count, err := extractAll(zr.File, filepath.Join(staging, stagedDirName))
	if err == nil {
		err = files.CopyOwner(dataPath, filepath.Join(staging, stagedDirName))
	}
	if err != nil {
		os.RemoveAll(staging)
		return 0, err
	}

	if err := swap(dataPath, roots, full); err != nil {
		if undoErr := RecoverInterrupted(dataPath); undoErr != nil {
			return 0, fmt.Errorf("%w; the previous files could not be put back either and are in %s: %v", err, stagingDirName, undoErr)
		}
		return 0, fmt.Errorf("%w; nothing was changed", err)
	}
	return count, nil
}

func extractAll(entries []*zip.File, dest string) (int, error) {
	count := 0
	for _, f := range entries {
		name, err := archivePath(f.Name)
		if err != nil {
			return count, err
		}
		target := filepath.Join(dest, filepath.FromSlash(name))
		if strings.HasSuffix(f.Name, "/") {
			if err := os.MkdirAll(target, 0755); err != nil {
				return count, err
			}
			continue
		}
		if !f.Mode().IsRegular() {
			continue
		}
		if err := extractFile(f, target); err != nil {
			return count, fmt.Errorf("failed to extract %s: %w", name, err)
		}
		count++
	}
	return count, nil
}

func extractFile(f *zip.File, target string) error {
	if err := os.MkdirAll(filepath.Dir(target), 0755); err != nil {
		return err
	}
	perm := f.Mode().Perm()
	if perm == 0 {
		perm = 0644
	}
	out, err := os.OpenFile(target, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, perm|0600)
	if err != nil {
		return err
	}
	defer out.Close()

	rc, err := f.Open()
	if err != nil {
		return err
	}
	defer rc.Close()

	// Reading to the end also checks the CRC of the file
	if _, err := io.Copy(out, rc); err != nil {
		return err
	}
	if err := out.Close(); err != nil {
		return err
	}
	if !f.Modified.IsZero() {
		os.Chtimes(target, f.Modified, f.Modified)
	}
	return nil
}

// swap moves the current files away and the extracted ones in.
func swap(dataPath string, roots []string, full bool) error {
	staging := filepath.Join(dataPath, stagingDirName)

	targets := roots
	if full {
		// Also remove what did not exist when the backup was made
		current, err := os.ReadDir(dataPath)
		if err != nil {
			return err
		}
		inBackup := make(map[string]bool, len(roots))
		for _, root := range roots {
			inBackup[root] = true
		}
		for _, entry := range current {
			if !inBackup[entry.Name()] && !fullBackupExcluded[entry.Name()] {
				targets = append(targets, entry.Name())
			}
		}
	}

	var j journal
	for _, target := range targets {
		_, err := os.Lstat(filepath.Join(dataPath, filepath.FromSlash(target)))
		if err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
		j.Items = append(j.Items, journalItem{Path: target, Existed: err == nil})
	}
	data, err := json.Marshal(j)
	if err != nil {
		return err
	}
	if err := os.WriteFile(filepath.Join(staging, journalName), data, 0600); err != nil {
		return err
	}

	for _, item := range j.Items {
		current := filepath.Join(dataPath, filepath.FromSlash(item.Path))
		if item.Existed {
			if err := moveTo(current, filepath.Join(staging, replacedDir, filepath.FromSlash(item.Path))); err != nil {
				return fmt.Errorf("failed to move %s: %w", item.Path, err)
			}
		}
		extracted := filepath.Join(staging, stagedDirName, filepath.FromSlash(item.Path))
		if _, err := os.Lstat(extracted); err == nil {
			if err := moveTo(extracted, current); err != nil {
				return fmt.Errorf("failed to restore %s: %w", item.Path, err)
			}
		}
	}

	// Without the journal the restore counts as finished
	if err := os.Remove(filepath.Join(staging, journalName)); err != nil {
		return err
	}
	os.RemoveAll(staging)
	return nil
}

func moveTo(from, to string) error {
	if err := os.MkdirAll(filepath.Dir(to), 0755); err != nil {
		return err
	}
	return os.Rename(from, to)
}

// RecoverInterrupted undoes a restore that did not finish, for example because
// Cubel was killed halfway. It does nothing when there is none.
func RecoverInterrupted(dataPath string) error {
	staging := filepath.Join(dataPath, stagingDirName)
	data, err := os.ReadFile(filepath.Join(staging, journalName))
	if errors.Is(err, fs.ErrNotExist) {
		return os.RemoveAll(staging)
	}
	if err != nil {
		return err
	}
	var j journal
	if err := json.Unmarshal(data, &j); err != nil {
		// The journal was cut short: no file had been moved yet
		return os.RemoveAll(staging)
	}

	for _, item := range j.Items {
		current := filepath.Join(dataPath, filepath.FromSlash(item.Path))
		if !item.Existed {
			if err := os.RemoveAll(current); err != nil {
				return err
			}
			continue
		}
		previous := filepath.Join(staging, replacedDir, filepath.FromSlash(item.Path))
		if _, err := os.Lstat(previous); err != nil {
			continue // Never moved
		}
		if err := os.RemoveAll(current); err != nil {
			return err
		}
		if err := moveTo(previous, current); err != nil {
			return err
		}
	}
	return os.RemoveAll(staging)
}

func checkFreeSpace(dir string, needed int64) error {
	free, err := files.GetFreeSpace(dir)
	if err != nil {
		return nil // Unknown: writing will fail cleanly if it does not fit
	}
	const margin = 64 << 20
	if free < needed+margin {
		return fmt.Errorf("not enough disk space: %s needed, %s free", formatBytes(needed), formatBytes(free))
	}
	return nil
}
