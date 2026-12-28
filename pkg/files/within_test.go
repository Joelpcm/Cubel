package files

import (
	"archive/tar"
	"archive/zip"
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"testing"
)

// tree makes a server folder next to a secret, with links that lead to it.
func tree(t *testing.T) (root, secret string) {
	t.Helper()
	base := t.TempDir()
	root, secret = filepath.Join(base, "server"), filepath.Join(base, "server-secret")
	for _, dir := range []string{filepath.Join(root, "config"), secret} {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	write := func(path, text string) {
		if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write(filepath.Join(secret, "key"), "secret")
	write(filepath.Join(root, "config", "a.txt"), "a")
	for name, target := range map[string]string{
		"out": secret, "outfile": filepath.Join(secret, "key"), "missing": filepath.Join(secret, "new"), "in": "config",
	} {
		if err := os.Symlink(target, filepath.Join(root, name)); err != nil {
			t.Fatal(err)
		}
	}
	return root, secret
}

func TestWithin(t *testing.T) {
	root, _ := tree(t)
	for _, path := range []string{"", ".", "config/a.txt", "new/deep/file", "in/a.txt", "/config"} {
		if _, err := Within(root, path); err != nil {
			t.Errorf("%q refused: %v", path, err)
		}
	}
	for _, path := range []string{"..", "../server-secret/key", "out", "out/key", "out/new/file", "outfile", "missing"} {
		if _, err := Within(root, path); !errors.Is(err, ErrOutside) {
			t.Errorf("%q allowed: %v", path, err)
		}
	}
}

func TestEntryWithin(t *testing.T) {
	root, _ := tree(t)
	for _, path := range []string{"out", "outfile", "missing", "config"} {
		if _, err := EntryWithin(root, path); err != nil {
			t.Errorf("%q refused: %v", path, err)
		}
	}
	for _, path := range []string{"out/key", "../server-secret"} {
		if _, err := EntryWithin(root, path); !errors.Is(err, ErrOutside) {
			t.Errorf("%q allowed: %v", path, err)
		}
	}
}

func TestZipAndCopyLeaveOutLinksToOutside(t *testing.T) {
	root, _ := tree(t)
	archive := filepath.Join(t.TempDir(), "a.zip")
	if _, err := CreateZipArchive([]string{"."}, root, archive, ZipOptions{}); err != nil {
		t.Fatal(err)
	}
	r, err := zip.OpenReader(archive)
	if err != nil {
		t.Fatal(err)
	}
	defer r.Close()
	for _, f := range r.File {
		if f.Name == "outfile" {
			t.Error("the archive has a file from outside")
		}
	}
	if _, err := CreateZipArchive([]string{"outfile"}, root, archive, ZipOptions{}); err == nil {
		t.Error("archived a link to outside")
	}
	copied := filepath.Join(t.TempDir(), "copy")
	if err := CopyDir(root, copied); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(filepath.Join(copied, "outfile")); !errors.Is(err, fs.ErrNotExist) {
		t.Error("the copy has a file from outside")
	}
	if _, err := os.Stat(filepath.Join(copied, "config", "a.txt")); err != nil {
		t.Error(err)
	}
}

func TestExtractIgnoresLinksAndSpecialModes(t *testing.T) {
	dir := t.TempDir()
	victim := filepath.Join(dir, "victim")
	if err := os.WriteFile(victim, []byte("safe"), 0o644); err != nil {
		t.Fatal(err)
	}
	archive := filepath.Join(dir, "a.tar")
	f, err := os.Create(archive)
	if err != nil {
		t.Fatal(err)
	}
	w := tar.NewWriter(f)
	for _, h := range []*tar.Header{
		{Name: "link", Typeflag: tar.TypeSymlink, Linkname: victim},
		{Name: "run.sh", Typeflag: tar.TypeReg, Mode: 0o4755, Size: 2},
	} {
		if err := w.WriteHeader(h); err != nil {
			t.Fatal(err)
		}
		if h.Size > 0 {
			if _, err := w.Write([]byte("hi")); err != nil {
				t.Fatal(err)
			}
		}
	}
	w.Close()
	f.Close()

	dest := filepath.Join(dir, "dest")
	if err := os.Mkdir(dest, 0o755); err != nil {
		t.Fatal(err)
	}
	// A link already there must not be written through
	if err := os.Symlink(victim, filepath.Join(dest, "run.sh")); err != nil {
		t.Fatal(err)
	}
	if _, err := ExtractArchive(context.Background(), archive, dest, nil); err != nil {
		t.Fatal(err)
	}
	if text, _ := os.ReadFile(victim); string(text) != "safe" {
		t.Errorf("wrote outside: %q", text)
	}
	if _, err := os.Lstat(filepath.Join(dest, "link")); !errors.Is(err, fs.ErrNotExist) {
		t.Error("extracted a link")
	}
	info, err := os.Lstat(filepath.Join(dest, "run.sh"))
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode() != 0o755 {
		t.Errorf("mode %v", info.Mode())
	}
}
