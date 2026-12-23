package services

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"time"

	"connectrpc.com/connect"
	"github.com/Joelpcm/cubel/internal/backup"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/minecraft"
	"github.com/Joelpcm/cubel/pkg/files"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
	"github.com/google/uuid"
)

const (
	// Next to the servers, so that turning an import into one is only a rename
	importsDirName = ".imports"
	importMetaName = "import.json"
	// Imports that never became a server are deleted after this time
	importLifetime = 24 * time.Hour
)

var importExtensions = []string{".zip", ".tar.gz", ".tgz", ".tar"}

// stagedImport is an extracted archive waiting to become a server.
type stagedImport struct {
	dir  string // Everything about this import
	root string // The server inside it
	meta importMeta
}

type importMeta struct {
	Name      string             `json:"name"`
	FileCount int                `json:"file_count"`
	State     backup.ServerState `json:"state"` // Only in backups made by Cubel
}

func (s *ServerService) importsDir() string {
	return filepath.Join(s.config.Storage.DataDir, "servers", importsDirName)
}

// claimImport makes sure that only one request uses an import at a time.
func (s *ServerService) claimImport(sessionID string) (func(), error) {
	// It becomes part of a path
	if _, err := uuid.Parse(sessionID); err != nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("invalid upload session"))
	}
	if _, busy := s.importsBusy.LoadOrStore(sessionID, struct{}{}); busy {
		return nil, connect.NewError(connect.CodeAborted, errors.New("this archive is already being read"))
	}
	return func() { s.importsBusy.Delete(sessionID) }, nil
}

// loadImport returns an import that has already been analyzed.
func (s *ServerService) loadImport(sessionID string) (*stagedImport, error) {
	staged := &stagedImport{dir: filepath.Join(s.importsDir(), sessionID)}
	data, err := os.ReadFile(filepath.Join(staged.dir, importMetaName))
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("the uploaded server is no longer available: upload it again"))
	}
	if err := json.Unmarshal(data, &staged.meta); err != nil {
		return nil, connect.NewError(connect.CodeInternal, err)
	}
	staged.root, err = minecraft.ImportRoot(filepath.Join(staged.dir, "files"))
	if err != nil {
		return nil, connect.NewError(connect.CodeInternal, errors.New("failed to read the uploaded server"))
	}
	return staged, nil
}

// extractImport unpacks an upload. The metadata is written last: without it the
// import does not count.
func (s *ServerService) extractImport(ctx context.Context, sessionID string) error {
	archive, filename, err := s.uploads.GetTempPath(sessionID)
	if err != nil {
		return connect.NewError(connect.CodeNotFound, errors.New("upload session not found or not completed"))
	}
	defer s.uploads.Cancel(sessionID)

	name := filepath.Base(filename)
	i := slices.IndexFunc(importExtensions, func(ext string) bool { return strings.HasSuffix(strings.ToLower(name), ext) })
	if i < 0 {
		return connect.NewError(connect.CodeInvalidArgument, errors.New("the server must be in a .zip, .tar.gz, .tgz or .tar file"))
	}

	dir := filepath.Join(s.importsDir(), sessionID)
	if err := os.RemoveAll(dir); err != nil {
		return connect.NewError(connect.CodeInternal, err)
	}
	if err := os.MkdirAll(dir, 0755); err != nil {
		return connect.NewError(connect.CodeInternal, err)
	}
	fail := func(code connect.Code, err error) error {
		os.RemoveAll(dir)
		return connect.NewError(code, err)
	}
	// Whatever it contains takes at least what the archive does
	if info, err := os.Stat(archive); err == nil {
		if free, err := files.GetFreeSpace(dir); err == nil && free < info.Size() {
			return fail(connect.CodeResourceExhausted, errors.New("there is not enough disk space"))
		}
	}

	count, err := files.ExtractArchive(ctx, archive, filepath.Join(dir, "files"), nil)
	if err != nil {
		return fail(connect.CodeInvalidArgument, fmt.Errorf("the archive cannot be read: %w", err))
	}
	if count == 0 {
		return fail(connect.CodeInvalidArgument, errors.New("the archive is empty"))
	}

	data, err := json.Marshal(importMeta{
		Name:      name[:len(name)-len(importExtensions[i])],
		FileCount: count,
		State:     backup.ReadMetadata(archive).Server,
	})
	if err != nil {
		return fail(connect.CodeInternal, err)
	}
	if err := os.WriteFile(filepath.Join(dir, importMetaName), data, 0600); err != nil {
		return fail(connect.CodeInternal, err)
	}
	return nil
}

// CleanImports deletes the imports that nobody turned into a server.
func (s *ServerService) CleanImports() {
	entries, err := os.ReadDir(s.importsDir())
	if err != nil {
		return
	}
	for _, entry := range entries {
		info, err := entry.Info()
		if err != nil || time.Since(info.ModTime()) < importLifetime {
			continue
		}
		release, err := s.claimImport(entry.Name())
		if err != nil {
			continue
		}
		if err := os.RemoveAll(filepath.Join(s.importsDir(), entry.Name())); err != nil {
			s.log.Error("Failed to delete an unused import: %v", err)
		}
		release()
	}
}

// AnalyzeServerImport extracts an uploaded server and tells what it contains
func (s *ServerService) AnalyzeServerImport(ctx context.Context, req *connect.Request[v1.AnalyzeServerImportRequest]) (*connect.Response[v1.AnalyzeServerImportResponse], error) {
	sessionID := req.Msg.UploadSessionId
	release, err := s.claimImport(sessionID)
	if err != nil {
		return nil, err
	}
	defer release()
	s.CleanImports()

	staged, err := s.loadImport(sessionID)
	if err != nil {
		// Extracting a big server goes on even if the browser gives up
		extractCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 30*time.Minute)
		defer cancel()
		if err := s.extractImport(extractCtx, sessionID); err != nil {
			return nil, err
		}
		if staged, err = s.loadImport(sessionID); err != nil {
			return nil, err
		}
	}

	found := staged.detect()
	resp := &v1.AnalyzeServerImportResponse{
		Name:          staged.meta.Name,
		ModLoader:     dbModLoaderToProto(found.Loader),
		LoaderVersion: found.LoaderVersion,
		McVersion:     found.MCVersion,
		HasWorld:      found.HasWorld,
		ModCount:      int32(found.ModCount),
		PluginCount:   int32(found.PluginCount),
		FileCount:     int32(staged.meta.FileCount),
		Warnings:      found.Warnings,
	}
	if staged.root != filepath.Join(staged.dir, "files") {
		// The name of the folder says more than the one of the archive
		resp.Name = filepath.Base(staged.root)
	}
	if protoModLoaderToDB(resp.ModLoader) != found.Loader {
		resp.ModLoader = v1.ModLoader_MOD_LOADER_UNSPECIFIED
		resp.Warnings = append(resp.Warnings, fmt.Sprintf("The server uses %s, which cannot be chosen here: choose the most similar one before creating the server.",
			minecraft.GetModLoaderInfo(found.Loader).DisplayName))
	}
	if n, err := strconv.Atoi(found.Properties["max-players"]); err == nil && n > 0 && n < 100000 {
		resp.MaxPlayers = int32(n)
	}
	return connect.NewResponse(resp), nil
}

// detect reads the files, giving preference to what a backup of Cubel says.
func (st *stagedImport) detect() *minecraft.ImportedServer {
	found := minecraft.DetectImportedServer(st.root)
	if state := st.meta.State; state.MCVersion != "" && state.ModLoader != "" {
		found.Loader, found.LoaderVersion, found.MCVersion = state.ModLoader, "", state.MCVersion
	}
	return found
}

// moveTo turns the import into the data directory of a new server.
func (st *stagedImport) moveTo(dataPath string) error {
	if err := os.MkdirAll(filepath.Dir(dataPath), 0755); err != nil {
		return err
	}
	if err := os.Rename(st.root, dataPath); err != nil {
		if err := files.CopyDir(st.root, dataPath); err != nil {
			os.RemoveAll(dataPath)
			return err
		}
	}
	st.root = dataPath
	return os.RemoveAll(st.dir)
}

// applySettings makes the panel start from the settings the server already had.
func (st *stagedImport) applySettings(server *storage.Server, config *storage.ServerConfig) {
	found := st.detect()

	settings := minecraft.ImportedSettings(found.Properties)
	delete(settings, "MAX_PLAYERS") // Chosen in the form
	settings["LEVEL"] = found.Level
	applySettingsByEnv(config, settings)

	if server.ModLoader != found.Loader || server.MCVersion != found.MCVersion {
		return // The user knows better
	}
	if st.meta.State.ModLoader != "" {
		st.meta.State.Apply(server, config)
		return
	}
	if found.LoaderVersion == "" {
		return
	}
	version := found.LoaderVersion
	switch found.Loader {
	case storage.ModLoaderForge:
		config.ForgeVersion = &version
	case storage.ModLoaderNeoForge:
		config.NeoForgeVersion = &version
	case storage.ModLoaderFabric:
		config.FabricLoader = &version
	case storage.ModLoaderQuilt:
		config.QuiltLoader = &version
	}
}

// applySettingsByEnv sets the settings given by their environment variable.
// Unknown ones and values of the wrong type are ignored.
func applySettingsByEnv(config *storage.ServerConfig, settings map[string]string) {
	t := reflect.TypeOf(*config)
	for i := range t.NumField() {
		field := t.Field(i)
		value, ok := settings[field.Tag.Get("env")]
		if !ok || field.Tag.Get("system") == "true" {
			continue
		}
		applyConfigUpdates(config, map[string]string{field.Tag.Get("json"): value})
	}
}

// DiscardServerImport deletes an uploaded server that is not going to be used
func (s *ServerService) DiscardServerImport(ctx context.Context, req *connect.Request[v1.DiscardServerImportRequest]) (*connect.Response[v1.DiscardServerImportResponse], error) {
	release, err := s.claimImport(req.Msg.UploadSessionId)
	if err != nil {
		return nil, err
	}
	defer release()
	s.uploads.Cancel(req.Msg.UploadSessionId)
	if err := os.RemoveAll(filepath.Join(s.importsDir(), req.Msg.UploadSessionId)); err != nil {
		return nil, connect.NewError(connect.CodeInternal, errors.New("failed to delete the uploaded server"))
	}
	return connect.NewResponse(&v1.DiscardServerImportResponse{}), nil
}
