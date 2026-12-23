package scheduler

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"github.com/Joelpcm/cubel/internal/backup"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/operation"
)

// BackupTaskConfig represents configuration for backup tasks
type BackupTaskConfig struct {
	BackupName    string   `json:"backup_name"`
	Paths         []string `json:"paths"`
	Compress      bool     `json:"compress"`
	RetentionDays int      `json:"retention_days"`
	MaxBackups    int      `json:"max_backups"`
	MinBackups    int      `json:"min_backups"`
}

// Archives server data into the configured backup directory and removes the
// backups of this task that its retention settings no longer keep.
func (s *Scheduler) executeBackupTask(ctx context.Context, server *storage.Server, task *storage.ScheduledTask) (output string, err error) {
	var config BackupTaskConfig
	if task.Config != "" {
		if err := json.Unmarshal([]byte(task.Config), &config); err != nil {
			return "", fmt.Errorf("invalid backup config: %w", err)
		}
	}

	op, err := s.operations.Begin(server.ID, operation.KindBackup, false)
	if err != nil {
		return "", err
	}
	op.Stage("Creating the backup")
	defer func() { op.Finish(err) }()

	name := config.BackupName
	if name == "" {
		name = task.Name
	}
	scope := backup.ScopeCustom
	if len(config.Paths) == 0 {
		scope = backup.ScopeWorld
	}

	start := time.Now()
	result, err := s.backups.Create(ctx, server, backup.Options{
		Name:     name,
		Scope:    scope,
		Paths:    config.Paths,
		Compress: config.Compress,
		Reason:   backup.ReasonScheduled,
	})
	if err != nil {
		return "", err
	}
	op.SetBackup(result.Name)

	pruned, pruneErr := s.backups.Prune(server, name, config.RetentionDays, config.MinBackups, config.MaxBackups)

	output = fmt.Sprintf("backup created: %s (%d files, %s, took %s)",
		result.Name, result.Files, result.FormatSize(), time.Since(start).Round(time.Millisecond))
	if len(result.Missing) > 0 {
		output += fmt.Sprintf("; skipped missing paths: %s", strings.Join(result.Missing, ", "))
	}
	if pruned > 0 {
		output += fmt.Sprintf("; pruned %d old backup(s)", pruned)
	}
	if pruneErr != nil {
		output += fmt.Sprintf("; prune warning: %v", pruneErr)
	}
	return output, nil
}
