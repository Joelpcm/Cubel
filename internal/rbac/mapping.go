package rbac

import "strings"

// ProcedurePermission maps an RPC procedure to a resource and action.
type ProcedurePermission struct {
	Resource      string
	Action        string
	ObjectIDField string // Protobuf field name to extract for per-object RBAC (empty = "*")
}

// PublicProcedures lists RPC procedures that require no authentication.
var PublicProcedures = map[string]bool{
	"/cubel.v1.AuthService/GetAuthStatus":   true,
	"/cubel.v1.AuthService/Login":           true,
	"/cubel.v1.AuthService/Register":        true,
	"/cubel.v1.AuthService/GetOIDCLoginURL": true,
	"/cubel.v1.AuthService/ValidateInvite":  true,
	"/cubel.v1.AuthService/UseRecoveryKey":  true,
}

// AuthenticatedOnlyProcedures lists RPC procedures that require authentication
// but no specific resource permission.
var AuthenticatedOnlyProcedures = map[string]bool{
	// AuthService - authenticated user operations
	"/cubel.v1.AuthService/GetCurrentUser": true,
	"/cubel.v1.AuthService/Logout":         true,
	"/cubel.v1.AuthService/ChangePassword": true,
	"/cubel.v1.AuthService/CreateAPIToken": true,
	"/cubel.v1.AuthService/ListAPITokens":  true,
	"/cubel.v1.AuthService/DeleteAPIToken": true,

	// MinecraftService - reference data, no resource ownership
	"/cubel.v1.MinecraftService/GetMinecraftVersions": true,
	"/cubel.v1.MinecraftService/GetModLoaders":        true,
	"/cubel.v1.MinecraftService/GetDockerImages":      true,
}

// ProcedurePermissions maps each RPC procedure path to the resource and action
// required to invoke it, plus an optional ObjectIDField for per-object scoping.
var ProcedurePermissions = map[string]ProcedurePermission{
	// ── ServerService ──────────────────────────────────────────────────
	"/cubel.v1.ServerService/ListServers":          {Resource: ResourceServers, Action: ActionRead},
	"/cubel.v1.ServerService/GetServer":            {Resource: ResourceServers, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ServerService/GetServerLogs":        {Resource: ResourceServers, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ServerService/ClearServerLogs":      {Resource: ResourceServers, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ServerService/GetNextAvailablePort": {Resource: ResourceServers, Action: ActionRead},
	"/cubel.v1.ServerService/CreateServer":         {Resource: ResourceServers, Action: ActionCreate},
	"/cubel.v1.ServerService/UpdateServer":         {Resource: ResourceServers, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ServerService/DeleteServer":         {Resource: ResourceServers, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.ServerService/StartServer":          {Resource: ResourceServers, Action: ActionStart, ObjectIDField: "id"},
	"/cubel.v1.ServerService/StopServer":           {Resource: ResourceServers, Action: ActionStop, ObjectIDField: "id"},
	"/cubel.v1.ServerService/RestartServer":        {Resource: ResourceServers, Action: ActionRestart, ObjectIDField: "id"},
	"/cubel.v1.ServerService/RecreateServer":       {Resource: ResourceServers, Action: ActionRestart, ObjectIDField: "id"},
	"/cubel.v1.ServerService/SendCommand":          {Resource: ResourceServers, Action: ActionCommand, ObjectIDField: "id"},
	"/cubel.v1.ServerService/GetServerModpack":     {Resource: ResourceServers, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ServerService/UpdateServerModpack":  {Resource: ResourceServers, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ServerService/GetServerOperation":   {Resource: ResourceServers, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ServerService/AnalyzeServerImport":  {Resource: ResourceServers, Action: ActionCreate},
	"/cubel.v1.ServerService/DiscardServerImport":  {Resource: ResourceServers, Action: ActionCreate},

	// ── PlayerService ──────────────────────────────────────────────────
	"/cubel.v1.PlayerService/ListPlayers":     {Resource: ResourceServers, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.PlayerService/RunPlayerAction": {Resource: ResourceServers, Action: ActionCommand, ObjectIDField: "server_id"},

	// ── BackupService ──────────────────────────────────────────────────
	"/cubel.v1.BackupService/ListBackups":        {Resource: ResourceBackups, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.BackupService/CreateBackup":       {Resource: ResourceBackups, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.BackupService/RestoreBackup":      {Resource: ResourceBackups, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.BackupService/DeleteBackup":       {Resource: ResourceBackups, Action: ActionDelete, ObjectIDField: "server_id"},
	"/cubel.v1.BackupService/InitBackupDownload": {Resource: ResourceBackups, Action: ActionRead, ObjectIDField: "server_id"},

	// ── AuthService (admin) ───────────────────────────────────────────
	"/cubel.v1.AuthService/GetAuthConfig":      {Resource: ResourceSettings, Action: ActionRead},
	"/cubel.v1.AuthService/UpdateAuthSettings": {Resource: ResourceSettings, Action: ActionUpdate},
	"/cubel.v1.AuthService/CreateInvite":       {Resource: ResourceUsers, Action: ActionCreate},
	"/cubel.v1.AuthService/ListInvites":        {Resource: ResourceUsers, Action: ActionRead},
	"/cubel.v1.AuthService/GetInvite":          {Resource: ResourceUsers, Action: ActionRead},
	"/cubel.v1.AuthService/DeleteInvite":       {Resource: ResourceUsers, Action: ActionDelete},

	// ── ConfigService ──────────────────────────────────────────────────
	"/cubel.v1.ConfigService/GetServerConfig":      {Resource: ResourceServerConfig, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.ConfigService/UpdateServerConfig":   {Resource: ResourceServerConfig, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.ConfigService/GetGlobalSettings":    {Resource: ResourceSettings, Action: ActionRead},
	"/cubel.v1.ConfigService/UpdateGlobalSettings": {Resource: ResourceSettings, Action: ActionUpdate},

	// ── FileService ────────────────────────────────────────────────────
	"/cubel.v1.FileService/ListFiles":           {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/GetFile":             {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/SaveUploadedFile":    {Resource: ResourceFiles, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/UpdateFile":          {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/DeleteFile":          {Resource: ResourceFiles, Action: ActionDelete, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/RenameFile":          {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/ExtractArchive":      {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/CreateFolder":        {Resource: ResourceFiles, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/MoveFile":            {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/CopyFile":            {Resource: ResourceFiles, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/CreateArchive":       {Resource: ResourceFiles, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/DownloadArchive":     {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/InitFileDownload":    {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/GetExtractionStatus": {Resource: ResourceFiles, Action: ActionRead},
	"/cubel.v1.FileService/ListKeptSettings":    {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/KeepSetting":         {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/ForgetSetting":       {Resource: ResourceFiles, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/ListSettingsFiles":   {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.FileService/ListFileSettings":    {Resource: ResourceFiles, Action: ActionRead, ObjectIDField: "server_id"},

	// ── ModService ─────────────────────────────────────────────────────
	"/cubel.v1.ModService/ListMods":          {Resource: ResourceMods, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.ModService/GetMod":            {Resource: ResourceMods, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.ModService/ImportUploadedMod": {Resource: ResourceMods, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.ModService/UpdateMod":         {Resource: ResourceMods, Action: ActionUpdate, ObjectIDField: "server_id"},
	"/cubel.v1.ModService/DeleteMod":         {Resource: ResourceMods, Action: ActionDelete, ObjectIDField: "server_id"},

	// ── ModpackService ─────────────────────────────────────────────────
	"/cubel.v1.ModpackService/SearchModpacks":        {Resource: ResourceModpacks, Action: ActionRead},
	"/cubel.v1.ModpackService/GetModpack":            {Resource: ResourceModpacks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/GetModpackBySlug":      {Resource: ResourceModpacks, Action: ActionRead},
	"/cubel.v1.ModpackService/GetModpackByURL":       {Resource: ResourceModpacks, Action: ActionRead},
	"/cubel.v1.ModpackService/SyncModpacks":          {Resource: ResourceModpacks, Action: ActionCreate},
	"/cubel.v1.ModpackService/ImportUploadedModpack": {Resource: ResourceModpacks, Action: ActionCreate},
	"/cubel.v1.ModpackService/DeleteModpack":         {Resource: ResourceModpacks, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/ToggleFavorite":        {Resource: ResourceModpacks, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/ListFavorites":         {Resource: ResourceModpacks, Action: ActionRead},
	"/cubel.v1.ModpackService/GetIndexerStatus":      {Resource: ResourceModpacks, Action: ActionRead},
	"/cubel.v1.ModpackService/GetModpackConfig":      {Resource: ResourceModpacks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/GetModpackFiles":       {Resource: ResourceModpacks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/GetModpackVersions":    {Resource: ResourceModpacks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModpackService/SyncModpackFiles":      {Resource: ResourceModpacks, Action: ActionUpdate, ObjectIDField: "id"},

	// ── ModuleService ──────────────────────────────────────────────────
	"/cubel.v1.ModuleService/ListModuleTemplates":        {Resource: ResourceModuleTemplates, Action: ActionRead},
	"/cubel.v1.ModuleService/GetModuleTemplate":          {Resource: ResourceModuleTemplates, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/CreateModuleTemplate":       {Resource: ResourceModuleTemplates, Action: ActionCreate},
	"/cubel.v1.ModuleService/UpdateModuleTemplate":       {Resource: ResourceModuleTemplates, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/DeleteModuleTemplate":       {Resource: ResourceModuleTemplates, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/ListModules":                {Resource: ResourceModules, Action: ActionRead},
	"/cubel.v1.ModuleService/GetModule":                  {Resource: ResourceModules, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/CreateModule":               {Resource: ResourceModules, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.ModuleService/UpdateModule":               {Resource: ResourceModules, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/DeleteModule":               {Resource: ResourceModules, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/StartModule":                {Resource: ResourceModules, Action: ActionStart, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/StopModule":                 {Resource: ResourceModules, Action: ActionStop, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/RestartModule":              {Resource: ResourceModules, Action: ActionRestart, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/RecreateModule":             {Resource: ResourceModules, Action: ActionRestart, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/GetModuleLogs":              {Resource: ResourceModules, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.ModuleService/GetNextAvailableModulePort": {Resource: ResourceModules, Action: ActionRead},
	"/cubel.v1.ModuleService/GetAvailableAliases":        {Resource: ResourceModules, Action: ActionRead},
	"/cubel.v1.ModuleService/GetResolvedAliases":         {Resource: ResourceModules, Action: ActionRead},

	// ── ProxyService ───────────────────────────────────────────────────
	"/cubel.v1.ProxyService/GetProxyRoutes":      {Resource: ResourceProxy, Action: ActionRead},
	"/cubel.v1.ProxyService/GetProxyStatus":      {Resource: ResourceProxy, Action: ActionRead},
	"/cubel.v1.ProxyService/UpdateProxyConfig":   {Resource: ResourceProxy, Action: ActionUpdate},
	"/cubel.v1.ProxyService/GetProxyListeners":   {Resource: ResourceProxy, Action: ActionRead},
	"/cubel.v1.ProxyService/CreateProxyListener": {Resource: ResourceProxy, Action: ActionCreate},
	"/cubel.v1.ProxyService/UpdateProxyListener": {Resource: ResourceProxy, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.ProxyService/DeleteProxyListener": {Resource: ResourceProxy, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.ProxyService/GetServerRouting":    {Resource: ResourceProxy, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.ProxyService/UpdateServerRouting": {Resource: ResourceProxy, Action: ActionUpdate, ObjectIDField: "server_id"},

	// ── TaskService ────────────────────────────────────────────────────
	"/cubel.v1.TaskService/ListTasks":            {Resource: ResourceTasks, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.TaskService/GetTask":              {Resource: ResourceTasks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.TaskService/CreateTask":           {Resource: ResourceTasks, Action: ActionCreate, ObjectIDField: "server_id"},
	"/cubel.v1.TaskService/UpdateTask":           {Resource: ResourceTasks, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.TaskService/DeleteTask":           {Resource: ResourceTasks, Action: ActionDelete, ObjectIDField: "id"},
	"/cubel.v1.TaskService/ToggleTask":           {Resource: ResourceTasks, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.TaskService/TriggerTask":          {Resource: ResourceTasks, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.TaskService/ListTaskExecutions":   {Resource: ResourceTasks, Action: ActionRead, ObjectIDField: "task_id"},
	"/cubel.v1.TaskService/ListServerExecutions": {Resource: ResourceTasks, Action: ActionRead, ObjectIDField: "server_id"},
	"/cubel.v1.TaskService/GetTaskExecution":     {Resource: ResourceTasks, Action: ActionRead, ObjectIDField: "id"},
	"/cubel.v1.TaskService/CancelExecution":      {Resource: ResourceTasks, Action: ActionUpdate, ObjectIDField: "id"},
	"/cubel.v1.TaskService/GetSchedulerStatus":   {Resource: ResourceTasks, Action: ActionRead},

	// ── UserService ────────────────────────────────────────────────────
	"/cubel.v1.UserService/ListUsers":  {Resource: ResourceUsers, Action: ActionRead},
	"/cubel.v1.UserService/GetUser":    {Resource: ResourceUsers, Action: ActionRead},
	"/cubel.v1.UserService/CreateUser": {Resource: ResourceUsers, Action: ActionCreate},
	"/cubel.v1.UserService/UpdateUser": {Resource: ResourceUsers, Action: ActionUpdate},
	"/cubel.v1.UserService/DeleteUser": {Resource: ResourceUsers, Action: ActionDelete},

	// ── RoleService ────────────────────────────────────────────────────
	"/cubel.v1.RoleService/ListRoles":           {Resource: ResourceRoles, Action: ActionRead},
	"/cubel.v1.RoleService/GetRole":             {Resource: ResourceRoles, Action: ActionRead},
	"/cubel.v1.RoleService/CreateRole":          {Resource: ResourceRoles, Action: ActionCreate},
	"/cubel.v1.RoleService/UpdateRole":          {Resource: ResourceRoles, Action: ActionUpdate},
	"/cubel.v1.RoleService/DeleteRole":          {Resource: ResourceRoles, Action: ActionDelete},
	"/cubel.v1.RoleService/GetPermissionMatrix": {Resource: ResourceRoles, Action: ActionRead},
	"/cubel.v1.RoleService/UpdatePermissions":   {Resource: ResourceRoles, Action: ActionUpdate},
	"/cubel.v1.RoleService/AssignRole":          {Resource: ResourceRoles, Action: ActionCreate},
	"/cubel.v1.RoleService/UnassignRole":        {Resource: ResourceRoles, Action: ActionDelete},
	"/cubel.v1.RoleService/GetUserRoles":        {Resource: ResourceRoles, Action: ActionRead},

	// ── SupportService ─────────────────────────────────────────────────
	"/cubel.v1.SupportService/GenerateSupportBundle": {Resource: ResourceSupport, Action: ActionCreate},
	"/cubel.v1.SupportService/DownloadSupportBundle": {Resource: ResourceSupport, Action: ActionRead},
	"/cubel.v1.SupportService/UploadSupportBundle":   {Resource: ResourceSupport, Action: ActionCreate},
	"/cubel.v1.SupportService/GetApplicationLogs":    {Resource: ResourceSupport, Action: ActionRead},

	// ── UploadService ──────────────────────────────────────────────────
	"/cubel.v1.UploadService/GetUploadStatus": {Resource: ResourceUploads, Action: ActionRead},
	"/cubel.v1.UploadService/InitUpload":      {Resource: ResourceUploads, Action: ActionCreate},
	"/cubel.v1.UploadService/UploadChunk":     {Resource: ResourceUploads, Action: ActionCreate},
	"/cubel.v1.UploadService/CancelUpload":    {Resource: ResourceUploads, Action: ActionDelete},
}

// changesServer lists the services whose write procedures are refused
// while a server is being backed up before an update, updated or restored.
var changesServer = map[string]bool{
	"ServerService": true,
	"ConfigService": true,
	"FileService":   true,
	"ModService":    true,
}

// ServerChanged returns the field holding the ID of the server that a
// procedure changes, or an empty string if it does not change any.
func ServerChanged(procedure string) string {
	service, _, _ := strings.Cut(strings.TrimPrefix(procedure, "/cubel.v1."), "/")
	perm := ProcedurePermissions[procedure]
	if !changesServer[service] || perm.Action == ActionRead || perm.Action == ActionCommand {
		return ""
	}
	return perm.ObjectIDField
}
