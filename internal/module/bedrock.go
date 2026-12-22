package module

import (
	"context"
	"crypto/sha256"
	"crypto/sha512"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"hash"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"

	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/minecraft"
)

const (
	geyserTemplateID  = "builtin-geyser"
	floodgateAuthType = "floodgate"
)

// Downloads what a Java server needs so that Bedrock players can join through Geyser
type bedrockInstaller struct {
	http         *http.Client
	userAgent    string
	geyserAPI    string
	modrinthAPI  string
	allowedHosts []string // hosts that a Modrinth file may be downloaded from
}

func newBedrockInstaller(userAgent string) *bedrockInstaller {
	return &bedrockInstaller{
		http:         &http.Client{Timeout: 2 * time.Minute},
		userAgent:    userAgent,
		geyserAPI:    "https://download.geysermc.org/v2",
		modrinthAPI:  "https://api.modrinth.com/v2",
		allowedHosts: []string{"cdn.modrinth.com"},
	}
}

// A jar the server needs, unless one matching the pattern is already there
type addon struct {
	name    string
	pattern *regexp.Regexp
	fetch   func(ctx context.Context, server *storage.Server, platform string) (*remoteFile, error)
}

type remoteFile struct {
	name    string
	url     string
	hash    string
	newHash func() hash.Hash
}

func usesFloodgate(templateID, envOverrides string) bool {
	return templateID == geyserTemplateID && parseEnv(envOverrides)["REMOTE_AUTH_TYPE"] == floodgateAuthType
}

// CheckBedrockSupport says why Bedrock players could not join the server through a new
// module, or nil if they can (or if it cannot be known now).
func (m *Manager) CheckBedrockSupport(ctx context.Context, templateID, envOverrides string, server *storage.Server) error {
	if !usesFloodgate(templateID, envOverrides) {
		return nil
	}
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	_, err := newBedrockInstaller(m.config.Server.UserAgent).plan(ctx, server)
	if errors.Is(err, errBedrockUnsupported) {
		return err
	}
	return nil
}

// prepareGeyser gets the server ready for a Geyser module that uses Floodgate. Only an
// incompatible server is an error. For the rest Geyser waits, and says why, until Floodgate works.
func (m *Manager) prepareGeyser(ctx context.Context, module *storage.Module, server *storage.Server, serverConfig *storage.ServerConfig) error {
	if !usesFloodgate(module.TemplateID, module.EnvOverrides) {
		return nil
	}

	installed, err := newBedrockInstaller(m.config.Server.UserAgent).install(ctx, server)
	if errors.Is(err, errBedrockUnsupported) {
		return err
	}
	if err != nil {
		m.logger.Error("Bedrock support for %s is not complete: %v", server.Name, err)
	}

	chat := false
	if serverConfig != nil && serverConfig.EnforceSecureProfile != nil {
		if *serverConfig.EnforceSecureProfile {
			m.logger.Warn("Server %s enforces secure profiles: Bedrock players will not be able to chat", server.Name)
		}
	} else if chat, err = allowUnsignedChat(server.DataPath); err != nil {
		m.logger.Warn("Could not allow Bedrock players to chat on %s: %v", server.Name, err)
	}

	if len(installed) > 0 || chat {
		m.logger.Info("Bedrock support added to %s (%s). Restart that server to load it", server.Name, strings.Join(installed, ", "))
	}
	return nil
}

func parseEnv(overrides string) map[string]string {
	env := map[string]string{}
	if overrides != "" {
		_ = json.Unmarshal([]byte(overrides), &env)
	}
	return env
}

var errBedrockUnsupported = errors.New("Bedrock players cannot join this server")

// A plan is what to install and where
type bedrockPlan struct {
	platform string
	dir      string
	addons   []addon
}

func (b *bedrockInstaller) plan(ctx context.Context, server *storage.Server) (*bedrockPlan, error) {
	floodgate := addon{"Floodgate", regexp.MustCompile(`(?i)^floodgate.*\.jar$`), b.floodgate}
	for _, dir := range []string{"plugins", "mods"} {
		dir = filepath.Join(server.DataPath, dir)
		if present, _ := hasJar(dir, floodgate.pattern); present {
			// The rest was decided when it was installed, by Cubel or by the admin
			return &bedrockPlan{dir: dir}, nil
		}
	}

	p := &bedrockPlan{platform: bedrockPlatform(server), dir: filepath.Join(server.DataPath, "mods"), addons: []addon{floodgate}}
	switch p.platform {
	case "":
		return nil, fmt.Errorf("%w: there is no Floodgate for this type of server (%s). If it is a modpack that has never started, start it once and try again", errBedrockUnsupported, server.ModLoader)
	case "spigot":
		// Geyser speaks one Java version. These two translate for older and newer servers.
		p.dir = filepath.Join(server.DataPath, "plugins")
		p.addons = append(p.addons,
			addon{"ViaVersion", regexp.MustCompile(`(?i)^viaversion.*\.jar$`), b.modrinth("viaversion")},
			addon{"ViaBackwards", regexp.MustCompile(`(?i)^viabackwards.*\.jar$`), b.modrinth("viabackwards")})
		return p, nil
	case "fabric":
		p.addons = append(p.addons, addon{"Fabric API", regexp.MustCompile(`(?i)^fabric-api.*\.jar$`), b.modrinth("fabric-api")})
	}

	// The translators for mods are not reliable, and the wrong ones stop the server from
	// starting: leave them to the admin and only go on if the versions match.
	if translated, _ := hasJar(p.dir, regexp.MustCompile(`(?i)^via(version|fabric).*\.jar$`)); translated {
		return p, nil
	}
	versions, err := b.geyserVersions(ctx, p.platform)
	if err != nil {
		return nil, fmt.Errorf("could not find out which version Geyser supports: %w", err)
	}
	if !slices.Contains(versions, server.MCVersion) {
		return nil, fmt.Errorf("%w: Geyser plays Minecraft %s and with mods the server must have the same version, but it has %s. Use a Paper server, which works with any version",
			errBedrockUnsupported, strings.Join(versions, " or "), server.MCVersion)
	}
	return p, nil
}

// geyserVersions returns the Java versions that the latest Geyser speaks by itself
func (b *bedrockInstaller) geyserVersions(ctx context.Context, platform string) ([]string, error) {
	var versions []struct {
		GameVersions []string `json:"game_versions"`
	}
	q := url.Values{"loaders": {fmt.Sprintf(`["%s"]`, platform)}, "include_changelog": {"false"}}
	if err := b.getJSON(ctx, b.modrinthAPI+"/project/geyser/version?"+q.Encode(), &versions); err != nil {
		return nil, err
	}
	if len(versions) == 0 || len(versions[0].GameVersions) == 0 {
		return nil, errors.New("no Geyser version found")
	}
	return versions[0].GameVersions, nil
}

// install adds the missing jars and returns their names
func (b *bedrockInstaller) install(ctx context.Context, server *storage.Server) ([]string, error) {
	p, err := b.plan(ctx, server)
	if err != nil {
		return nil, err
	}

	var installed []string
	var problems []error
	for _, a := range p.addons {
		present, err := hasJar(p.dir, a.pattern)
		if err != nil {
			problems = append(problems, err)
			continue
		}
		if present {
			continue
		}
		file, err := a.fetch(ctx, server, p.platform)
		if err == nil {
			err = b.download(ctx, file, p.dir)
		}
		if err != nil {
			problems = append(problems, fmt.Errorf("%s: %w", a.name, err))
			continue
		}
		installed = append(installed, a.name)
	}
	return installed, errors.Join(problems...)
}

// bedrockPlatform says which Floodgate build fits the server, or "" if none does
func bedrockPlatform(server *storage.Server) string {
	switch server.ModLoader {
	case storage.ModLoaderBukkit, storage.ModLoaderSpigot, storage.ModLoaderPaper, storage.ModLoaderPurpur,
		storage.ModLoaderPufferfish, storage.ModLoaderFolia:
		return "spigot"
	case storage.ModLoaderFabric, storage.ModLoaderQuilt:
		return "fabric"
	case storage.ModLoaderNeoForge:
		return "neoforge"
	case storage.ModLoaderModrinth, storage.ModLoaderCurseForge, storage.ModLoaderAutoCurseForge, storage.ModLoaderFTBA:
		// Modpacks do not say their loader, but it leaves its libraries once installed
		if isDir(filepath.Join(server.DataPath, "libraries", "net", "neoforged", "neoforge")) {
			return "neoforge"
		}
		if isDir(filepath.Join(server.DataPath, "libraries", "net", "fabricmc", "fabric-loader")) {
			return "fabric"
		}
		if found, _ := filepath.Glob(filepath.Join(server.DataPath, "fabric-server-*.jar")); len(found) > 0 {
			return "fabric"
		}
	}
	return ""
}

func isDir(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.IsDir()
}

func hasJar(dir string, pattern *regexp.Regexp) (bool, error) {
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	for _, e := range entries {
		if pattern.MatchString(e.Name()) {
			return true, nil
		}
	}
	return false, nil
}

// One Spigot build works with every game version. The mods have a build for each one.
func (b *bedrockInstaller) floodgate(ctx context.Context, server *storage.Server, platform string) (*remoteFile, error) {
	if platform != "spigot" {
		return b.modrinth("floodgate")(ctx, server, platform)
	}
	var build struct {
		Downloads map[string]struct {
			Name   string `json:"name"`
			SHA256 string `json:"sha256"`
		} `json:"downloads"`
	}
	base := b.geyserAPI + "/projects/floodgate/versions/latest/builds/latest"
	if err := b.getJSON(ctx, base, &build); err != nil {
		return nil, err
	}
	d, ok := build.Downloads["spigot"]
	if !ok {
		return nil, errors.New("no Spigot build available")
	}
	return &remoteFile{name: d.Name, url: base + "/downloads/spigot", hash: d.SHA256, newHash: sha256.New}, nil
}

func (b *bedrockInstaller) modrinth(project string) func(context.Context, *storage.Server, string) (*remoteFile, error) {
	return func(ctx context.Context, server *storage.Server, platform string) (*remoteFile, error) {
		loader := platform
		if platform == "spigot" {
			loader = "paper"
		}
		q := url.Values{
			"loaders":       {fmt.Sprintf(`["%s"]`, loader)},
			"game_versions": {fmt.Sprintf(`["%s"]`, server.MCVersion)},
		}
		var versions []struct {
			Type  string `json:"version_type"`
			Files []struct {
				URL      string            `json:"url"`
				Filename string            `json:"filename"`
				Primary  bool              `json:"primary"`
				Hashes   map[string]string `json:"hashes"`
			} `json:"files"`
		}
		if err := b.getJSON(ctx, b.modrinthAPI+"/project/"+project+"/version?"+q.Encode(), &versions); err != nil {
			return nil, err
		}
		// Newest first: a release if there is one, otherwise whatever there is
		for _, releaseOnly := range []bool{true, false} {
			for _, v := range versions {
				if len(v.Files) == 0 || (releaseOnly && v.Type != "release") {
					continue
				}
				f := v.Files[0]
				for _, candidate := range v.Files {
					if candidate.Primary {
						f = candidate
					}
				}
				if u, err := url.Parse(f.URL); err != nil || !slices.Contains(b.allowedHosts, u.Hostname()) {
					return nil, fmt.Errorf("unexpected download address %q", f.URL)
				}
				return &remoteFile{name: f.Filename, url: f.URL, hash: f.Hashes["sha512"], newHash: sha512.New}, nil
			}
		}
		return nil, fmt.Errorf("no version for %s on Minecraft %s", loader, server.MCVersion)
	}
}

func (b *bedrockInstaller) get(ctx context.Context, address string) (*http.Response, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, address, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", b.userAgent)
	resp, err := b.http.Do(req)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode != http.StatusOK {
		resp.Body.Close()
		return nil, fmt.Errorf("%s answered %s", req.URL.Host, resp.Status)
	}
	return resp, nil
}

func (b *bedrockInstaller) getJSON(ctx context.Context, address string, out any) error {
	resp, err := b.get(ctx, address)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	return json.NewDecoder(resp.Body).Decode(out)
}

// download checks the hash before the jar gets its final name, so a server never loads half a file
func (b *bedrockInstaller) download(ctx context.Context, f *remoteFile, dir string) error {
	if f.name != filepath.Base(f.name) || !strings.HasSuffix(f.name, ".jar") {
		return fmt.Errorf("unexpected file name %q", f.name)
	}
	if f.hash == "" {
		return errors.New("the download has no checksum")
	}
	if err := os.MkdirAll(dir, 0755); err != nil {
		return err
	}
	resp, err := b.get(ctx, f.url)
	if err != nil {
		return err
	}
	defer resp.Body.Close()

	tmp, err := os.CreateTemp(dir, ".cubel-download-*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	sum := f.newHash()
	_, err = io.Copy(io.MultiWriter(tmp, sum), resp.Body)
	if closeErr := tmp.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	if got := hex.EncodeToString(sum.Sum(nil)); !strings.EqualFold(got, f.hash) {
		return errors.New("the checksum does not match")
	}
	if err := os.Chmod(tmp.Name(), 0644); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), filepath.Join(dir, f.name))
}

// allowUnsignedChat turns off enforce-secure-profile: Bedrock accounts cannot sign their
// messages and the server would reject them. It says whether the file changed.
func allowUnsignedChat(dataPath string) (bool, error) {
	props, err := minecraft.LoadServerProperties(dataPath)
	if errors.Is(err, os.ErrNotExist) {
		// The server has not started yet: it completes the file with the other settings
		props, err = minecraft.ServerProperties{}, nil
	}
	if err != nil {
		return false, err
	}
	if !props.GetBool("enforce-secure-profile", true) {
		return false, nil
	}
	props.SetString("enforce-secure-profile", "false")
	return true, minecraft.SaveServerProperties(dataPath, props)
}
