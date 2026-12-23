// Package players finds out who is and has been on a server, and runs the
// everyday commands on them.
package players

import (
	"encoding/json"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/minecraft"
	"github.com/Joelpcm/cubel/pkg/files"
	"github.com/Joelpcm/cubel/pkg/nbt"
)

// Player is what is known about someone who has joined a server, or is in one
// of its lists.
type Player struct {
	Name        string
	UUID        string
	Online      bool
	Operator    bool
	Whitelisted bool
	Banned      bool
	BanReason   string
	LastSeen    time.Time // When their data was last saved
	Stats       *Stats    // Nil when unknown
}

// Stats is the state of a player in the game.
type Stats struct {
	Health    float64
	MaxHealth float64 // 0 when unknown
	Food      int
	Level     int
	GameMode  string
	Dimension string
	Position  [3]float64
}

var gameModes = []string{"survival", "creative", "adventure", "spectator"}

// IsBedrock reports whether a UUID was made by Floodgate for a Bedrock player.
func IsBedrock(uuid string) bool {
	return strings.HasPrefix(uuid, "00000000-0000-0000-")
}

// ── Online players ──────────────────────────────────────────────────────

var listedPlayer = regexp.MustCompile(`([^\s,:()]+) \(([0-9a-fA-F-]{36})\)`)

// ParseList reads the output of "list uuids".
func ParseList(output string) []Player {
	var players []Player
	for _, m := range listedPlayer.FindAllStringSubmatch(output, -1) {
		players = append(players, Player{Name: m[1], UUID: strings.ToLower(m[2]), Online: true})
	}
	return players
}

// StatsCommands returns the commands that read the state of everybody online
// at once. ParseStats takes their outputs in the same order.
func StatsCommands(mcVersion string) []string {
	// The attribute lost its prefix in 1.21.2
	attribute := "minecraft:generic.max_health"
	if minecraft.CompareVersions(mcVersion, "1.21.2") >= 0 {
		attribute = "minecraft:max_health"
	}
	return []string{
		"execute as @a run data get entity @s Health",
		"execute as @a run data get entity @s foodLevel",
		"execute as @a run data get entity @s XpLevel",
		"execute as @a run data get entity @s playerGameType",
		"execute as @a run data get entity @s Dimension",
		"execute as @a run data get entity @s Pos",
		"execute as @a run attribute @s " + attribute + " get",
	}
}

var (
	number   = regexp.MustCompile(`-?\d+(?:\.\d+)?(?:[eE]-?\d+)?`)
	quoted   = regexp.MustCompile(`"([^"]*)"`)
	lastWord = regexp.MustCompile(` is (-?\d+(?:\.\d+)?)`)
)

// ParseStats reads the outputs of StatsCommands. Players without data, for
// example because the server is too old, are left out.
func ParseStats(names []string, outputs []string) map[string]*Stats {
	if len(names) == 0 || len(outputs) < 7 {
		return nil
	}
	// Answers come one after another without separators, each starting with the
	// name of the player, which teams can decorate
	sorted := slices.Clone(names)
	slices.SortFunc(sorted, func(a, b string) int { return len(b) - len(a) })
	for i := range sorted {
		sorted[i] = regexp.QuoteMeta(sorted[i])
	}
	anyName := strings.Join(sorted, "|")
	data := regexp.MustCompile(`(` + anyName + `)[^":]{0,64}? has the following entity data: `)
	attribute := regexp.MustCompile(` for entity [^":]{0,64}?(` + anyName + `)`)

	split := func(output string, start *regexp.Regexp) map[string]string {
		answers := make(map[string]string)
		matches := start.FindAllStringSubmatchIndex(output, -1)
		for i, m := range matches {
			end := len(output)
			if i+1 < len(matches) {
				end = matches[i+1][0]
			}
			answers[output[m[2]:m[3]]] = output[m[1]:end]
		}
		return answers
	}
	health, food, level := split(outputs[0], data), split(outputs[1], data), split(outputs[2], data)
	mode, dimension, position := split(outputs[3], data), split(outputs[4], data), split(outputs[5], data)
	maxHealth := split(outputs[6], attribute)

	first := func(text string) (float64, bool) {
		v, err := strconv.ParseFloat(number.FindString(text), 64)
		return v, err == nil
	}
	stats := make(map[string]*Stats)
	for _, name := range names {
		value, ok := first(health[name])
		if !ok {
			continue
		}
		s := &Stats{Health: value}
		if v, ok := first(food[name]); ok {
			s.Food = int(v)
		}
		if v, ok := first(level[name]); ok {
			s.Level = int(v)
		}
		if v, ok := first(mode[name]); ok && v >= 0 && int(v) < len(gameModes) {
			s.GameMode = gameModes[int(v)]
		}
		if m := quoted.FindStringSubmatch(dimension[name]); m != nil {
			s.Dimension = m[1]
		}
		if coords := number.FindAllString(position[name], 3); len(coords) == 3 {
			for i, c := range coords {
				s.Position[i], _ = strconv.ParseFloat(c, 64)
			}
		}
		if m := lastWord.FindStringSubmatch(maxHealth[name]); m != nil {
			s.MaxHealth, _ = strconv.ParseFloat(m[1], 64)
		}
		stats[name] = s
	}
	return stats
}

// ── Files of the server ─────────────────────────────────────────────────

type listEntry struct {
	UUID   string `json:"uuid"`
	Name   string `json:"name"`
	Reason string `json:"reason"`
}

func readEntries(dataPath, name string) []listEntry {
	var entries []listEntry
	if data, err := os.ReadFile(filepath.Join(dataPath, name)); err == nil {
		json.Unmarshal(data, &entries)
	}
	return entries
}

// Known merges the players online with everyone who appears in the files of
// the server. Online players come first, then the most recent ones.
func Known(server *storage.Server, online []Player) []Player {
	byUUID := make(map[string]*Player)
	var order []*Player
	get := func(uuid, name string) *Player {
		uuid = strings.ToLower(uuid)
		if uuid == "" || name == "" {
			return nil
		}
		if p := byUUID[uuid]; p != nil {
			return p
		}
		p := &Player{UUID: uuid, Name: name}
		byUUID[uuid] = p
		order = append(order, p)
		return p
	}

	for _, o := range online {
		if p := get(o.UUID, o.Name); p != nil {
			p.Online, p.Stats = true, o.Stats
		}
	}
	for _, e := range readEntries(server.DataPath, "usercache.json") {
		get(e.UUID, e.Name)
	}
	for _, e := range readEntries(server.DataPath, "ops.json") {
		if p := get(e.UUID, e.Name); p != nil {
			p.Operator = true
		}
	}
	for _, e := range readEntries(server.DataPath, "whitelist.json") {
		if p := get(e.UUID, e.Name); p != nil {
			p.Whitelisted = true
		}
	}
	for _, e := range readEntries(server.DataPath, "banned-players.json") {
		if p := get(e.UUID, e.Name); p != nil {
			p.Banned, p.BanReason = true, e.Reason
		}
	}

	dir := playerDataDir(server.DataPath)
	for _, p := range order {
		if dir == "" {
			break
		}
		file := filepath.Join(dir, p.UUID+".dat")
		info, err := os.Stat(file)
		if err != nil {
			continue
		}
		p.LastSeen = info.ModTime()
		if p.Stats == nil && !p.Online {
			p.Stats = savedStats(file)
		}
	}

	result := make([]Player, len(order))
	for i, p := range order {
		result[i] = *p
	}
	slices.SortStableFunc(result, func(a, b Player) int {
		if a.Online != b.Online {
			if a.Online {
				return -1
			}
			return 1
		}
		if a.Online {
			return strings.Compare(strings.ToLower(a.Name), strings.ToLower(b.Name))
		}
		return b.LastSeen.Compare(a.LastSeen)
	})
	return result
}

// playerDataDir finds where the world keeps its players. Minecraft 26.1 moved it.
func playerDataDir(dataPath string) string {
	var worlds []string
	if props, err := minecraft.LoadServerProperties(dataPath); err == nil {
		if level := props.GetString("level-name", ""); level != "" && filepath.IsLocal(level) {
			worlds = append(worlds, filepath.Join(dataPath, level))
		}
	}
	if world, err := files.FindWorldDir(dataPath); err == nil {
		worlds = append(worlds, world)
	}
	for _, world := range worlds {
		for _, dir := range []string{filepath.Join(world, "players", "data"), filepath.Join(world, "playerdata")} {
			if info, err := os.Stat(dir); err == nil && info.IsDir() {
				return dir
			}
		}
	}
	return ""
}

// savedStats reads the state of a player from the last time they were on.
func savedStats(file string) *Stats {
	data, err := nbt.ReadFile(file)
	if err != nil {
		return nil
	}
	health, ok := data.Number("Health")
	if !ok {
		return nil
	}
	s := &Stats{Health: health, Dimension: data.String("Dimension")}
	if v, ok := data.Number("foodLevel"); ok {
		s.Food = int(v)
	}
	if v, ok := data.Number("XpLevel"); ok {
		s.Level = int(v)
	}
	if v, ok := data.Number("playerGameType"); ok && v >= 0 && int(v) < len(gameModes) {
		s.GameMode = gameModes[int(v)]
	}
	if pos, ok := data["Pos"].([]any); ok && len(pos) == 3 {
		for i := range pos {
			s.Position[i], _ = nbt.Number(pos[i])
		}
	}
	return s
}
