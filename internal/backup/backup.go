// Package backup creates, lists and restores the backups of the servers.
package backup

import (
	"archive/zip"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"time"

	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/pkg/files"
	"github.com/Joelpcm/cubel/pkg/logger"
)

// Scope tells what a backup contains.
type Scope string

// Scopes
const (
	ScopeUnknown Scope = ""
	ScopeWorld   Scope = "world"
	ScopeFull    Scope = "full"
	ScopeCustom  Scope = "custom"
)

// Reasons to make a backup. They also name the files of automatic ones.
const (
	ReasonManual        = "manual"
	ReasonScheduled     = "scheduled"
	ReasonBeforeUpdate  = "before-update"
	ReasonBeforeRestore = "before-restore"
)

// How many automatic backups of each reason are kept per server
const automaticBackupsKept = 3

const timestampFormat = "20060102-150405"

// CommandSender runs console commands on a server.
type CommandSender interface {
	SendCommand(ctx context.Context, serverID string, command string) (string, error)
	SendCommands(ctx context.Context, serverID string, commands []string, timeout time.Duration) ([]string, error)
}

// Metadata is stored in the comment of the zip file.
type Metadata struct {
	Scope          Scope       `json:"scope"`
	Reason         string      `json:"reason"`
	ModpackVersion string      `json:"modpack_version,omitempty"`
	Server         ServerState `json:"server"`
}

// Info describes a backup file.
type Info struct {
	Name      string
	Path      string
	Size      int64
	CreatedAt time.Time
	Metadata
}

// Options for a new backup.
type Options struct {
	Name     string // File name prefix, the reason when empty
	Scope    Scope
	Paths    []string // The world folders when empty. Ignored by ScopeFull
	Compress bool
	Reason   string

	// Readable version of the installed modpack, if any
	ModpackVersion string
}

// Result of creating a backup.
type Result struct {
	Info
	Files   int
	Missing []string // Requested paths that do not exist
}

// Manager stores backups in a directory, one folder per server.
type Manager struct {
	dir    string
	store  *storage.Store
	sender CommandSender
	log    *logger.Logger
}

// NewManager creates a backup manager.
func NewManager(dir string, store *storage.Store, sender CommandSender, log *logger.Logger) *Manager {
	return &Manager{dir: dir, store: store, sender: sender, log: log}
}

// serverDir is where the backups of a server are: named after its data
// directory, which is unique.
func (m *Manager) serverDir(server *storage.Server) (string, error) {
	if m.dir == "" {
		return "", errors.New("backup directory is not configured")
	}
	if server.DataPath == "" {
		return "", errors.New("server has no data directory")
	}
	return filepath.Join(m.dir, filepath.Base(server.DataPath)), nil
}

// Create archives a server. If it is running, world saves are flushed and
// paused meanwhile so the files are consistent.
func (m *Manager) Create(ctx context.Context, server *storage.Server, opts Options) (*Result, error) {
	dir, err := m.serverDir(server)
	if err != nil {
		return nil, err
	}

	result := &Result{}
	var paths []string
	switch opts.Scope {
	case ScopeFull:
		paths, err = fullBackupPaths(server.DataPath)
	default:
		paths, result.Missing, err = resolvePaths(server.DataPath, opts.Paths)
	}
	if err != nil {
		return nil, err
	}

	if err := os.MkdirAll(dir, 0755); err != nil {
		return nil, fmt.Errorf("failed to create backup directory: %w", err)
	}
	var size int64
	for _, p := range paths {
		n, _ := files.CalculateDirSize(filepath.Join(server.DataPath, p))
		size += n
	}
	if err := checkFreeSpace(dir, size); err != nil {
		return nil, err
	}

	meta := Metadata{Scope: opts.Scope, Reason: opts.Reason, ModpackVersion: opts.ModpackVersion}
	if config, err := m.store.GetServerConfig(ctx, server.ID); err == nil {
		meta.Server = CaptureState(server, config)
	}
	comment, err := json.Marshal(meta)
	if err != nil {
		return nil, err
	}

	prefix := opts.Name
	if prefix == "" {
		prefix = opts.Reason
	}
	now := time.Now()
	name, err := freeName(dir, files.SanitizePathName(prefix), now)
	if err != nil {
		return nil, err
	}
	dest := filepath.Join(dir, name)

	resume := m.pauseWorldSaves(ctx, server)
	defer resume()

	// The file only gets its final name once it is complete
	partial := dest + ".partial"
	count, err := files.CreateZipArchive(paths, server.DataPath, partial, files.ZipOptions{
		Compress: opts.Compress,
		Comment:  string(comment),
		Context:  ctx,
	})
	if err != nil {
		return nil, fmt.Errorf("failed to create backup: %w", err)
	}
	if err := os.Rename(partial, dest); err != nil {
		os.Remove(partial)
		return nil, fmt.Errorf("failed to create backup: %w", err)
	}

	result.Files = count
	result.Info = Info{Name: name, Path: dest, CreatedAt: now, Metadata: meta}
	if info, err := os.Stat(dest); err == nil {
		result.Size = info.Size()
	}

	return result, nil
}

// CreateBeforeRestore backs up what restoring a backup is going to replace.
// Returns nil when there is nothing to lose.
func (m *Manager) CreateBeforeRestore(ctx context.Context, server *storage.Server, info *Info, modpackVersion string) (*Result, error) {
	opts := Options{Scope: info.Scope, Compress: true, Reason: ReasonBeforeRestore, ModpackVersion: modpackVersion}
	switch info.Scope {
	case ScopeFull:
		if _, err := fullBackupPaths(server.DataPath); err != nil {
			return nil, nil
		}
	default:
		// Replace the same paths, whatever they are called
		roots, err := backupRoots(info.Path)
		if err != nil {
			return nil, err
		}
		if opts.Scope == ScopeUnknown {
			opts.Scope = ScopeCustom
		}
		for _, root := range roots {
			if _, err := os.Lstat(filepath.Join(server.DataPath, filepath.FromSlash(root))); err == nil {
				opts.Paths = append(opts.Paths, root)
			}
		}
		if len(opts.Paths) == 0 {
			return nil, nil
		}
	}
	return m.Create(ctx, server, opts)
}

// PruneAutomatic removes the oldest backups that Cubel made by itself.
func (m *Manager) PruneAutomatic(server *storage.Server, reason string) {
	if _, err := m.Prune(server, reason, 0, 0, automaticBackupsKept); err != nil {
		m.log.Warn("Failed to remove old backups of %s: %v", server.Name, err)
	}
}

func freeName(dir, prefix string, now time.Time) (string, error) {
	base := prefix + "_" + now.UTC().Format(timestampFormat)
	for i := 1; i < 100; i++ {
		name := base + ".zip"
		if i > 1 {
			name = fmt.Sprintf("%s-%d.zip", base, i)
		}
		if _, err := os.Lstat(filepath.Join(dir, name)); errors.Is(err, fs.ErrNotExist) {
			return name, nil
		}
	}
	return "", errors.New("failed to find a free name for the backup")
}

// List returns the backups of a server, newest first.
func (m *Manager) List(server *storage.Server) ([]Info, error) {
	dir, err := m.serverDir(server)
	if err != nil {
		return nil, err
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("failed to read backup directory: %w", err)
	}

	var backups []Info
	for _, entry := range entries {
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".zip") {
			continue
		}
		info, err := m.Get(server, entry.Name())
		if err != nil {
			continue
		}
		backups = append(backups, *info)
	}
	sort.Slice(backups, func(i, j int) bool {
		return backups[i].CreatedAt.After(backups[j].CreatedAt)
	})
	return backups, nil
}

// Get returns a backup by file name.
func (m *Manager) Get(server *storage.Server, name string) (*Info, error) {
	dir, err := m.serverDir(server)
	if err != nil {
		return nil, err
	}
	if name == "" || filepath.Base(name) != name || strings.ContainsAny(name, `/\`) || !strings.HasSuffix(name, ".zip") {
		return nil, errors.New("invalid backup name")
	}
	file := filepath.Join(dir, name)
	stat, err := os.Lstat(file)
	if err != nil || !stat.Mode().IsRegular() {
		return nil, errors.New("backup not found")
	}

	info := &Info{Name: name, Path: file, Size: stat.Size(), CreatedAt: stat.ModTime()}
	info.Metadata = ReadMetadata(file)
	return info, nil
}

// ReadMetadata returns what a backup says about itself. It is empty for the
// backups of older versions and for any other archive.
func ReadMetadata(file string) Metadata {
	var meta Metadata
	if zr, err := zip.OpenReader(file); err == nil {
		json.Unmarshal([]byte(zr.Comment), &meta)
		zr.Close()
	}
	return meta
}

// Delete removes a backup.
func (m *Manager) Delete(server *storage.Server, name string) error {
	info, err := m.Get(server, name)
	if err != nil {
		return err
	}
	return os.Remove(info.Path)
}

// Restore replaces the files of a stopped server with those of a backup.
// Returns the number of files restored.
func (m *Manager) Restore(server *storage.Server, info *Info) (int, error) {
	return restoreArchive(info.Path, server.DataPath, info.Scope == ScopeFull)
}

// resolvePaths validates the requested paths against the server directory and
// returns the ones to archive plus any that do not exist. An empty request
// means the world directory.
func resolvePaths(dataPath string, requested []string) (paths []string, missing []string, err error) {
	cleaned := make([]string, 0, len(requested))
	for _, p := range requested {
		rel := filepath.Clean(strings.TrimSpace(p))
		if rel == "" || rel == "." {
			continue
		}
		if !filepath.IsLocal(rel) {
			return nil, nil, fmt.Errorf("invalid backup path %q: must be relative to the server directory", p)
		}
		cleaned = append(cleaned, rel)
	}

	if len(cleaned) == 0 {
		// Default backup: archive the server's world directory and any dimension siblings
		worldDirs, err := files.FindWorldDirs(dataPath)
		if err != nil {
			return nil, nil, fmt.Errorf("no world directory found to back up (configure explicit paths for a custom layout): %w", err)
		}
		for _, dir := range worldDirs {
			rel, err := filepath.Rel(dataPath, dir)
			if err != nil {
				return nil, nil, fmt.Errorf("failed to resolve world directory: %w", err)
			}
			paths = append(paths, rel)
		}
		return paths, nil, nil
	}

	for _, rel := range cleaned {
		if _, err := os.Stat(filepath.Join(dataPath, rel)); err != nil {
			missing = append(missing, rel)
			continue
		}
		paths = append(paths, rel)
	}
	if len(paths) == 0 {
		return nil, nil, fmt.Errorf("none of the configured backup paths exist in the server directory")
	}
	return paths, missing, nil
}

// pauseWorldSaves disables auto-saving and flushes pending world writes. The
// returned function enables saving again; it is safe to call in any case.
func (m *Manager) pauseWorldSaves(ctx context.Context, server *storage.Server) func() {
	if server.Status != storage.StatusRunning || server.ContainerID == "" || m.sender == nil {
		return func() {}
	}

	if _, err := m.sender.SendCommand(ctx, server.ID, "save-off"); err != nil {
		m.log.Warn("Backup: failed to disable world saves on server %s (continuing anyway): %v", server.Name, err)
		return func() {}
	}

	// It answers when everything is on disk, which takes a while in big worlds
	if _, err := m.sender.SendCommands(ctx, server.ID, []string{"save-all flush"}, 5*time.Minute); err != nil {
		m.log.Warn("Backup: failed to flush world saves on server %s: %v", server.Name, err)
	} else {
		// Give the server a moment to finish writing chunks to disk
		select {
		case <-ctx.Done():
		case <-time.After(3 * time.Second):
		}
	}

	return func() {
		// Use a fresh context so saves are re-enabled even if the backup was cancelled or timed out
		resumeCtx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		if _, err := m.sender.SendCommand(resumeCtx, server.ID, "save-on"); err != nil {
			m.log.Error("Backup: failed to re-enable world saves on server %s: %v", server.Name, err)
		}
	}
}

// What follows the prefix in the file name of a backup
var backupSuffix = regexp.MustCompile(`^_\d{8}-\d{6}(-\d+)?\.zip$`)

// Prune removes old backups with the given name, keeping at most maxBackups
// (0 = unlimited) and dropping any older than retentionDays. Expiry by age
// always keeps the newest minBackups, and at least one; maxBackups is a hard cap.
func (m *Manager) Prune(server *storage.Server, name string, retentionDays, minBackups, maxBackups int) (int, error) {
	dir, err := m.serverDir(server)
	if err != nil {
		return 0, err
	}
	return prune(dir, files.SanitizePathName(name), retentionDays, minBackups, maxBackups)
}

func prune(dir, prefix string, retentionDays, minBackups, maxBackups int) (int, error) {
	if retentionDays <= 0 && maxBackups <= 0 {
		return 0, nil
	}

	entries, err := os.ReadDir(dir)
	if err != nil {
		return 0, fmt.Errorf("failed to read backup directory: %w", err)
	}

	type backupFile struct {
		name    string
		modTime time.Time
	}
	var backups []backupFile
	for _, entry := range entries {
		rest, ok := strings.CutPrefix(entry.Name(), prefix)
		if entry.IsDir() || !ok || !backupSuffix.MatchString(rest) {
			continue
		}
		info, err := entry.Info()
		if err != nil {
			continue
		}
		backups = append(backups, backupFile{name: entry.Name(), modTime: info.ModTime()})
	}

	// Newest first
	sort.Slice(backups, func(i, j int) bool {
		return backups[i].modTime.After(backups[j].modTime)
	})

	toDelete := make(map[string]bool)
	if maxBackups > 0 {
		for _, b := range backups[min(maxBackups, len(backups)):] {
			toDelete[b.name] = true
		}
	}
	if retentionDays > 0 {
		cutoff := time.Now().AddDate(0, 0, -retentionDays)
		// Keep the newest minBackups regardless of age (always at least the most recent backup)
		protected := max(minBackups, 1)
		for _, b := range backups[min(protected, len(backups)):] {
			if b.modTime.Before(cutoff) {
				toDelete[b.name] = true
			}
		}
	}

	pruned := 0
	var firstErr error
	for name := range toDelete {
		if err := os.Remove(filepath.Join(dir, name)); err != nil {
			if firstErr == nil {
				firstErr = err
			}
			continue
		}
		pruned++
	}
	return pruned, firstErr
}

func formatBytes(size int64) string {
	const unit = 1024
	if size < unit {
		return fmt.Sprintf("%d B", size)
	}
	div, exp := int64(unit), 0
	for n := size / unit; n >= unit; n /= unit {
		div *= unit
		exp++
	}
	return fmt.Sprintf("%.1f %ciB", float64(size)/float64(div), "KMGTPE"[exp])
}

// FormatSize returns the size of a backup in readable units.
func (i Info) FormatSize() string {
	return formatBytes(i.Size)
}
