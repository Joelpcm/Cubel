package services

import (
	"context"
	"errors"
	"fmt"
	"time"

	"connectrpc.com/connect"
	"github.com/Joelpcm/cubel/internal/backup"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/operation"
	"github.com/Joelpcm/cubel/pkg/download"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
	"github.com/Joelpcm/cubel/pkg/proto/cubel/v1/cubelv1connect"
	"google.golang.org/protobuf/types/known/timestamppb"
)

// Compile-time check that BackupService implements the interface
var _ cubelv1connect.BackupServiceHandler = (*BackupService)(nil)

// BackupService implements the Backup service
type BackupService struct {
	servers   *ServerService
	downloads *download.Manager
}

// NewBackupService creates a new backup service. It relies on the server
// service to stop and start servers.
func NewBackupService(servers *ServerService, downloads *download.Manager) *BackupService {
	return &BackupService{servers: servers, downloads: downloads}
}

func (s *BackupService) find(ctx context.Context, serverID, name string) (*storage.Server, *backup.Info, error) {
	server, err := s.servers.store.GetServer(ctx, serverID)
	if err != nil {
		return nil, nil, connect.NewError(connect.CodeNotFound, errors.New("server not found"))
	}
	if name == "" {
		return server, nil, nil
	}
	info, err := s.servers.backups.Get(server, name)
	if err != nil {
		return nil, nil, connect.NewError(connect.CodeNotFound, err)
	}
	return server, info, nil
}

// ListBackups lists the backups of a server
func (s *BackupService) ListBackups(ctx context.Context, req *connect.Request[v1.ListBackupsRequest]) (*connect.Response[v1.ListBackupsResponse], error) {
	server, _, err := s.find(ctx, req.Msg.ServerId, "")
	if err != nil {
		return nil, err
	}
	backups, err := s.servers.backups.List(server)
	if err != nil {
		return nil, connect.NewError(connect.CodeInternal, err)
	}

	resp := &v1.ListBackupsResponse{}
	for _, b := range backups {
		resp.Backups = append(resp.Backups, &v1.Backup{
			Name:           b.Name,
			Size:           b.Size,
			CreatedAt:      timestamppb.New(b.CreatedAt),
			Scope:          scopeToProto(b.Scope),
			Reason:         b.Reason,
			McVersion:      b.Server.MCVersion,
			ModpackVersion: b.ModpackVersion,
		})
	}
	return connect.NewResponse(resp), nil
}

func scopeToProto(scope backup.Scope) v1.BackupScope {
	switch scope {
	case backup.ScopeWorld:
		return v1.BackupScope_BACKUP_SCOPE_WORLD
	case backup.ScopeFull:
		return v1.BackupScope_BACKUP_SCOPE_FULL
	case backup.ScopeCustom:
		return v1.BackupScope_BACKUP_SCOPE_CUSTOM
	default:
		return v1.BackupScope_BACKUP_SCOPE_UNSPECIFIED
	}
}

// CreateBackup starts a backup in the background
func (s *BackupService) CreateBackup(ctx context.Context, req *connect.Request[v1.CreateBackupRequest]) (*connect.Response[v1.CreateBackupResponse], error) {
	server, _, err := s.find(ctx, req.Msg.ServerId, "")
	if err != nil {
		return nil, err
	}
	scope := backup.ScopeWorld
	if req.Msg.Scope == v1.BackupScope_BACKUP_SCOPE_FULL {
		scope = backup.ScopeFull
	}

	op, err := s.servers.runOperation(server, operation.KindBackup, false, func(ctx context.Context, op *operation.Handle) error {
		op.Stage("Creating the backup")
		result, err := s.servers.backups.Create(ctx, server, backup.Options{
			Scope:          scope,
			Compress:       true,
			Reason:         backup.ReasonManual,
			ModpackVersion: s.servers.installedPackLabel(ctx, server),
		})
		if err != nil {
			return err
		}
		op.SetBackup(result.Name)
		return nil
	})
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&v1.CreateBackupResponse{Operation: op}), nil
}

// RestoreBackup starts restoring a backup in the background
func (s *BackupService) RestoreBackup(ctx context.Context, req *connect.Request[v1.RestoreBackupRequest]) (*connect.Response[v1.RestoreBackupResponse], error) {
	msg := req.Msg
	if msg.Name == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("name is required"))
	}
	server, info, err := s.find(ctx, msg.ServerId, msg.Name)
	if err != nil {
		return nil, err
	}

	op, err := s.servers.runOperation(server, operation.KindRestore, true, func(ctx context.Context, op *operation.Handle) error {
		return s.servers.restoreBackup(ctx, op, server.ID, info, !msg.SkipSafetyBackup)
	})
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&v1.RestoreBackupResponse{Operation: op}), nil
}

func (s *ServerService) restoreBackup(ctx context.Context, op *operation.Handle, serverID string, info *backup.Info, safetyBackup bool) error {
	wasRunning, err := s.stopForOperation(ctx, op, serverID)
	if err != nil {
		return err
	}
	server, err := s.store.GetServer(ctx, serverID)
	if err != nil {
		return err
	}

	// Nothing is lost if one of the steps before the end fails: start it again
	restore := func() error {
		if safetyBackup {
			op.Stage("Backing up the current state")
			result, err := s.backups.CreateBeforeRestore(ctx, server, info, s.installedPackLabel(ctx, server))
			if err != nil {
				return fmt.Errorf("failed to back up the current state, nothing was changed: %w", err)
			}
			if result != nil {
				op.SetBackup(result.Name)
			}
		}

		op.Stage("Restoring the files")
		count, err := s.backups.Restore(server, info)
		if err != nil {
			return err
		}
		s.log.Info("Restored %d files of backup %s on server %s", count, info.Name, server.Name)
		return nil
	}
	if err := restore(); err != nil {
		if wasRunning {
			s.startAfterOperation(ctx, serverID)
		}
		return err
	}

	if info.Scope == backup.ScopeFull {
		config, err := s.store.GetServerConfig(ctx, serverID)
		if err != nil {
			return err
		}
		info.Server.Apply(server, config)
		if err := s.saveAndRecreate(ctx, server, config); err != nil {
			return err
		}
	}
	s.backups.PruneAutomatic(server, backup.ReasonBeforeRestore)

	if wasRunning {
		op.Stage("Starting the server")
		return s.startAfterOperation(ctx, serverID)
	}
	return nil
}

// DeleteBackup deletes a backup
func (s *BackupService) DeleteBackup(ctx context.Context, req *connect.Request[v1.DeleteBackupRequest]) (*connect.Response[v1.DeleteBackupResponse], error) {
	server, _, err := s.find(ctx, req.Msg.ServerId, req.Msg.Name)
	if err != nil {
		return nil, err
	}
	if s.servers.operations.Locked(server.ID) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, operation.ErrBusy)
	}
	if err := s.servers.backups.Delete(server, req.Msg.Name); err != nil {
		return nil, connect.NewError(connect.CodeInternal, err)
	}
	return connect.NewResponse(&v1.DeleteBackupResponse{}), nil
}

// InitBackupDownload prepares a backup for download
func (s *BackupService) InitBackupDownload(ctx context.Context, req *connect.Request[v1.InitBackupDownloadRequest]) (*connect.Response[v1.InitBackupDownloadResponse], error) {
	if req.Msg.Name == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("name is required"))
	}
	_, info, err := s.find(ctx, req.Msg.ServerId, req.Msg.Name)
	if err != nil {
		return nil, err
	}
	session := s.downloads.InitSession(info.Path, info.Name, info.Size, false)
	return connect.NewResponse(&v1.InitBackupDownloadResponse{
		SessionId: session.ID,
		Filename:  info.Name,
		TotalSize: info.Size,
	}), nil
}

// ── Operations ─────────────────────────────────────────────────────────

// operationTimeout limits any operation. Big modpacks take a while to install.
const operationTimeout = time.Hour

// runOperation starts a long task on a server and returns immediately.
func (s *ServerService) runOperation(server *storage.Server, kind string, locked bool, run func(context.Context, *operation.Handle) error) (*v1.ServerOperation, error) {
	op, err := s.operations.Begin(server.ID, kind, locked)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, err)
	}

	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), operationTimeout)
		defer cancel()

		var err error
		defer func() {
			if r := recover(); r != nil {
				err = fmt.Errorf("internal error: %v", r)
			}
			if err != nil {
				s.log.Error("Operation %s failed on server %s: %v", kind, server.Name, err)
			}
			op.Finish(err)
		}()
		err = run(ctx, op)
	}()
	return operationToProto(op.Snapshot()), nil
}

func operationToProto(op operation.Operation) *v1.ServerOperation {
	result := &v1.ServerOperation{
		Id:         op.ID,
		Kind:       op.Kind,
		Stage:      op.Stage,
		Running:    op.Running,
		Error:      op.Error,
		BackupName: op.BackupName,
		Notes:      op.Notes,
		StartedAt:  timestamppb.New(op.StartedAt),
	}
	if !op.Running {
		result.FinishedAt = timestamppb.New(op.FinishedAt)
	}
	return result
}

// GetServerOperation returns the running or last operation of a server
func (s *ServerService) GetServerOperation(ctx context.Context, req *connect.Request[v1.GetServerOperationRequest]) (*connect.Response[v1.GetServerOperationResponse], error) {
	resp := &v1.GetServerOperationResponse{}
	if op, ok := s.operations.Get(req.Msg.Id); ok {
		resp.Operation = operationToProto(op)
	}
	return connect.NewResponse(resp), nil
}

// stopForOperation stops a server and reports whether it was running.
func (s *ServerService) stopForOperation(ctx context.Context, op *operation.Handle, serverID string) (bool, error) {
	server, err := s.store.GetServer(ctx, serverID)
	if err != nil {
		return false, err
	}
	if server.ContainerID == "" {
		return false, nil
	}
	status, err := s.docker.GetContainerStatus(ctx, server.ContainerID)
	if err != nil || status == storage.StatusStopped {
		return false, nil
	}

	op.Stage("Stopping the server")
	if _, err := s.StopServer(ctx, connect.NewRequest(&v1.StopServerRequest{Id: serverID})); err != nil {
		return true, err
	}
	if status, err := s.docker.GetContainerStatus(ctx, server.ContainerID); err == nil && status != storage.StatusStopped {
		return true, errors.New("the server did not stop")
	}
	return true, nil
}

func (s *ServerService) startAfterOperation(ctx context.Context, serverID string) error {
	if _, err := s.StartServer(ctx, connect.NewRequest(&v1.StartServerRequest{Id: serverID})); err != nil {
		return fmt.Errorf("failed to start the server: %w", err)
	}
	return nil
}

// saveAndRecreate stores the settings of a stopped server and replaces its
// container, which is where the settings take effect.
func (s *ServerService) saveAndRecreate(ctx context.Context, server *storage.Server, config *storage.ServerConfig) error {
	if err := s.store.SaveServerConfig(ctx, config); err != nil {
		return fmt.Errorf("failed to save the settings: %w", err)
	}
	if err := s.store.UpdateServer(ctx, server); err != nil {
		return fmt.Errorf("failed to save the server: %w", err)
	}
	// Saving the server also updates some of its settings
	config, err := s.store.GetServerConfig(ctx, server.ID)
	if err != nil {
		return err
	}

	result, err := s.docker.RecreateContainer(ctx, server.ContainerID, server, config)
	if err != nil {
		server.ContainerID = ""
		server.Status = storage.StatusStopped
		s.store.UpdateServer(ctx, server)
		return fmt.Errorf("failed to recreate the container: %w", err)
	}
	server.ContainerID = result.NewContainerID
	server.Status = storage.StatusStopped
	return s.store.UpdateServer(ctx, server)
}
