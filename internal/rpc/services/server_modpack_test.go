package services

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/indexers"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
)

func TestSetModrinthPack(t *testing.T) {
	config := &storage.ServerConfig{}
	setModrinthPack(config, "EGs3lC8D", &indexers.ModpackFile{ID: "bKDkeZt4"})
	if *config.ModrinthModpack != "EGs3lC8D" || *config.ModrinthVersion != "bKDkeZt4" {
		t.Fatalf("fixed version: %q %q", *config.ModrinthModpack, *config.ModrinthVersion)
	}
	setModrinthPack(config, "EGs3lC8D", nil)
	if config.ModrinthVersion != nil || *config.ModrinthModpackVersionType != "release" {
		t.Fatal("following the latest must not keep the fixed version")
	}
}

func TestServerPack(t *testing.T) {
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, ".modrinth-modpack-manifest.json"), []byte(`{"versionId":"INSTALLD"}`), 0644)
	server := &storage.Server{ModLoader: storage.ModLoaderModrinth, DataPath: dir}
	s := &ServerService{}
	str := func(v string) *string { return &v }

	for _, tt := range []struct {
		modpack, version, project, selected string
		err                                 error
	}{
		{"EGs3lC8D", "bKDkeZt4", "EGs3lC8D", "bKDkeZt4", nil},
		{"prominence-2-fabric", "", "prominence-2-fabric", "", nil},
		{"https://modrinth.com/modpack/cobblemon-fabric/version/1.3.2", "", "cobblemon-fabric", "1.3.2", nil},
		{"https://modrinth.com/modpack/cobblemon-fabric", "", "cobblemon-fabric", "", nil},
		{"/data/modpack.mrpack", "", "", "", errUploadedPack},
		{"https://example.com/pack.mrpack", "", "", "", errUploadedPack},
		{"", "", "", "", errNoModpack},
	} {
		pack, err := s.serverPack(context.Background(), server, &storage.ServerConfig{ModrinthModpack: str(tt.modpack), ModrinthVersion: str(tt.version)})
		if !errors.Is(err, tt.err) {
			t.Errorf("%q: error %v, want %v", tt.modpack, err, tt.err)
			continue
		}
		if err == nil && (pack.projectID != tt.project || pack.selected != tt.selected || pack.installed != "INSTALLD") {
			t.Errorf("%q: %+v", tt.modpack, pack)
		}
	}
	if _, err := s.serverPack(context.Background(), &storage.Server{ModLoader: storage.ModLoaderPaper}, &storage.ServerConfig{}); !errors.Is(err, errNoModpack) {
		t.Errorf("paper: %v", err)
	}
}

func TestNewestRelease(t *testing.T) {
	now := time.Now()
	version := func(id, release, mc, loader string, age time.Duration) indexers.ModpackFile {
		return indexers.ModpackFile{ID: id, ReleaseType: release, GameVersions: []string{mc}, ModLoader: loader, FileDate: now.Add(-age)}
	}
	versions := []indexers.ModpackFile{
		version("other-minecraft", "release", "1.21.1", "fabric", 0),
		version("beta", "beta", "1.20.1", "fabric", 1),
		version("quilt", "release", "1.20.1", "quilt", 2),
		version("new", "1", "1.20.1", "fabric", 3),
		version("old", "release", "1.20.1", "fabric", 4),
	}
	if got := newestRelease(versions, "1.20.1", &versions[4]); got == nil || got.ID != "new" {
		t.Errorf("got %+v, want new", got)
	}
	if got := newestRelease(versions[:2], "1.20.1", nil); got == nil || got.ID != "beta" {
		t.Errorf("only betas: got %+v", got)
	}
	if got := newestRelease(versions, "1.12.2", nil); got != nil {
		t.Errorf("no version for that Minecraft: got %+v", got)
	}
}

func TestGrantsHostAccess(t *testing.T) {
	root := &v1.VolumeMount{Source: "/", Target: "/host"}
	admin := &v1.DockerOverrides{Privileged: true, Volumes: []*v1.VolumeMount{root}, NetworkMode: "host"}
	for name, tt := range map[string]struct {
		current, updated *v1.DockerOverrides
		want             bool
	}{
		"nothing":          {nil, nil, false},
		"harmless":         {nil, &v1.DockerOverrides{CpuLimit: 2, NetworkMode: "bridge", Environment: map[string]string{"A": "b"}}, false},
		"privileged":       {nil, &v1.DockerOverrides{Privileged: true}, true},
		"host folder":      {nil, &v1.DockerOverrides{Volumes: []*v1.VolumeMount{root}}, true},
		"host network":     {nil, &v1.DockerOverrides{NetworkMode: "host"}, true},
		"other container":  {nil, &v1.DockerOverrides{NetworkMode: "container:cubel"}, true},
		"capability":       {nil, &v1.DockerOverrides{CapAdd: []string{"SYS_ADMIN"}}, true},
		"device":           {nil, &v1.DockerOverrides{Devices: []string{"/dev/sda:/dev/sda"}}, true},
		"security option":  {nil, &v1.DockerOverrides{SecurityOpt: []string{"apparmor=unconfined"}}, true},
		"unchanged":        {admin, admin, false},
		"removed":          {admin, &v1.DockerOverrides{}, false},
		"another folder":   {admin, &v1.DockerOverrides{Volumes: []*v1.VolumeMount{{Source: "/etc", Target: "/host"}}}, true},
		"writable from ro": {&v1.DockerOverrides{Volumes: []*v1.VolumeMount{{Source: "/", Target: "/h", ReadOnly: true}}}, &v1.DockerOverrides{Volumes: []*v1.VolumeMount{{Source: "/", Target: "/h"}}}, true},
	} {
		if got := grantsHostAccess(tt.current, tt.updated); got != tt.want {
			t.Errorf("%s: got %v", name, got)
		}
	}
}

func TestSameVolumes(t *testing.T) {
	if !sameVolumes("", "[]") || !sameVolumes(`[{"source":"/a","target":"/b"}]`, `[ {"target":"/b", "source":"/a"} ]`) {
		t.Error("equal volumes reported as different")
	}
	if sameVolumes(`[{"source":"/","target":"/b"}]`, `[{"source":"/a","target":"/b"}]`) || sameVolumes("broken", "[]") {
		t.Error("different volumes reported as equal")
	}
}
