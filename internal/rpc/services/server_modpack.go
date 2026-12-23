package services

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"github.com/Joelpcm/cubel/internal/backup"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/docker"
	"github.com/Joelpcm/cubel/internal/indexers"
	"github.com/Joelpcm/cubel/internal/keptsettings"
	"github.com/Joelpcm/cubel/internal/minecraft"
	"github.com/Joelpcm/cubel/internal/operation"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
	"google.golang.org/protobuf/types/known/timestamppb"
)

var (
	errNoModpack     = errors.New("this server does not use a modpack")
	errUploadedPack  = errors.New("the modpack was uploaded as a file, so there is no list of versions to choose from")
	modrinthProject  = regexp.MustCompile(`^(?:https?://(?:www\.)?modrinth\.com/modpack/)?([A-Za-z0-9!@$()` + "`" + `.+,"\-']{3,64})(?:/version/([^/?#]+))?/?$`)
	curseForgePage   = regexp.MustCompile(`^(https?://(?:www\.)?curseforge\.com/minecraft/modpacks/[^/?#]+)(?:/(?:files|download)/(\d+))?`)
	modrinthManifest = ".modrinth-modpack-manifest.json"
	curseManifest    = ".curseforge-manifest.json"
)

// serverPack identifies the modpack of a server and where its versions are.
type serverPack struct {
	indexer   string // modrinth or fuego
	projectID string
	pageURL   string // CurseForge only
	selected  string // Version in the settings, empty when following the latest
	installed string // Version found in the server files
}

// serverPack reads the modpack of a server from its settings and files.
func (s *ServerService) serverPack(ctx context.Context, server *storage.Server, config *storage.ServerConfig) (*serverPack, error) {
	switch server.ModLoader {
	case storage.ModLoaderModrinth:
		if deref(config.ModrinthModpack) == "" {
			return nil, errNoModpack
		}
		match := modrinthProject.FindStringSubmatch(*config.ModrinthModpack)
		if match == nil || filepath.Ext(*config.ModrinthModpack) == ".mrpack" {
			return nil, errUploadedPack
		}
		pack := &serverPack{indexer: "modrinth", projectID: match[1], selected: deref(config.ModrinthVersion)}
		if pack.selected == "" {
			pack.selected = match[2]
		}
		var manifest struct {
			VersionID string `json:"versionId"`
		}
		readManifest(server, modrinthManifest, &manifest)
		pack.installed = manifest.VersionID
		return pack, nil

	case storage.ModLoaderAutoCurseForge:
		if deref(config.CFModpackZip) != "" {
			return nil, errUploadedPack
		}
		match := curseForgePage.FindStringSubmatch(deref(config.CFPageURL))
		if match == nil {
			return nil, errors.New("the CurseForge page of the modpack is not set")
		}
		modpack, err := s.store.GetModpackByWebsiteURL(ctx, match[1])
		if err != nil || modpack == nil {
			return nil, errors.New("the modpack is not in the list of modpacks: search for it in Modpacks first")
		}
		pack := &serverPack{indexer: "fuego", projectID: modpack.IndexerID, pageURL: match[1], selected: match[2]}
		if pack.selected == "" {
			pack.selected = deref(config.CFFileID)
		}
		var manifest struct {
			FileID json.Number `json:"fileId"`
		}
		readManifest(server, curseManifest, &manifest)
		pack.installed = manifest.FileID.String()
		return pack, nil
	}
	return nil, errNoModpack
}

// current returns the installed version, or the selected one before the first start.
func (p *serverPack) current(versions []indexers.ModpackFile) *indexers.ModpackFile {
	if installed := findVersion(versions, p.installed); installed != nil {
		return installed
	}
	return findVersion(versions, p.selected)
}

func readManifest(server *storage.Server, name string, into any) {
	if data, err := os.ReadFile(filepath.Join(server.DataPath, name)); err == nil {
		json.Unmarshal(data, into)
	}
}

func deref(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

func (s *ServerService) packIndexer(ctx context.Context, name string) (indexers.ModpackIndexer, error) {
	// Only the settings and the store are needed to choose the source
	return (&ModpackService{store: s.store, config: s.config, log: s.log}).getIndexer(ctx, name)
}

// packVersions returns the versions of a modpack, newest first.
func (s *ServerService) packVersions(ctx context.Context, indexer, projectID string) ([]indexers.ModpackFile, error) {
	client, err := s.packIndexer(ctx, indexer)
	if err != nil {
		return nil, err
	}
	versions, err := client.GetModpackFiles(ctx, projectID)
	if err != nil {
		return nil, mapIndexerError(err, "failed to get the versions of the modpack")
	}
	slices.SortStableFunc(versions, func(a, b indexers.ModpackFile) int { return b.FileDate.Compare(a.FileDate) })
	return versions, nil
}

func findVersion(versions []indexers.ModpackFile, idOrNumber string) *indexers.ModpackFile {
	if idOrNumber == "" {
		return nil
	}
	for i := range versions {
		if versions[i].ID == idOrNumber {
			return &versions[i]
		}
	}
	for i := range versions {
		if versions[i].VersionNumber == idOrNumber {
			return &versions[i]
		}
	}
	return nil
}

// newestRelease returns the newest stable version for a Minecraft version, or
// the newest unstable one if there are no stable ones. Packs often publish each
// release for several Minecraft versions and loaders: being "the newest" must
// not move a server to another Minecraft, which can break its world.
func newestRelease(versions []indexers.ModpackFile, mcVersion string, current *indexers.ModpackFile) *indexers.ModpackFile {
	var unstable *indexers.ModpackFile
	for i := range versions {
		v := &versions[i]
		if len(v.GameVersions) > 0 && !slices.Contains(v.GameVersions, mcVersion) {
			continue
		}
		if current != nil && current.ModLoader != "" && v.ModLoader != "" && v.ModLoader != current.ModLoader {
			continue
		}
		if releaseType(v.ReleaseType) == "release" {
			return v
		}
		if unstable == nil {
			unstable = v
		}
	}
	return unstable
}

// releaseType normalizes the release types, which CurseForge gives as numbers.
func releaseType(value string) string {
	switch value {
	case "1":
		return "release"
	case "2":
		return "beta"
	case "3":
		return "alpha"
	}
	return value
}

func (s *ServerService) findModrinthVersion(ctx context.Context, projectID, version string) (*indexers.ModpackFile, error) {
	versions, err := s.packVersions(ctx, "modrinth", projectID)
	if err != nil {
		return nil, err
	}
	found := findVersion(versions, version)
	if found == nil {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("the modpack has no version %q", version))
	}
	return found, nil
}

// setModrinthPack selects a Modrinth modpack. Without a version, the server
// installs the newest release every time it starts.
func setModrinthPack(config *storage.ServerConfig, projectID string, version *indexers.ModpackFile) {
	config.ModrinthModpack = &projectID
	required := "required"
	config.ModrinthDownloadDependencies = &required
	if version != nil {
		id := version.ID
		config.ModrinthVersion = &id
		return
	}
	config.ModrinthVersion = nil
	release := "release"
	config.ModrinthModpackVersionType = &release
}

// versionFor returns the Minecraft version for a modpack version: the current
// one if it is supported.
func versionFor(supported []string, current string) string {
	if len(supported) == 0 || slices.Contains(supported, current) {
		return current
	}
	if newest := minecraft.FindMostRecentMinecraftVersion(supported); newest != "" {
		return newest
	}
	return current
}

// setMinecraftVersion changes the Minecraft version and the Java that goes with it.
func (s *ServerService) setMinecraftVersion(server *storage.Server, version string) {
	if version == server.MCVersion {
		return
	}
	server.MCVersion = version
	server.JavaVersion = docker.GetRequiredJavaVersion(version, server.ModLoader)
	server.DockerImage = docker.GetOptimalDockerTag(version, server.ModLoader, false)
}

// installedPackLabel returns a readable version of the installed modpack, or
// an empty string if there is none or it cannot be found out.
func (s *ServerService) installedPackLabel(ctx context.Context, server *storage.Server) string {
	config, err := s.store.GetServerConfig(ctx, server.ID)
	if err != nil {
		return ""
	}
	pack, err := s.serverPack(ctx, server, config)
	if err != nil || pack.installed == "" {
		return ""
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	versions, err := s.packVersions(ctx, pack.indexer, pack.projectID)
	if err != nil {
		return ""
	}
	if version := findVersion(versions, pack.installed); version != nil {
		return versionLabel(version)
	}
	return ""
}

func versionLabel(version *indexers.ModpackFile) string {
	if version.VersionNumber != "" {
		return version.VersionNumber
	}
	return version.DisplayName
}

// GetServerModpack returns the modpack of a server and its versions
func (s *ServerService) GetServerModpack(ctx context.Context, req *connect.Request[v1.GetServerModpackRequest]) (*connect.Response[v1.GetServerModpackResponse], error) {
	server, err := s.store.GetServer(ctx, req.Msg.Id)
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("server not found"))
	}
	config, err := s.store.GetServerConfig(ctx, server.ID)
	if err != nil {
		return nil, connect.NewError(connect.CodeInternal, errors.New("failed to get server configuration"))
	}

	pack, err := s.serverPack(ctx, server, config)
	if errors.Is(err, errNoModpack) {
		return connect.NewResponse(&v1.GetServerModpackResponse{}), nil
	}
	if err != nil {
		return connect.NewResponse(&v1.GetServerModpackResponse{HasModpack: true, UnavailableReason: err.Error()}), nil
	}

	resp := &v1.GetServerModpackResponse{
		HasModpack:        true,
		Indexer:           pack.indexer,
		SelectedVersionId: pack.selected,
		FollowsLatest:     pack.selected == "",
	}
	resp.InstalledVersionId = pack.installed

	if client, err := s.packIndexer(ctx, pack.indexer); err == nil {
		if project, err := client.GetModpack(ctx, pack.projectID); err == nil {
			resp.Name = project.Name
			resp.WebsiteUrl = project.WebsiteURL
			resp.LogoUrl = project.LogoURL
		}
	}
	versions, err := s.packVersions(ctx, pack.indexer, pack.projectID)
	if err != nil {
		resp.UnavailableReason = err.Error()
		return connect.NewResponse(resp), nil
	}

	resp.CanUpdate = true
	for _, version := range versions {
		resp.Versions = append(resp.Versions, &v1.ModpackVersionOption{
			Id:            version.ID,
			Name:          version.DisplayName,
			VersionNumber: version.VersionNumber,
			ReleaseType:   releaseType(version.ReleaseType),
			GameVersions:  version.GameVersions,
			Date:          timestamppb.New(version.FileDate),
		})
	}

	// The settings may hold a version number instead of its ID
	if selected := findVersion(versions, pack.selected); selected != nil {
		resp.SelectedVersionId = selected.ID
	}
	current := pack.current(versions)
	if latest := newestRelease(versions, server.MCVersion, current); latest != nil {
		resp.LatestVersionId = latest.ID
		resp.UpdateAvailable = current != nil && latest.FileDate.After(current.FileDate)
	}
	return connect.NewResponse(resp), nil
}

// UpdateServerModpack starts changing the version of the modpack of a server
func (s *ServerService) UpdateServerModpack(ctx context.Context, req *connect.Request[v1.UpdateServerModpackRequest]) (*connect.Response[v1.UpdateServerModpackResponse], error) {
	msg := req.Msg
	server, err := s.store.GetServer(ctx, msg.Id)
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("server not found"))
	}
	config, err := s.store.GetServerConfig(ctx, server.ID)
	if err != nil {
		return nil, connect.NewError(connect.CodeInternal, errors.New("failed to get server configuration"))
	}
	pack, err := s.serverPack(ctx, server, config)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, err)
	}
	versions, err := s.packVersions(ctx, pack.indexer, pack.projectID)
	if err != nil {
		return nil, err
	}

	target := findVersion(versions, msg.VersionId)
	if msg.FollowLatest {
		target = newestRelease(versions, server.MCVersion, pack.current(versions))
	}
	if target == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("that version of the modpack does not exist"))
	}

	op, err := s.runOperation(server, operation.KindModpackUpdate, true, func(ctx context.Context, op *operation.Handle) error {
		return s.changePackVersion(ctx, op, server.ID, pack, target, msg.FollowLatest, !msg.SkipBackup)
	})
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&v1.UpdateServerModpackResponse{Operation: op}), nil
}

func (s *ServerService) changePackVersion(ctx context.Context, op *operation.Handle, serverID string, pack *serverPack, target *indexers.ModpackFile, followLatest, makeBackup bool) error {
	wasRunning, err := s.stopForOperation(ctx, op, serverID)
	if err != nil {
		return err
	}
	server, err := s.store.GetServer(ctx, serverID)
	if err != nil {
		return err
	}

	// A server that has never started has nothing to back up
	if makeBackup && pack.installed != "" {
		op.Stage("Backing up the server")
		result, err := s.backups.Create(ctx, server, backup.Options{
			Scope:          backup.ScopeFull,
			Compress:       true,
			Reason:         backup.ReasonBeforeUpdate,
			ModpackVersion: s.installedPackLabel(ctx, server),
		})
		if err != nil {
			if wasRunning {
				s.startAfterOperation(ctx, serverID)
			}
			return fmt.Errorf("nothing was changed: %w", err)
		}
		op.SetBackup(result.Name)
	}

	op.Stage("Changing the modpack version")
	config, err := s.store.GetServerConfig(ctx, serverID)
	if err != nil {
		return err
	}
	s.setMinecraftVersion(server, versionFor(target.GameVersions, server.MCVersion))
	selected := target
	if followLatest {
		selected = nil
	}
	switch pack.indexer {
	case "modrinth":
		setModrinthPack(config, pack.projectID, selected)
	default:
		page := pack.pageURL
		if selected != nil {
			page = fmt.Sprintf("%s/files/%s", pack.pageURL, selected.ID)
		}
		config.CFPageURL = &page
		config.CFFileID = nil
	}
	if err := s.saveAndRecreate(ctx, server, config); err != nil {
		return err
	}

	op.Stage("Installing " + versionLabel(target))
	if err := s.docker.RunSetup(ctx, server, config); err != nil {
		return fmt.Errorf("failed to install the modpack: %w", err)
	}
	if installed, err := s.serverPack(ctx, server, config); err == nil && installed.installed != "" && installed.installed != target.ID {
		return errors.New("the installer finished, but left another version of the modpack")
	}

	op.Stage("Putting back the settings you changed")
	applied, problems, err := keptsettings.Apply(server.DataPath)
	if err != nil {
		s.log.Error("Failed to put back the settings of server %s: %v", server.Name, err)
		op.SetNotes("Your changes to the settings of the mods could not be put back: " + err.Error())
	} else {
		op.SetNotes(keptNotes(applied, problems))
	}

	if !wasRunning {
		s.backups.PruneAutomatic(server, backup.ReasonBeforeUpdate)
		return nil
	}

	op.Stage("Starting the server")
	if err := s.startAfterOperation(ctx, serverID); err != nil {
		return err
	}
	// From here on it is a normal start, which can be stopped
	op.Unlock()
	added, err := s.waitRepairing(ctx, op, serverID)
	if len(added) > 0 {
		op.SetNotes(strings.TrimSpace(addedNotes(added) + " " + op.Snapshot().Notes))
	}
	if err != nil {
		return err
	}

	s.backups.PruneAutomatic(server, backup.ReasonBeforeUpdate)
	return nil
}

// keptNotes tells what happened to the settings that the user had changed.
func keptNotes(applied int, problems []keptsettings.Problem) string {
	var notes []string
	if applied > 0 {
		notes = append(notes, fmt.Sprintf("Settings you had changed that are still in place: %d.", applied))
	}
	if len(problems) > 0 {
		const shown = 5
		var list []string
		for _, p := range problems[:min(shown, len(problems))] {
			list = append(list, fmt.Sprintf("%s in %s (%s)", p.Key, p.File, p.Reason))
		}
		text := fmt.Sprintf("Settings that no longer fit this version: %d: %s", len(problems), strings.Join(list, "; "))
		if len(problems) > shown {
			text += "…"
		}
		notes = append(notes, text)
	}
	return strings.Join(notes, " ")
}

// waitUntilReady waits for a server that has just been started to accept
// players. If it crashes it is left stopped instead of restarting forever.
func (s *ServerService) waitUntilReady(ctx context.Context, serverID string) error {
	ticker := time.NewTicker(3 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return errors.New("the server is taking too long to start: check the console")
		case <-ticker.C:
		}

		server, err := s.store.GetServer(ctx, serverID)
		if err != nil {
			return err
		}
		if restarts, err := s.docker.RestartCount(ctx, server.ContainerID); err == nil && restarts > 0 {
			if _, err := s.StopServer(ctx, connect.NewRequest(&v1.StopServerRequest{Id: serverID})); err != nil {
				s.log.Error("Failed to stop server %s after it crashed: %v", server.Name, err)
			}
			return errors.New("the server closed while starting, so it has been stopped: the reason is in the console")
		}
		status, err := s.docker.GetContainerStatus(ctx, server.ContainerID)
		if err != nil {
			return fmt.Errorf("failed to check the server: %w", err)
		}
		switch status {
		case storage.StatusRunning:
			return nil
		case storage.StatusStopped:
			return errors.New("the server was stopped before it finished starting")
		}
	}
}
