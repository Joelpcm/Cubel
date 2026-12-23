package backup

import storage "github.com/Joelpcm/cubel/internal/db"

// ServerState holds the settings that decide which software a server runs.
// A full restore brings them back too: otherwise the next start would install
// the newer modpack version on top of the restored files.
type ServerState struct {
	MCVersion   string            `json:"mc_version,omitempty"`
	ModLoader   storage.ModLoader `json:"mod_loader,omitempty"`
	JavaVersion string            `json:"java_version,omitempty"`
	DockerImage string            `json:"docker_image,omitempty"`

	ModrinthModpack            *string `json:"modrinth_modpack,omitempty"`
	ModrinthVersion            *string `json:"modrinth_version,omitempty"`
	ModrinthModpackVersionType *string `json:"modrinth_modpack_version_type,omitempty"`
	CFPageURL                  *string `json:"cf_page_url,omitempty"`
	CFSlug                     *string `json:"cf_slug,omitempty"`
	CFFileID                   *string `json:"cf_file_id,omitempty"`
	CFModpackZip               *string `json:"cf_modpack_zip,omitempty"`
}

// CaptureState reads the state of a server.
func CaptureState(server *storage.Server, config *storage.ServerConfig) ServerState {
	return ServerState{
		MCVersion:                  server.MCVersion,
		ModLoader:                  server.ModLoader,
		JavaVersion:                server.JavaVersion,
		DockerImage:                server.DockerImage,
		ModrinthModpack:            config.ModrinthModpack,
		ModrinthVersion:            config.ModrinthVersion,
		ModrinthModpackVersionType: config.ModrinthModpackVersionType,
		CFPageURL:                  config.CFPageURL,
		CFSlug:                     config.CFSlug,
		CFFileID:                   config.CFFileID,
		CFModpackZip:               config.CFModpackZip,
	}
}

// Apply writes the state back to a server. Does nothing if it was not recorded.
func (s ServerState) Apply(server *storage.Server, config *storage.ServerConfig) {
	if s.MCVersion == "" || s.ModLoader == "" {
		return
	}
	server.MCVersion = s.MCVersion
	server.ModLoader = s.ModLoader
	server.JavaVersion = s.JavaVersion
	server.DockerImage = s.DockerImage
	config.ModrinthModpack = s.ModrinthModpack
	config.ModrinthVersion = s.ModrinthVersion
	config.ModrinthModpackVersionType = s.ModrinthModpackVersionType
	config.CFPageURL = s.CFPageURL
	config.CFSlug = s.CFSlug
	config.CFFileID = s.CFFileID
	config.CFModpackZip = s.CFModpackZip
}
