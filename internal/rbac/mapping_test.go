package rbac

import "testing"

func TestServerChanged(t *testing.T) {
	for procedure, want := range map[string]string{
		"/cubel.v1.ServerService/StartServer":        "id",
		"/cubel.v1.ServerService/GetServer":          "",
		"/cubel.v1.ServerService/SendCommand":        "",
		"/cubel.v1.ConfigService/UpdateServerConfig": "server_id",
		"/cubel.v1.FileService/UpdateFile":           "server_id",
		"/cubel.v1.FileService/ListFiles":            "",
		"/cubel.v1.ModService/DeleteMod":             "server_id",
		"/cubel.v1.BackupService/DeleteBackup":       "",
		"/cubel.v1.ServerService/Unknown":            "",
	} {
		if got := ServerChanged(procedure); got != want {
			t.Errorf("%s: got %q, want %q", procedure, got, want)
		}
	}
}
