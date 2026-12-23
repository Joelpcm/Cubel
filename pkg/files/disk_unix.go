//go:build !windows

package files

import (
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"syscall"
)

// GetDiskSpace returns the total disk space available in bytes for the given path
func GetDiskSpace(path string) (int64, error) {
	var stat syscall.Statfs_t

	if err := syscall.Statfs(path, &stat); err != nil {
		return 0, fmt.Errorf("failed to get disk stats for %s: %w", path, err)
	}

	// Total space = block size * total blocks
	totalSpace := int64(stat.Blocks) * int64(stat.Bsize)

	return totalSpace, nil
}

// GetFreeSpace returns the bytes that can still be written under the given path
func GetFreeSpace(path string) (int64, error) {
	var stat syscall.Statfs_t
	if err := syscall.Statfs(path, &stat); err != nil {
		return 0, fmt.Errorf("failed to get disk stats for %s: %w", path, err)
	}
	return int64(stat.Bavail) * int64(stat.Bsize), nil
}

// CopyOwner gives a whole directory tree the owner of the reference path
func CopyOwner(reference, tree string) error {
	info, err := os.Stat(reference)
	if err != nil {
		return err
	}
	owner, ok := info.Sys().(*syscall.Stat_t)
	if !ok || (int(owner.Uid) == os.Getuid() && int(owner.Gid) == os.Getgid()) {
		return nil
	}
	return filepath.WalkDir(tree, func(path string, _ fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		return os.Lchown(path, int(owner.Uid), int(owner.Gid))
	})
}
