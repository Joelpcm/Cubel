package module

import (
	"context"
	"crypto/sha256"
	"crypto/sha512"
	"encoding/hex"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	storage "github.com/Joelpcm/cubel/internal/db"
)

func fakeDownloads(t *testing.T, badHash bool) *bedrockInstaller {
	t.Helper()
	mux := http.NewServeMux()
	srv := httptest.NewServer(mux)
	t.Cleanup(srv.Close)

	jar := []byte("jar")
	sum256, sum512 := sha256.Sum256(jar), sha512.Sum512(jar)
	h256, h512 := hex.EncodeToString(sum256[:]), hex.EncodeToString(sum512[:])
	if badHash {
		h256, h512 = strings.Repeat("0", 64), strings.Repeat("0", 128)
	}
	const build = "/geyser/projects/floodgate/versions/latest/builds/latest"
	mux.HandleFunc(build, func(w http.ResponseWriter, _ *http.Request) {
		fmt.Fprintf(w, `{"downloads":{"spigot":{"name":"floodgate-spigot.jar","sha256":%q}}}`, h256)
	})
	mux.HandleFunc(build+"/downloads/spigot", func(w http.ResponseWriter, _ *http.Request) { w.Write(jar) })
	mux.HandleFunc("/file.jar", func(w http.ResponseWriter, _ *http.Request) { w.Write(jar) })
	mux.HandleFunc("/modrinth/project/{project}/version", func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Query().Get("game_versions") == `["1.7.10"]` {
			fmt.Fprint(w, `[]`)
			return
		}
		name := r.PathValue("project")
		if name == "geyser" {
			fmt.Fprint(w, `[{"game_versions":["26.3"]},{"game_versions":["1.21.8"]}]`)
			return
		}
		fmt.Fprintf(w, `[{"version_type":"beta","files":[{"url":"%[1]s/beta.jar","filename":"%[2]s-beta.jar","hashes":{"sha512":"x"}}]},
			{"version_type":"release","files":[{"url":"%[1]s/file.jar","filename":"%[2]s-1.jar","primary":true,"hashes":{"sha512":%[3]q}}]}]`, srv.URL, name, h512)
	})
	return &bedrockInstaller{
		http: srv.Client(), userAgent: "test", geyserAPI: srv.URL + "/geyser", modrinthAPI: srv.URL + "/modrinth",
		allowedHosts: []string{"127.0.0.1"},
	}
}

func jars(t *testing.T, dir string) []string {
	t.Helper()
	names := []string{}
	entries, _ := os.ReadDir(dir)
	for _, e := range entries {
		names = append(names, e.Name())
	}
	return names
}

func TestBedrockInstall(t *testing.T) {
	tests := []struct {
		name, version, dir string
		loader             storage.ModLoader
		want               []string
	}{
		{"paper", "1.21.8", "plugins", storage.ModLoaderPaper, []string{"floodgate-spigot.jar", "viabackwards-1.jar", "viaversion-1.jar"}},
		{"fabric needs Fabric API", "26.3", "mods", storage.ModLoaderFabric, []string{"fabric-api-1.jar", "floodgate-1.jar"}},
		{"neoforge", "26.3", "mods", storage.ModLoaderNeoForge, []string{"floodgate-1.jar"}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			b := fakeDownloads(t, false)
			server := &storage.Server{ModLoader: tt.loader, MCVersion: tt.version, DataPath: t.TempDir()}
			installed, err := b.install(context.Background(), server)
			if err != nil {
				t.Fatal(err)
			}
			if got := jars(t, filepath.Join(server.DataPath, tt.dir)); !slices.Equal(got, tt.want) {
				t.Errorf("jars = %v, want %v", got, tt.want)
			}
			if len(installed) != len(tt.want) {
				t.Errorf("installed = %v", installed)
			}
			if again, err := b.install(context.Background(), server); err != nil || len(again) != 0 {
				t.Errorf("second run installed %v, %v", again, err)
			}
		})
	}
}

func TestBedrockInstallKeepsExistingFloodgate(t *testing.T) {
	server := &storage.Server{ModLoader: storage.ModLoaderPaper, MCVersion: "26.4.1", DataPath: t.TempDir()}
	dir := filepath.Join(server.DataPath, "plugins")
	os.MkdirAll(dir, 0755)
	os.WriteFile(filepath.Join(dir, "Floodgate-Spigot-2.0.jar"), []byte("mine"), 0644)
	if installed, err := fakeDownloads(t, false).install(context.Background(), server); err != nil || len(installed) != 0 {
		t.Errorf("installed = %v, %v", installed, err)
	}
}

func TestBedrockInstallFailures(t *testing.T) {
	bad := &storage.Server{ModLoader: storage.ModLoaderPaper, MCVersion: "26.4.1", DataPath: t.TempDir()}
	if _, err := fakeDownloads(t, true).install(context.Background(), bad); err == nil {
		t.Error("a wrong checksum must fail")
	}
	if got := jars(t, filepath.Join(bad.DataPath, "plugins")); len(got) != 0 {
		t.Errorf("a wrong download left %v", got)
	}
	for _, s := range []*storage.Server{
		{ModLoader: storage.ModLoaderVanilla, MCVersion: "26.3", DataPath: t.TempDir()},
		{ModLoader: storage.ModLoaderForge, MCVersion: "26.3", DataPath: t.TempDir()},
		{ModLoader: storage.ModLoaderFabric, MCVersion: "1.21.8", DataPath: t.TempDir()},
	} {
		if _, err := fakeDownloads(t, false).install(context.Background(), s); !errors.Is(err, errBedrockUnsupported) {
			t.Errorf("%s %s: %v", s.ModLoader, s.MCVersion, err)
		}
		if got := append(jars(t, filepath.Join(s.DataPath, "mods")), jars(t, filepath.Join(s.DataPath, "plugins"))...); len(got) != 0 {
			t.Errorf("%s %s got %v", s.ModLoader, s.MCVersion, got)
		}
	}
}

func TestBedrockInstallOlderFabricWithItsOwnTranslator(t *testing.T) {
	server := &storage.Server{ModLoader: storage.ModLoaderFabric, MCVersion: "1.21.8", DataPath: t.TempDir()}
	dir := filepath.Join(server.DataPath, "mods")
	os.MkdirAll(dir, 0755)
	os.WriteFile(filepath.Join(dir, "ViaFabric-0.4.jar"), nil, 0644)
	if installed, err := fakeDownloads(t, false).install(context.Background(), server); err != nil || len(installed) != 2 {
		t.Errorf("installed = %v, %v", installed, err)
	}
}

func TestBedrockPlatformOfModpack(t *testing.T) {
	for dir, want := range map[string]string{
		"libraries/net/fabricmc/fabric-loader": "fabric",
		"libraries/net/neoforged/neoforge":     "neoforge",
		"libraries/net/minecraftforge/forge":   "",
	} {
		server := &storage.Server{ModLoader: storage.ModLoaderModrinth, DataPath: t.TempDir()}
		os.MkdirAll(filepath.Join(server.DataPath, dir), 0755)
		if got := bedrockPlatform(server); got != want {
			t.Errorf("%s = %q, want %q", dir, got, want)
		}
	}
}

func TestAllowUnsignedChat(t *testing.T) {
	dir := t.TempDir()
	file := filepath.Join(dir, "server.properties")
	if changed, err := allowUnsignedChat(dir); !changed || err != nil {
		t.Errorf("without server.properties: %v, %v", changed, err)
	}
	if got, _ := os.ReadFile(file); !strings.Contains(string(got), "enforce-secure-profile=false") {
		t.Errorf("new server.properties:\n%s", got)
	}
	os.WriteFile(file, []byte("motd=Hi\nenforce-secure-profile=true\nonline-mode=true\n"), 0644)
	if changed, err := allowUnsignedChat(dir); !changed || err != nil {
		t.Errorf("first time: %v, %v", changed, err)
	}
	got, _ := os.ReadFile(file)
	for _, line := range []string{"motd=Hi", "enforce-secure-profile=false", "online-mode=true"} {
		if !strings.Contains(string(got), line) {
			t.Errorf("missing %q in:\n%s", line, got)
		}
	}
	if changed, err := allowUnsignedChat(dir); changed || err != nil {
		t.Errorf("second time: %v, %v", changed, err)
	}
}
