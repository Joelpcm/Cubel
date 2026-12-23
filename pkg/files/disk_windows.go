//go:build windows

package files

import (
	"fmt"
	"syscall"
	"unsafe"
)

// GetDiskSpace returns the total disk space available in bytes for the given path
func GetDiskSpace(path string) (int64, error) {
	total, _, err := diskSpace(path)
	return total, err
}

// GetFreeSpace returns the bytes that can still be written under the given path
func GetFreeSpace(path string) (int64, error) {
	_, free, err := diskSpace(path)
	return free, err
}

// CopyOwner does nothing on Windows, where new files inherit their permissions
func CopyOwner(reference, tree string) error {
	return nil
}

func diskSpace(path string) (total int64, free int64, err error) {
	kernel32 := syscall.NewLazyDLL("kernel32.dll")
	getDiskFreeSpaceEx := kernel32.NewProc("GetDiskFreeSpaceExW")

	var freeBytesAvailable, totalNumberOfBytes, totalNumberOfFreeBytes int64

	pathPtr, err := syscall.UTF16PtrFromString(path)
	if err != nil {
		return 0, 0, fmt.Errorf("failed to convert path to UTF16: %w", err)
	}

	ret, _, err := getDiskFreeSpaceEx.Call(
		uintptr(unsafe.Pointer(pathPtr)),
		uintptr(unsafe.Pointer(&freeBytesAvailable)),
		uintptr(unsafe.Pointer(&totalNumberOfBytes)),
		uintptr(unsafe.Pointer(&totalNumberOfFreeBytes)),
	)

	if ret == 0 {
		return 0, 0, fmt.Errorf("failed to get disk stats for %s: %w", path, err)
	}

	return totalNumberOfBytes, freeBytesAvailable, nil
}
