package db

import (
	"path/filepath"
	"testing"

	"github.com/Joelpcm/cubel/internal/config"
)

func TestSplitModrinthModpackVersion(t *testing.T) {
	store, err := NewSQLiteStore(&config.Config{Database: config.DatabaseConfig{Path: filepath.Join(t.TempDir(), "test.db"), AutoMigrate: true}})
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()

	str := func(s string) *string { return &s }
	for id, pack := range map[string]*string{
		"pinned": str("EGs3lC8D:v4.1.12"), "latest": str("EGs3lC8D"), "file": str("/data/modpack.mrpack"),
		"url": str("https://modrinth.com/modpack/x"), "none": nil,
	} {
		if err := store.db.Create(&Server{ID: id, Name: id, ModLoader: ModLoaderModrinth, MCVersion: "1.20.1", Status: StatusStopped, DataPath: id}).Error; err != nil {
			t.Fatal(err)
		}
		if err := store.db.Create(&ServerConfig{ID: id, ServerID: id, ModrinthModpack: pack}).Error; err != nil {
			t.Fatal(err)
		}
	}
	for _, m := range migrations() {
		if m.ID == "20261223_001_split_modrinth_modpack_version" {
			if err := m.Migrate(store.db); err != nil {
				t.Fatal(err)
			}
		}
	}

	get := func(p *string) string {
		if p == nil {
			return ""
		}
		return *p
	}
	for id, want := range map[string][2]string{
		"pinned": {"EGs3lC8D", "v4.1.12"}, "latest": {"EGs3lC8D", ""}, "file": {"/data/modpack.mrpack", ""},
		"url": {"https://modrinth.com/modpack/x", ""}, "none": {"", ""},
	} {
		var c ServerConfig
		if err := store.db.First(&c, "id = ?", id).Error; err != nil {
			t.Fatal(err)
		}
		if got := [2]string{get(c.ModrinthModpack), get(c.ModrinthVersion)}; got != want {
			t.Errorf("%s: got %v, want %v", id, got, want)
		}
	}
}
