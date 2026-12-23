package services

import (
	"context"
	"encoding/json"
	"errors"
	"reflect"
	"slices"

	"connectrpc.com/connect"
	"github.com/Joelpcm/cubel/internal/auth"
	"github.com/Joelpcm/cubel/internal/docker"
	"github.com/Joelpcm/cubel/internal/rbac"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
	"google.golang.org/protobuf/proto"
)

// errHostAccess explains why a user cannot change some Docker options.
var errHostAccess = errors.New("mounting host folders, privileged mode, devices, extra capabilities, security options and host networking give access to the whole machine: only users who can change the panel settings may use them")

// requireHostAccess checks that the user may use container options that reach
// the host. Those are equivalent to being root on it, so being allowed to edit
// a server is not enough.
func requireHostAccess(ctx context.Context, enforcer *rbac.Enforcer) error {
	if enforcer == nil {
		return nil
	}
	user := auth.GetUserFromContext(ctx)
	if user == nil {
		return connect.NewError(connect.CodePermissionDenied, errHostAccess)
	}
	allowed, err := enforcer.Enforce(user.Roles, rbac.ResourceSettings, rbac.ActionUpdate, "*")
	if err != nil {
		return connect.NewError(connect.CodeInternal, err)
	}
	if !allowed {
		return connect.NewError(connect.CodePermissionDenied, errHostAccess)
	}
	return nil
}

// grantsHostAccess reports whether the new overrides reach the host in a way
// the current ones do not. Keeping or removing what an administrator set is fine.
func grantsHostAccess(current, updated *v1.DockerOverrides) bool {
	if updated == nil {
		return false
	}
	if updated.GetPrivileged() && !current.GetPrivileged() {
		return true
	}
	switch mode := updated.GetNetworkMode(); mode {
	case "", "bridge", "none", current.GetNetworkMode():
	default:
		return true
	}
	if addsAny(current.GetCapAdd(), updated.GetCapAdd()) ||
		addsAny(current.GetDevices(), updated.GetDevices()) ||
		addsAny(current.GetSecurityOpt(), updated.GetSecurityOpt()) {
		return true
	}
	for _, volume := range updated.GetVolumes() {
		if !slices.ContainsFunc(current.GetVolumes(), func(v *v1.VolumeMount) bool { return proto.Equal(v, volume) }) {
			return true
		}
	}
	return false
}

func addsAny(current, updated []string) bool {
	return slices.ContainsFunc(updated, func(v string) bool { return !slices.Contains(current, v) })
}

// sameVolumes compares two module volume configurations. Anything that cannot
// be read counts as different.
func sameVolumes(a, b string) bool {
	if a == b {
		return true
	}
	parse := func(raw string) ([]docker.ModuleVolumeMount, error) {
		volumes := []docker.ModuleVolumeMount{}
		if raw == "" {
			return volumes, nil
		}
		err := json.Unmarshal([]byte(raw), &volumes)
		return volumes, err
	}
	first, errA := parse(a)
	second, errB := parse(b)
	if errA != nil || errB != nil {
		return false
	}
	return (len(first) == 0 && len(second) == 0) || reflect.DeepEqual(first, second)
}
