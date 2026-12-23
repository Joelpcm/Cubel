package backup

import (
	"archive/zip"
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/Joelpcm/cubel/internal/config"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/pkg/logger"
)

func write(t *testing.T, dir string, contents map[string]string) {
	t.Helper()
	for name, content := range contents {
		path := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(path), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0644); err != nil {
			t.Fatal(err)
		}
	}
}

func read(t *testing.T, dir string) map[string]string {
	t.Helper()
	result := map[string]string{}
	err := filepath.WalkDir(dir, func(path string, d os.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		data, err := os.ReadFile(path)
		rel, _ := filepath.Rel(dir, path)
		result[rel] = string(data)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return result
}

func equal(t *testing.T, got, want map[string]string) {
	t.Helper()
	for name, content := range want {
		if got[name] != content {
			t.Errorf("%s = %q, want %q", name, got[name], content)
		}
	}
	for name := range got {
		if _, ok := want[name]; !ok {
			t.Errorf("unexpected file %s", name)
		}
	}
}

func setup(t *testing.T) (*Manager, *storage.Server, *storage.Store) {
	t.Helper()
	root := t.TempDir()
	store, err := storage.NewSQLiteStore(&config.Config{Database: config.DatabaseConfig{Path: filepath.Join(root, "test.db"), AutoMigrate: true}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { store.Close() })
	server := &storage.Server{
		ID: "id", Name: "test", ModLoader: storage.ModLoaderModrinth, MCVersion: "1.20.1",
		Status: storage.StatusStopped, DataPath: filepath.Join(root, "servers", "test_id"),
	}
	if err := store.CreateServer(context.Background(), server); err != nil {
		t.Fatal(err)
	}
	return NewManager(filepath.Join(root, "backups"), store, nil, logger.New()), server, store
}

func TestFullRestoreBringsBackExactlyTheOldServer(t *testing.T) {
	m, server, store := setup(t)
	ctx := context.Background()
	serverConfig, err := store.GetServerConfig(ctx, server.ID)
	if err != nil {
		t.Fatal(err)
	}
	pack, version := "PROJECT1", "VERSION1"
	serverConfig.ModrinthModpack, serverConfig.ModrinthVersion = &pack, &version
	if err := store.SaveServerConfig(ctx, serverConfig); err != nil {
		t.Fatal(err)
	}

	before := map[string]string{"world/level.dat": "old", "mods/a-1.jar": "a1", "config/x.toml": "x", "server.properties": "p"}
	write(t, server.DataPath, before)
	write(t, server.DataPath, map[string]string{"logs/latest.log": "first"})

	result, err := m.Create(ctx, server, Options{Scope: ScopeFull, Compress: true, Reason: ReasonBeforeUpdate, ModpackVersion: "1.0"})
	if err != nil {
		t.Fatal(err)
	}

	// The update replaces a mod, adds files and changes the settings
	os.Remove(filepath.Join(server.DataPath, "mods/a-1.jar"))
	write(t, server.DataPath, map[string]string{
		"mods/a-2.jar": "a2", "world/level.dat": "new", "newdir/file": "n", "logs/latest.log": "second",
	})
	newVersion := "VERSION2"
	serverConfig.ModrinthVersion = &newVersion
	server.MCVersion = "1.21.1"

	list, err := m.List(server)
	if err != nil || len(list) != 1 {
		t.Fatalf("List = %v, %v", list, err)
	}
	info := list[0]
	if info.Name != result.Name || info.Scope != ScopeFull || info.ModpackVersion != "1.0" || info.Server.MCVersion != "1.20.1" {
		t.Fatalf("unexpected backup: %+v", info)
	}
	if _, err := m.Restore(server, &info); err != nil {
		t.Fatal(err)
	}
	info.Server.Apply(server, serverConfig)

	want := map[string]string{"logs/latest.log": "second"}
	for k, v := range before {
		want[k] = v
	}
	equal(t, read(t, server.DataPath), want)
	if server.MCVersion != "1.20.1" || *serverConfig.ModrinthVersion != "VERSION1" {
		t.Fatalf("settings not restored: %s %s", server.MCVersion, *serverConfig.ModrinthVersion)
	}
}

func TestWorldRestoreLeavesTheRestAlone(t *testing.T) {
	m, server, _ := setup(t)
	write(t, server.DataPath, map[string]string{"world/level.dat": "old", "world/region/r.mca": "r", "mods/a.jar": "a"})
	result, err := m.Create(context.Background(), server, Options{Scope: ScopeWorld, Reason: ReasonManual})
	if err != nil {
		t.Fatal(err)
	}
	write(t, server.DataPath, map[string]string{"world/level.dat": "new", "world/region/other.mca": "o", "mods/b.jar": "b"})

	safety, err := m.CreateBeforeRestore(context.Background(), server, &result.Info, "")
	if err != nil || safety == nil {
		t.Fatalf("CreateBeforeRestore = %v, %v", safety, err)
	}
	if _, err := m.Restore(server, &result.Info); err != nil {
		t.Fatal(err)
	}
	equal(t, read(t, server.DataPath), map[string]string{
		"world/level.dat": "old", "world/region/r.mca": "r", "mods/a.jar": "a", "mods/b.jar": "b",
	})

	// And the safety copy undoes it
	if _, err := m.Restore(server, &safety.Info); err != nil {
		t.Fatal(err)
	}
	equal(t, read(t, server.DataPath), map[string]string{
		"world/level.dat": "new", "world/region/r.mca": "r", "world/region/other.mca": "o", "mods/a.jar": "a", "mods/b.jar": "b",
	})
}

func TestNestedPathsOnlyReplaceThemselves(t *testing.T) {
	m, server, _ := setup(t)
	write(t, server.DataPath, map[string]string{"config/keep.txt": "1", "config/mod/a.txt": "old"})
	result, err := m.Create(context.Background(), server, Options{Name: "My Task", Scope: ScopeCustom, Paths: []string{"config/mod", "missing"}, Reason: ReasonScheduled})
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(result.Missing, []string{"missing"}) || !strings.HasPrefix(result.Name, "my_task_") {
		t.Fatalf("unexpected result: %+v", result)
	}
	write(t, server.DataPath, map[string]string{"config/keep.txt": "2", "config/mod/a.txt": "new", "config/mod/b.txt": "new"})
	if _, err := m.Restore(server, &result.Info); err != nil {
		t.Fatal(err)
	}
	equal(t, read(t, server.DataPath), map[string]string{"config/keep.txt": "2", "config/mod/a.txt": "old"})
}

func TestDamagedBackupChangesNothing(t *testing.T) {
	m, server, _ := setup(t)
	files := map[string]string{"world/level.dat": strings.Repeat("old", 500), "server.properties": "p"}
	write(t, server.DataPath, files)
	result, err := m.Create(context.Background(), server, Options{Scope: ScopeFull, Reason: ReasonManual})
	if err != nil {
		t.Fatal(err)
	}
	data, _ := os.ReadFile(result.Path)
	i := strings.Index(string(data), "oldoldold")
	data[i] = 'X'
	os.WriteFile(result.Path, data, 0644)

	if _, err := m.Restore(server, &result.Info); err == nil {
		t.Fatal("restoring a damaged backup should fail")
	}
	equal(t, read(t, server.DataPath), files)
}

func TestMaliciousPathsAreRefused(t *testing.T) {
	for _, name := range []string{"../evil", "/etc/evil", `..\evil`, "world/../../evil", ".cubel-restore/journal.json"} {
		dir := t.TempDir()
		archive := filepath.Join(dir, "b.zip")
		f, _ := os.Create(archive)
		zw := zip.NewWriter(f)
		w, _ := zw.Create(name)
		w.Write([]byte("x"))
		zw.Close()
		f.Close()
		data := filepath.Join(dir, "server")
		write(t, data, map[string]string{"a": "a"})
		if _, err := restoreArchive(archive, data, true); err == nil {
			t.Errorf("%q was accepted", name)
		}
		equal(t, read(t, data), map[string]string{"a": "a"})
	}
}

func TestInterruptedRestoreIsUndone(t *testing.T) {
	data := t.TempDir()
	write(t, data, map[string]string{
		// "world" was already replaced, "mods" had only been moved away
		"world/level.dat":                    "restored",
		"added/file":                         "restored",
		"untouched.txt":                      "u",
		".cubel-restore/old/world/level.dat": "previous",
		".cubel-restore/old/mods/a.jar":      "previous",
		".cubel-restore/new/mods/b.jar":      "restored",
		".cubel-restore/journal.json":        `{"items":[{"path":"world","existed":true},{"path":"added","existed":false},{"path":"mods","existed":true},{"path":"untouched.txt","existed":true}]}`,
	})
	if err := RecoverInterrupted(data); err != nil {
		t.Fatal(err)
	}
	equal(t, read(t, data), map[string]string{"world/level.dat": "previous", "mods/a.jar": "previous", "untouched.txt": "u"})
}

func TestPruneOnlyTouchesItsOwnBackups(t *testing.T) {
	dir := t.TempDir()
	now := time.Now()
	names := []string{"daily_20260101-000000.zip", "daily_20260102-000000.zip", "daily_20260103-000000.zip", "daily_full_20260101-000000.zip", "daily_notes.zip"}
	for i, name := range names {
		path := filepath.Join(dir, name)
		os.WriteFile(path, nil, 0644)
		os.Chtimes(path, now, now.Add(time.Duration(i-10)*time.Hour))
	}
	n, err := prune(dir, "daily", 0, 0, 1)
	if err != nil || n != 2 {
		t.Fatalf("prune = %d, %v; want 2", n, err)
	}
	for _, name := range names[2:] {
		if _, err := os.Stat(filepath.Join(dir, name)); err != nil {
			t.Errorf("%s was deleted", name)
		}
	}
}

func TestWorldWithAnotherName(t *testing.T) {
	m, server, _ := setup(t)
	write(t, server.DataPath, map[string]string{
		"server.properties": "motd=x\nlevel-name=my map\n",
		"my map/level.dat":  "old", "my map_nether/DIM-1/r.mca": "n", "mods/a.jar": "a",
	})
	result, err := m.Create(context.Background(), server, Options{Scope: ScopeWorld, Reason: ReasonManual})
	if err != nil || result.Files != 2 {
		t.Fatalf("Create = %+v, %v", result, err)
	}
}
