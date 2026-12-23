package services

import (
	"context"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"time"

	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/operation"
)

// Some modpacks say that a mod is only for the client when others need it on
// the server too. The installer believes them and the server cannot start:
// Prominence II, for example, leaves out Athena, which Chipped requires. Here
// the names of the missing mods are read from the log and added.

// Each round can uncover the needs of the mods added in the previous one
const maxRepairRounds = 5

var missingMod = []*regexp.Regexp{
	// Fabric and Quilt: "requires version 3.1.1 or later of athena, which is missing!"
	regexp.MustCompile(`requires [^\n]*? of (?:mod )?'?([a-z][a-z0-9_-]{1,63})'?(?: \([^)\n]*\))?, which is missing!`),
	// Forge and NeoForge: "Mod ID: 'athena', ... Actual version: '[MISSING]'"
	regexp.MustCompile(`Mod ID: '([a-z][a-z0-9_]{1,63})'[^\n]*Actual version: '\[MISSING\]'`),
}

// Part of the game or the loader: never a file of the modpack
var notMods = []string{"minecraft", "java", "fabricloader", "fabric-loader", "quilt_loader", "forge", "neoforge"}

// missingMods returns the mods that a log says are missing.
func missingMods(log string) []string {
	var found []string
	for _, pattern := range missingMod {
		for _, m := range pattern.FindAllStringSubmatch(log, -1) {
			if !slices.Contains(found, m[1]) && !slices.Contains(notMods, m[1]) {
				found = append(found, m[1])
			}
		}
	}
	return found
}

// addForcedMods adds mods to the list of files to install whatever the modpack
// says. Returns the ones that were not in it.
func addForcedMods(config *storage.ServerConfig, mods []string) []string {
	forced := strings.FieldsFunc(deref(config.ModrinthForceIncludeFiles), func(r rune) bool { return r == ',' || r == '\n' })
	for i := range forced {
		forced[i] = strings.TrimSpace(forced[i])
	}
	var added []string
	for _, mod := range mods {
		if slices.Contains(forced, mod) {
			continue
		}
		added = append(added, mod)
		forced = append(forced, mod)
		// Files are matched by name, where these are often interchanged
		if dashed := strings.ReplaceAll(mod, "_", "-"); dashed != mod {
			forced = append(forced, dashed)
		}
	}
	if len(added) > 0 {
		list := strings.Join(forced, ",")
		config.ModrinthForceIncludeFiles = &list
	}
	return added
}

func addedNotes(mods []string) string {
	return fmt.Sprintf("Added %s: the modpack leaves it out of the server, but other mods need it.", strings.Join(mods, ", "))
}

// addMissingMods reads why a stopped server crashed and installs the mods it
// was missing. Returns nothing if that was not the problem.
func (s *ServerService) addMissingMods(ctx context.Context, op *operation.Handle, serverID string) ([]string, error) {
	server, err := s.store.GetServer(ctx, serverID)
	if err != nil || server.ModLoader != storage.ModLoaderModrinth {
		return nil, err
	}
	log, err := s.docker.RecentLogs(ctx, server.ContainerID, 1000)
	if err != nil {
		return nil, err
	}
	config, err := s.store.GetServerConfig(ctx, serverID)
	if err != nil {
		return nil, err
	}
	added := addForcedMods(config, missingMods(log))
	if len(added) == 0 {
		return nil, nil
	}

	op.Stage(fmt.Sprintf("Adding %s, which the modpack had left out", strings.Join(added, ", ")))
	s.log.Info("Server %s is missing mods that its modpack leaves out: adding %s", server.Name, strings.Join(added, ", "))
	if err := s.saveAndRecreate(ctx, server, config); err != nil {
		return added, err
	}
	// Otherwise the installer sees the same version and does nothing. Only this
	// time: it downloads the whole modpack again
	synchronize := true
	setup := *config
	setup.ModrinthForceSynchronize = &synchronize
	if err := s.docker.RunSetup(ctx, server, &setup); err != nil {
		return added, fmt.Errorf("failed to add %s: %w", strings.Join(added, ", "), err)
	}
	return added, nil
}

// waitRepairing waits for a server to start, adding the mods it is missing.
func (s *ServerService) waitRepairing(ctx context.Context, op *operation.Handle, serverID string) (added []string, err error) {
	for range maxRepairRounds {
		err := s.waitUntilReady(ctx, serverID)
		if err == nil {
			return added, nil
		}
		more, repairErr := s.addMissingMods(ctx, op, serverID)
		if repairErr != nil {
			return added, repairErr
		}
		if len(more) == 0 {
			return added, err
		}
		added = append(added, more...)
		op.Stage("Starting the server")
		if err := s.startAfterOperation(ctx, serverID); err != nil {
			return added, err
		}
	}
	return added, s.waitUntilReady(ctx, serverID)
}

// repairPackOnCrash watches a modpack server that has just been started. If it
// crashes because of missing mods, it adds them. Any other crash is left alone.
func (s *ServerService) repairPackOnCrash(serverID string) {
	ctx, cancel := context.WithTimeout(context.Background(), operationTimeout)
	defer cancel()

	server, err := s.store.GetServer(ctx, serverID)
	if err != nil || server.ModLoader != storage.ModLoaderModrinth || server.ContainerID == "" {
		return
	}
	containerID := server.ContainerID
	ticker := time.NewTicker(5 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
		// Operations take care of the servers they start
		if op, ok := s.operations.Get(serverID); ok && op.Running && op.Kind != operation.KindBackup {
			return
		}
		restarts, err := s.docker.RestartCount(ctx, containerID)
		if err != nil {
			return // Stopped and replaced by another one
		}
		if restarts > 0 {
			break
		}
		if status, err := s.docker.GetContainerStatus(ctx, containerID); err != nil || status == storage.StatusRunning || status == storage.StatusStopped {
			return
		}
	}

	log, err := s.docker.RecentLogs(ctx, containerID, 1000)
	if err != nil {
		return
	}
	config, err := s.store.GetServerConfig(ctx, serverID)
	if err != nil || len(addForcedMods(config, missingMods(log))) == 0 {
		return
	}
	s.runOperation(server, operation.KindModpackRepair, true, func(ctx context.Context, op *operation.Handle) error {
		if _, err := s.stopForOperation(ctx, op, serverID); err != nil {
			return err
		}
		added, err := s.addMissingMods(ctx, op, serverID)
		if err != nil {
			return err
		}
		op.Stage("Starting the server")
		if err := s.startAfterOperation(ctx, serverID); err != nil {
			return err
		}
		op.Unlock()
		more, err := s.waitRepairing(ctx, op, serverID)
		op.SetNotes(addedNotes(append(added, more...)))
		return err
	})
}
