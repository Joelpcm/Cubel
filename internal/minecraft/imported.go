package minecraft

import (
	"archive/zip"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"

	models "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/pkg/files"
	"github.com/Joelpcm/cubel/pkg/nbt"
)

// Finding out what an existing server runs follows the approach that soitswxlfee
// wrote for DiscoPanel (nickheyer/discopanel#157, MIT, see LICENSE-DISCOPANEL).

// ImportedServer is what the files of an existing server say about it.
type ImportedServer struct {
	Loader        models.ModLoader
	LoaderVersion string // Only for loaders that can install a given version
	MCVersion     string // Empty when unknown
	Level         string
	HasWorld      bool
	Properties    ServerProperties
	ModCount      int
	PluginCount   int
	Warnings      []string
}

// Files that say nothing about where the server is inside an archive
var archiveDebris = map[string]bool{"__MACOSX": true, ".DS_Store": true, "Thumbs.db": true, "desktop.ini": true}

// ImportRoot returns the server directory inside an extracted archive: people
// often compress the folder instead of its contents.
func ImportRoot(dir string) (string, error) {
	for range 3 {
		if looksLikeServer(dir) {
			return dir, nil
		}
		entries, err := os.ReadDir(dir)
		if err != nil {
			return "", err
		}
		entries = slices.DeleteFunc(entries, func(e os.DirEntry) bool { return archiveDebris[e.Name()] })
		if len(entries) != 1 || !entries[0].IsDir() {
			return dir, nil
		}
		dir = filepath.Join(dir, entries[0].Name())
	}
	return dir, nil
}

func looksLikeServer(dir string) bool {
	for _, name := range []string{"server.properties", "eula.txt", "mods", "plugins", "world", "libraries"} {
		if exists(dir, name) {
			return true
		}
	}
	return len(rootJars(dir)) > 0
}

// Server jars named after what they run. Hybrids first: they also contain the
// files of the loaders they are based on.
var namedJars = []struct {
	prefix string
	loader models.ModLoader
}{
	{"mohist", models.ModLoaderMohist}, {"youer", models.ModLoaderYouer}, {"arclight", models.ModLoaderArclight},
	{"magma", models.ModLoaderMagma}, {"ketting", models.ModLoaderKetting}, {"banner", models.ModLoaderBanner},
	{"catserver", models.ModLoaderCatserver}, {"crucible", models.ModLoaderCrucible},
	{"spongevanilla", models.ModLoaderSpongeVanilla},
	{"purpur", models.ModLoaderPurpur}, {"pufferfish", models.ModLoaderPufferfish}, {"folia", models.ModLoaderFolia},
	{"paper", models.ModLoaderPaper}, {"spigot", models.ModLoaderSpigot}, {"craftbukkit", models.ModLoaderBukkit},
	{"neoforge", models.ModLoaderNeoForge}, {"forge", models.ModLoaderForge},
	{"quilt", models.ModLoaderQuilt}, {"fabric", models.ModLoaderFabric},
}

// Files that only exist after running each of these, most specific first
var loaderTraces = []struct {
	path   string
	loader models.ModLoader
}{
	{"libraries/net/neoforged", models.ModLoaderNeoForge},
	{"libraries/net/minecraftforge/forge", models.ModLoaderForge},
	{"libraries/org/quiltmc/quilt-loader", models.ModLoaderQuilt},
	{"libraries/net/fabricmc/fabric-loader", models.ModLoaderFabric},
	{".fabric", models.ModLoaderFabric},
	{"purpur.yml", models.ModLoaderPurpur},
	{"pufferfish.yml", models.ModLoaderPufferfish},
	{"config/paper-global.yml", models.ModLoaderPaper},
	{"paper.yml", models.ModLoaderPaper},
	{"spigot.yml", models.ModLoaderSpigot},
	{"bukkit.yml", models.ModLoaderBukkit},
}

// DetectImportedServer reads the loader, versions and world from the files of a server.
func DetectImportedServer(root string) *ImportedServer {
	s := &ImportedServer{Level: "world"}
	s.Properties, _ = LoadServerProperties(root)
	if level := unescapeProperty(s.Properties["level-name"]); level != "" && filepath.IsLocal(level) {
		s.Level = level
	}
	if !exists(root, s.Level+"/level.dat") {
		// The name in the settings can be wrong if the world was copied from elsewhere
		if world, err := files.FindWorldDir(root); err == nil {
			if rel, err := filepath.Rel(root, world); err == nil {
				s.Level = filepath.ToSlash(rel)
			}
		}
	}
	s.HasWorld = exists(root, s.Level+"/level.dat")
	s.ModCount = countJars(filepath.Join(root, "mods"))
	s.PluginCount = countJars(filepath.Join(root, "plugins"))

	s.Loader = importedLoader(root)
	var mc string
	s.LoaderVersion, mc = importedLoaderVersion(root, s.Loader)
	s.MCVersion = importedMCVersion(root, s.Level, mc)

	if s.MCVersion == "" {
		s.Warnings = append(s.Warnings, "The Minecraft version could not be found out: choose it before creating the server.")
	}
	if !s.HasWorld {
		s.Warnings = append(s.Warnings, "No world was found, so a new one will be created.")
	}
	if s.Properties == nil {
		s.Warnings = append(s.Warnings, "There is no server.properties, so the default settings will be used.")
	}
	if s.ModCount > 0 && GetModLoaderInfo(s.Loader).ModsDirectory != "mods" {
		s.Warnings = append(s.Warnings, fmt.Sprintf("There are %d mods, but no mod loader was found: choose it before creating the server.", s.ModCount))
	}
	return s
}

func importedLoader(root string) models.ModLoader {
	jars := rootJars(root)
	for _, named := range namedJars {
		if slices.ContainsFunc(jars, func(jar string) bool { return strings.HasPrefix(strings.ToLower(jar), named.prefix) }) {
			return named.loader
		}
	}
	for _, trace := range loaderTraces {
		if exists(root, trace.path) {
			return trace.loader
		}
	}
	return models.ModLoaderVanilla
}

var (
	fabricLauncher = regexp.MustCompile(`^fabric-server-mc\.(.+?)-loader\.(.+?)(?:-launcher\..*)?\.jar$`)
	forgeVersion   = regexp.MustCompile(`^(1\.\d+(?:\.\d+)?)-(.+)$`)
	releaseName    = regexp.MustCompile(`(?:^|[^\d.])((?:1\.\d{1,2}|2[5-9]\.\d{1,2}|[3-9]\d\.\d{1,2})(?:\.\d{1,2})?)(?:$|[^\d.]|\.jar)`)
)

// importedLoaderVersion returns the version of the loader and, if its files
// name it, the one of Minecraft.
func importedLoaderVersion(root string, loader models.ModLoader) (version, mc string) {
	switch loader {
	case models.ModLoaderFabric:
		for _, jar := range rootJars(root) {
			if m := fabricLauncher.FindStringSubmatch(jar); m != nil {
				return m[2], m[1]
			}
		}
		return newestVersion(root, "libraries/net/fabricmc/fabric-loader"), ""
	case models.ModLoaderQuilt:
		return newestVersion(root, "libraries/org/quiltmc/quilt-loader"), ""
	case models.ModLoaderForge:
		name := newestVersion(root, "libraries/net/minecraftforge/forge")
		if name == "" {
			// Up to 1.16 the version is only in the name of the jar
			for _, jar := range rootJars(root) {
				if rest, ok := strings.CutPrefix(strings.ToLower(jar), "forge-"); ok {
					name = strings.TrimSuffix(rest, ".jar")
					for _, suffix := range []string{"-universal", "-shim", "-server", "-installer"} {
						name = strings.TrimSuffix(name, suffix)
					}
				}
			}
		}
		if m := forgeVersion.FindStringSubmatch(name); m != nil {
			return m[2], m[1]
		}
	case models.ModLoaderNeoForge:
		version := newestVersion(root, "libraries/net/neoforged/neoforge")
		// 21.1.77 is for Minecraft 1.21.1, and 21.0.x for 1.21
		if parts := strings.Split(version, "."); len(parts) == 3 {
			if major, _ := strconv.Atoi(parts[0]); major >= 20 && major < 26 {
				mc = "1." + parts[0]
				if parts[1] != "0" {
					mc += "." + parts[1]
				}
			}
		}
		return version, mc
	}
	return "", ""
}

// importedMCVersion looks for the version of Minecraft from the most to the
// least reliable source.
func importedMCVersion(root, level, fromLoader string) string {
	if fromLoader != "" {
		return fromLoader
	}
	for _, jar := range rootJars(root) {
		if v := versionInJar(filepath.Join(root, jar)); v != "" {
			return v
		}
	}
	// The original server is kept in a folder named after its version
	for _, dir := range []string{"versions", "libraries/net/minecraft/server"} {
		if v, _, _ := strings.Cut(newestVersion(root, dir), "-"); releaseName.MatchString(v) {
			return v
		}
	}
	for _, jar := range rootJars(root) {
		if m := releaseName.FindStringSubmatch(strings.TrimPrefix(jar, "minecraft_server.")); m != nil {
			return m[1]
		}
	}
	if data, err := nbt.ReadFile(filepath.Join(root, filepath.FromSlash(level), "level.dat")); err == nil {
		return data.Compound("Data").Compound("Version").String("Name")
	}
	return ""
}

// versionInJar reads the version that the official server, and Paper, carry inside.
func versionInJar(jar string) string {
	zr, err := zip.OpenReader(jar)
	if err != nil {
		return ""
	}
	defer zr.Close()
	f, err := zr.Open("version.json")
	if err != nil {
		return ""
	}
	defer f.Close()
	var version struct {
		ID string `json:"id"`
	}
	data, err := io.ReadAll(io.LimitReader(f, 1<<20))
	if err != nil || json.Unmarshal(data, &version) != nil {
		return ""
	}
	return version.ID
}

// ImportedSettings translates a server.properties to the settings of the panel,
// as pairs of environment variable and value. The ones that Cubel manages by
// itself are left out.
func ImportedSettings(props ServerProperties) map[string]string {
	renamed := map[string]string{
		"gamemode": "MODE", "level-name": "LEVEL", "level-seed": "SEED", "white-list": "ENABLE_WHITELIST",
		"require-resource-pack": "RESOURCE_PACK_ENFORCE", "query.port": "QUERY_PORT",
	}
	// Before 1.14 these were numbers
	numbered := map[string][]string{
		"difficulty": {"peaceful", "easy", "normal", "hard"},
		"gamemode":   {"survival", "creative", "adventure", "spectator"},
	}
	settings := make(map[string]string)
	for key, raw := range props {
		switch {
		case key == "server-port", key == "server-ip", key == "enable-rcon", key == "enable-jmx-monitoring",
			strings.HasPrefix(key, "rcon."), strings.HasPrefix(key, "management-server-"):
			continue
		}
		value := unescapeProperty(raw)
		if value == "" {
			continue
		}
		if names, ok := numbered[key]; ok {
			if i, err := strconv.Atoi(value); err == nil && i >= 0 && i < len(names) {
				value = names[i]
			}
			value = strings.ToLower(value)
		}
		name := renamed[key]
		if name == "" {
			name = strings.ToUpper(strings.NewReplacer("-", "_", ".", "_").Replace(key))
		}
		settings[name] = value
	}
	return settings
}

func unescapeProperty(v string) string {
	if !strings.Contains(v, `\`) {
		return v
	}
	var b strings.Builder
	for i := 0; i < len(v); i++ {
		if v[i] != '\\' || i+1 == len(v) {
			b.WriteByte(v[i])
			continue
		}
		i++
		switch v[i] {
		case 'n':
			b.WriteByte('\n')
		case 't':
			b.WriteByte('\t')
		case 'u':
			if i+4 < len(v) {
				if r, err := strconv.ParseUint(v[i+1:i+5], 16, 16); err == nil {
					b.WriteRune(rune(r))
					i += 4
					continue
				}
			}
			b.WriteByte('u')
		default:
			b.WriteByte(v[i])
		}
	}
	return b.String()
}

func exists(root, rel string) bool {
	_, err := os.Stat(filepath.Join(root, filepath.FromSlash(rel)))
	return err == nil
}

func rootJars(root string) []string {
	entries, _ := os.ReadDir(root)
	var jars []string
	for _, e := range entries {
		if !e.IsDir() && strings.EqualFold(filepath.Ext(e.Name()), ".jar") {
			jars = append(jars, e.Name())
		}
	}
	return jars
}

func countJars(dir string) int {
	return len(rootJars(dir))
}

// newestVersion returns the highest version among the folders of a directory.
func newestVersion(root, rel string) string {
	entries, _ := os.ReadDir(filepath.Join(root, filepath.FromSlash(rel)))
	newest := ""
	for _, e := range entries {
		if e.IsDir() && (newest == "" || compareLoose(e.Name(), newest) > 0) {
			newest = e.Name()
		}
	}
	return newest
}

var digits = regexp.MustCompile(`\d+`)

// compareLoose compares names by the numbers in them.
func compareLoose(a, b string) int {
	return CompareVersions(strings.Join(digits.FindAllString(a, -1), "."), strings.Join(digits.FindAllString(b, -1), "."))
}
