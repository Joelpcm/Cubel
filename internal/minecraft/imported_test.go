package minecraft

import (
	"archive/zip"
	"os"
	"path/filepath"
	"testing"

	models "github.com/Joelpcm/cubel/internal/db"
)

func tree(t *testing.T, names ...string) string {
	t.Helper()
	dir := t.TempDir()
	for _, name := range names {
		path := filepath.Join(dir, name)
		if name[len(name)-1] == '/' {
			os.MkdirAll(path, 0755)
			continue
		}
		os.MkdirAll(filepath.Dir(path), 0755)
		if err := os.WriteFile(path, nil, 0644); err != nil {
			t.Fatal(err)
		}
	}
	return dir
}

func TestDetectImportedServer(t *testing.T) {
	for name, tt := range map[string]struct {
		files   []string
		loader  models.ModLoader
		version string
		mc      string
	}{
		"fabric":        {[]string{"fabric-server-mc.1.20.1-loader.0.15.11-launcher.2.0.1.jar", "mods/a.jar", "world/level.dat"}, models.ModLoaderFabric, "0.15.11", "1.20.1"},
		"fabric jar":    {[]string{"fabric-server-launch.jar", "libraries/net/fabricmc/fabric-loader/0.9.3/", "libraries/net/fabricmc/fabric-loader/0.16.10/", "versions/1.21.1/"}, models.ModLoaderFabric, "0.16.10", "1.21.1"},
		"forge":         {[]string{"run.sh", "libraries/net/minecraftforge/forge/1.20.1-47.3.0/unix_args.txt"}, models.ModLoaderForge, "47.3.0", "1.20.1"},
		"old forge":     {[]string{"forge-1.12.2-14.23.5.2860.jar", "minecraft_server.1.12.2.jar"}, models.ModLoaderForge, "14.23.5.2860", "1.12.2"},
		"neoforge":      {[]string{"libraries/net/neoforged/neoforge/21.1.77/unix_args.txt"}, models.ModLoaderNeoForge, "21.1.77", "1.21.1"},
		"neoforge 1.21": {[]string{"libraries/net/neoforged/neoforge/21.0.167/unix_args.txt"}, models.ModLoaderNeoForge, "21.0.167", "1.21"},
		"paper":         {[]string{"paper-1.21.8-60.jar", "bukkit.yml", "plugins/x.jar"}, models.ModLoaderPaper, "", "1.21.8"},
		"renamed paper": {[]string{"server.jar", "bukkit.yml", "spigot.yml", "config/paper-global.yml", "versions/26.1/"}, models.ModLoaderPaper, "", "26.1"},
		"hybrid":        {[]string{"mohist-1.20.1-800.jar", "libraries/net/minecraftforge/forge/1.20.1-47.3.0/x"}, models.ModLoaderMohist, "", "1.20.1"},
		"vanilla":       {[]string{"minecraft_server.1.20.4.jar"}, models.ModLoaderVanilla, "", "1.20.4"},
		"nothing":       {[]string{"notes.txt"}, models.ModLoaderVanilla, "", ""},
	} {
		got := DetectImportedServer(tree(t, tt.files...))
		if got.Loader != tt.loader || got.LoaderVersion != tt.version || got.MCVersion != tt.mc {
			t.Errorf("%s: got %s %q %q", name, got.Loader, got.LoaderVersion, got.MCVersion)
		}
	}
}

func TestVersionInsideTheJar(t *testing.T) {
	dir := t.TempDir()
	f, _ := os.Create(filepath.Join(dir, "server.jar"))
	zw := zip.NewWriter(f)
	w, _ := zw.Create("version.json")
	w.Write([]byte(`{"id":"1.21.4","name":"1.21.4"}`))
	zw.Close()
	f.Close()
	if got := DetectImportedServer(dir); got.MCVersion != "1.21.4" {
		t.Fatalf("got %q", got.MCVersion)
	}
}

func TestImportRoot(t *testing.T) {
	for _, tt := range []struct {
		files []string
		want  string
	}{
		{[]string{"server.properties", "world/level.dat"}, "."},
		{[]string{"My Server/server.properties", "__MACOSX/x"}, "My Server"},
		{[]string{"a/b/mods/x.jar"}, "a/b"},
		{[]string{"world/level.dat"}, "."},
	} {
		dir := tree(t, tt.files...)
		got, err := ImportRoot(dir)
		if rel, _ := filepath.Rel(dir, got); err != nil || filepath.ToSlash(rel) != tt.want {
			t.Errorf("%v: got %s, %v", tt.files, rel, err)
		}
	}
}

func TestImportedSettings(t *testing.T) {
	got := ImportedSettings(ServerProperties{
		"difficulty": "3", "gamemode": "Creative", "motd": `§aHola\: mundo`, "level-name": "mapa", "pvp": "false",
		"server-port": "25570", "rcon.password": "secret", "server-ip": "10.0.0.1", "level-seed": "", "view-distance": "12", "white-list": "true",
	})
	want := map[string]string{"DIFFICULTY": "hard", "MODE": "creative", "MOTD": "§aHola: mundo", "LEVEL": "mapa", "PVP": "false", "VIEW_DISTANCE": "12", "ENABLE_WHITELIST": "true"}
	if len(got) != len(want) {
		t.Errorf("got %v", got)
	}
	for k, v := range want {
		if got[k] != v {
			t.Errorf("%s = %q, want %q", k, got[k], v)
		}
	}
}
