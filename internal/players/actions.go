package players

import (
	"errors"
	"fmt"
	"regexp"
	"slices"
	"strings"

	storage "github.com/Joelpcm/cubel/internal/db"
)

// Action is something that can be done to a player.
type Action string

// Actions. Some take a value.
const (
	ActionMessage         Action = "message" // Text
	ActionKick            Action = "kick"    // Optional reason
	ActionBan             Action = "ban"     // Optional reason
	ActionPardon          Action = "pardon"
	ActionOp              Action = "op"
	ActionDeop            Action = "deop"
	ActionWhitelistAdd    Action = "whitelist-add"
	ActionWhitelistRemove Action = "whitelist-remove"
	ActionGameMode        Action = "gamemode" // Name of the mode
	ActionHeal            Action = "heal"
	ActionFeed            Action = "feed"
	ActionTeleport        Action = "teleport" // Name of the destination player
	ActionKill            Action = "kill"
)

// Names end up in a console command, so nothing that could add to it is allowed
var validName = regexp.MustCompile(`^[A-Za-z0-9_.*+-]{1,32}$`)

const maxTextLength = 200

// Command returns the console command for an action.
func Command(loader storage.ModLoader, action Action, name, uuid, value string) (string, error) {
	if !validName.MatchString(name) {
		return "", errors.New("invalid player name")
	}
	value = strings.TrimSpace(value)
	if strings.ContainsFunc(value, func(r rune) bool { return r < ' ' || r == 0x7f || r == '§' }) {
		return "", errors.New("the text must be a single line without special characters")
	}
	if len([]rune(value)) > maxTextLength {
		return "", fmt.Errorf("the text is longer than %d characters", maxTextLength)
	}

	// Floodgate keeps the whitelist of Bedrock players, by their real name
	if IsBedrock(uuid) && (action == ActionWhitelistAdd || action == ActionWhitelistRemove) {
		verb := "add"
		if action == ActionWhitelistRemove {
			verb = "remove"
		}
		return fmt.Sprintf("fwhitelist %s %s", verb, strings.TrimLeft(name, ".*+")), nil
	}

	var command string
	switch action {
	case ActionMessage:
		if value == "" {
			return "", errors.New("the message is empty")
		}
		command = "tell " + name + " " + value
	case ActionKick, ActionBan:
		command = strings.TrimSpace(string(action) + " " + name + " " + value)
	case ActionPardon, ActionOp, ActionDeop, ActionKill:
		command = string(action) + " " + name
	case ActionWhitelistAdd:
		command = "whitelist add " + name
	case ActionWhitelistRemove:
		command = "whitelist remove " + name
	case ActionGameMode:
		if !slices.Contains(gameModes, value) {
			return "", errors.New("unknown game mode")
		}
		command = "gamemode " + value + " " + name
	case ActionHeal:
		command = "effect give " + name + " minecraft:instant_health 1 20"
	case ActionFeed:
		command = "effect give " + name + " minecraft:saturation 1 20"
	case ActionTeleport:
		if !validName.MatchString(value) {
			return "", errors.New("invalid destination player")
		}
		command = "tp " + name + " " + value
	default:
		return "", errors.New("unknown action")
	}
	return Prefix(loader) + command, nil
}

// Prefix returns what to put before a command so that plugins such as
// Essentials, which replace some of them, do not change how it works.
func Prefix(loader storage.ModLoader) string {
	switch loader {
	case storage.ModLoaderBukkit, storage.ModLoaderSpigot, storage.ModLoaderPaper,
		storage.ModLoaderPurpur, storage.ModLoaderPufferfish, storage.ModLoaderFolia:
		return "minecraft:"
	}
	return ""
}

var failures = []string{
	"no player was found", "that player does not exist", "unknown or incomplete command", "unknown command",
	"incorrect argument", "nothing changed", "could not", "is not banned", "expected ", "no entity was found",
	"target has no", "invalid name",
}

// Failed reports whether the answer to a command says that it did not work.
func Failed(output string) bool {
	lower := strings.ToLower(output)
	return slices.ContainsFunc(failures, func(f string) bool { return strings.Contains(lower, f) })
}
