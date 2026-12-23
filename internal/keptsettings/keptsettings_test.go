package keptsettings

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func write(t *testing.T, dir, name, content string) {
	t.Helper()
	file := filepath.Join(dir, name)
	os.MkdirAll(filepath.Dir(file), 0755)
	if err := os.WriteFile(file, []byte(content), 0644); err != nil {
		t.Fatal(err)
	}
}

func TestEditsSurviveAnUpdate(t *testing.T) {
	dir := t.TempDir()
	original := "# Spawns\nrate = 1\nmobs = true\n"
	edited := "# Spawns\nrate = 5\nmobs = true\n"
	if err := RecordEdit(dir, "config/mod.toml", []byte(original), []byte(edited)); err != nil {
		t.Fatal(err)
	}
	if err := RecordEdit(dir, "/config/gone.json", []byte(`{"a":1}`), []byte(`{"a":2}`)); err != nil {
		t.Fatal(err)
	}
	// Not settings, nothing to remember
	RecordEdit(dir, "config/notes.txt", []byte("a"), []byte("b"))
	RecordEdit(dir, "server.properties", []byte("a=1"), []byte("a=2"))
	RecordEdit(dir, "config/broken.json", []byte("{"), []byte("{}"))

	kept, err := List(dir)
	if err != nil || len(kept) != 2 {
		t.Fatalf("List = %+v, %v", kept, err)
	}

	// The new version of the pack changes the other setting and adds one
	write(t, dir, "config/mod.toml", "# Spawns v2\nrate = 2\nmobs = false\nnew = 1\n")
	applied, problems, err := Apply(dir)
	if err != nil || applied != 1 || len(problems) != 1 || problems[0].File != "config/gone.json" {
		t.Fatalf("Apply = %d, %+v, %v", applied, problems, err)
	}
	data, _ := os.ReadFile(filepath.Join(dir, "config/mod.toml"))
	if want := "# Spawns v2\nrate = 5\nmobs = false\nnew = 1\n"; string(data) != want {
		t.Fatalf("got %q, want %q", data, want)
	}

	if err := Forget(dir, "config/mod.toml", "rate"); err != nil {
		t.Fatal(err)
	}
	if kept, _ := List(dir); len(kept) != 1 {
		t.Fatalf("after forgetting: %+v", kept)
	}
}

func TestPathsStayInsideTheServer(t *testing.T) {
	for _, file := range []string{"../x.json", "config/../../x.json", `..\x.json`, ".cubel/kept-settings.json", "/", "mods/a.jar"} {
		if clean, err := Clean(file); err == nil {
			t.Errorf("%q accepted as %q", file, clean)
		}
	}
	dir := t.TempDir()
	write(t, dir, ".cubel/kept-settings.json", `[{"file":"../../etc/x.json","key":"a","value":"1"},{"file":"config/ok.json","key":"a","value":"1"}]`)
	if kept, err := List(dir); err != nil || len(kept) != 1 || kept[0].File != "config/ok.json" {
		t.Fatalf("List = %+v, %v", kept, err)
	}
}

func TestFiles(t *testing.T) {
	dir := t.TempDir()
	for _, f := range []string{"config/a.toml", "config/sub/b.json5", "defaultconfigs/c.toml", "config/readme.txt", "world/level.dat", "world/data/x.json", "mods/m.json", "ops.json", ".fabric/z.json"} {
		write(t, dir, f, "")
	}
	got, err := Files(dir)
	slices.Sort(got)
	if err != nil || strings.Join(got, " ") != "config/a.toml config/sub/b.json5 defaultconfigs/c.toml" {
		t.Fatalf("Files = %v, %v", got, err)
	}
}
