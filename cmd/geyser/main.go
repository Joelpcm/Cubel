package main

import (
	"bytes"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"time"
)

const (
	geyserJar  = "/opt/geyser/Geyser.jar"
	geyserURL  = "https://download.geysermc.org/v2/projects/geyser/versions/latest/builds/latest/downloads/standalone"
	dataDir    = "/data"
	configFile = "/data/config.yml"

	stunCookie = 0x2112A442

	// Version of the format below. Geyser upgrades it by itself if it is an older one.
	geyserConfigVersion = 12
)

// Where Floodgate leaves its key: plugin servers and mod servers
var floodgateKeys = []string{
	"/server/plugins/floodgate/key.pem",
	"/server/config/floodgate/key.pem",
}

func main() {
	puid := getEnvInt("PUID", 1000)
	pgid := getEnvInt("PGID", 1000)

	// Ensure data directory exists and is owned correctly
	if err := os.MkdirAll(dataDir, 0755); err != nil {
		fatal("failed to create data dir: %v", err)
	}
	if err := os.Chown(dataDir, puid, pgid); err != nil {
		fatal("failed to chown data dir: %v", err)
	}

	// Download Geyser if not present
	if _, err := os.Stat(geyserJar); os.IsNotExist(err) {
		fmt.Println("Downloading latest Geyser standalone...")
		if err := downloadGeyser(); err != nil {
			fatal("failed to download geyser: %v", err)
		}
	}

	if getEnv("REMOTE_AUTH_TYPE", "online") == "floodgate" {
		if err := waitForFloodgateKey(); err != nil {
			fatal("failed to get the Floodgate key: %v", err)
		}
	}

	// Generate config if needed
	if getEnv("OVERWRITE_CONFIG", "false") == "true" || !fileExists(configFile) {
		if err := generateConfig(); err != nil {
			fatal("failed to generate config: %v", err)
		}
		if err := os.Chown(configFile, puid, pgid); err != nil {
			fatal("failed to chown config: %v", err)
		}
	}

	// Chown data directory recursively
	if err := chownRecursive(dataDir, puid, pgid); err != nil {
		fatal("failed to chown data dir: %v", err)
	}

	// Build java command
	javaOpts := getEnv("JAVA_OPTS", "-Dlog4j2.disableJmx=true")
	// By default leave room in the container for the memory that Java uses outside the heap
	memory := []string{"-XX:MaxRAMPercentage=70"}
	if v := getEnv("INIT_MEMORY", ""); v != "" {
		memory = append(memory, "-Xms"+v)
	}
	if v := getEnv("MAX_MEMORY", ""); v != "" {
		memory = append(memory, "-Xmx"+v)
	}

	args := append([]string{"java"}, strings.Fields(javaOpts)...)
	if addresses := advertisedAddresses(); addresses != "" {
		fmt.Println("Bedrock players will be sent to " + addresses)
		args = append(args, "-DgeyserAdvertiseAddresses="+addresses)
	}
	args = append(args, memory...)
	args = append(args, "-jar", geyserJar)

	// Find java binary
	javaPath, err := exec.LookPath("java")
	if err != nil {
		fatal("java not found: %v", err)
	}

	// Change to data directory
	if err := os.Chdir(dataDir); err != nil {
		fatal("failed to chdir: %v", err)
	}

	// Drop privileges and exec java
	if err := syscall.Setgid(pgid); err != nil {
		fatal("failed to setgid: %v", err)
	}
	if err := syscall.Setuid(puid); err != nil {
		fatal("failed to setuid: %v", err)
	}

	if err := syscall.Exec(javaPath, args, os.Environ()); err != nil {
		fatal("failed to exec java: %v", err)
	}
}

// waitForFloodgateKey copies the key that Floodgate creates the first time the Minecraft
// server loads it. It is copied on every start, in case the server made a new one.
func waitForFloodgateKey() error {
	target := filepath.Join(dataDir, getEnv("GEYSER_FLOODGATE_KEY_FILE", "key.pem"))
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGTERM, syscall.SIGINT)
	defer signal.Stop(stop)

	for i := 0; ; i++ {
		for _, source := range floodgateKeys {
			key, err := os.ReadFile(source)
			if err != nil || len(key) == 0 {
				continue
			}
			fmt.Println("Using the Floodgate key of the server")
			if err := os.WriteFile(target, key, 0600); err != nil {
				return err
			}
			return os.Chmod(target, 0600)
		}
		if fileExists(target) {
			fmt.Println("Using the Floodgate key in " + target)
			return nil
		}
		if i%12 == 0 {
			fmt.Println("Waiting for Floodgate: restart the Minecraft server once so that it loads the plugin and creates its key")
		}
		select {
		case <-stop:
			os.Exit(0)
		case <-time.After(5 * time.Second):
		}
	}
}

func downloadGeyser() error {
	if err := os.MkdirAll(filepath.Dir(geyserJar), 0755); err != nil {
		return err
	}

	resp, err := http.Get(geyserURL)
	if err != nil {
		return err
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("bad status: %s", resp.Status)
	}

	f, err := os.Create(geyserJar)
	if err != nil {
		return err
	}
	defer f.Close()

	_, err = io.Copy(f, resp.Body)
	return err
}

// generateConfig writes only what Cubel decides. Geyser fills in the rest with its defaults.
func generateConfig() error {
	config := fmt.Sprintf(`bedrock:
  address: %s
  port: %s
  transport: %s

java:
  address: %s
  port: %s
  auth-type: %s
  forward-hostname: %s

motd:
  primary-motd: "%s"
  secondary-motd: "%s"
  passthrough-motd: %s
  max-players: %s
  passthrough-player-counts: %s
  ping-passthrough-interval: %s

gameplay:
  server-name: "%s"
  command-suggestions: %s
  show-coordinates: %s
  force-resource-packs: %s
  xbox-achievements-enabled: %s

default-locale: %s

advanced:
  cache-images: %s
  floodgate-key-file: %s
  java:
    use-haproxy-protocol: %s

enable-metrics: %s
debug-mode: %s

config-version: %d
`,
		getEnv("BEDROCK_ADDRESS", "0.0.0.0"),
		getEnv("BEDROCK_PORT", "19132"),
		getEnv("BEDROCK_TRANSPORT", "nethernet"),
		getEnv("REMOTE_ADDRESS", "auto"),
		getEnv("REMOTE_PORT", "25565"),
		getEnv("REMOTE_AUTH_TYPE", "online"),
		getEnv("REMOTE_FORWARD_HOSTNAME", "false"),
		getEnv("BEDROCK_MOTD1", "GeyserMC"),
		getEnv("BEDROCK_MOTD2", "Minecraft Server"),
		getEnv("GEYSER_PASSTHROUGH_MOTD", "false"),
		getEnv("GEYSER_MAX_PLAYER", "100"),
		getEnv("GEYSER_PASSTHROUGH_PLAYER_COUNTS", "false"),
		getEnv("GEYSER_PASSTHROUGH_INTERVAL", "3"),
		getEnv("BEDROCK_SERVERNAME", "Geyser"),
		getEnv("GEYSER_COMMAND_SUGGESTIONS", "true"),
		getEnv("GEYSER_SHOW_COORDINATES", "true"),
		getEnv("GEYSER_FORCE_RESOURCE_PACKS", "true"),
		getEnv("GEYSER_XBOX_ACHIEVEMENTS_ENABLED", "false"),
		getEnv("GEYSER_DEFAULT_LOCALE", "en_us"),
		getEnv("GEYSER_CACHE_IMAGES", "0"),
		getEnv("GEYSER_FLOODGATE_KEY_FILE", "key.pem"),
		getEnv("REMOTE_USE_PROXY_PROTOCOL", "false"),
		getEnv("GEYSER_METRICS_ENABLED", "false"),
		getEnv("GEYSER_DEBUG", "false"),
		geyserConfigVersion,
	)

	return os.WriteFile(configFile, []byte(config), 0644)
}

// advertisedAddresses lists where Bedrock players can reach Geyser. Inside a container Geyser
// only knows an address of the Docker network, which it would send to players in vain.
func advertisedAddresses() string {
	if v := getEnv("BEDROCK_ADVERTISE_ADDRESSES", ""); v != "" {
		return strings.ReplaceAll(v, " ", "")
	}
	port := getEnv("BEDROCK_PUBLIC_PORT", getEnv("BEDROCK_PORT", "19132"))
	var list []string
	if lan := getEnv("CUBEL_HOST_ADDRESS", ""); lan != "" {
		list = append(list, net.JoinHostPort(lan, port))
	} else {
		fmt.Println("The address of this machine on its network is not known: players on the same network may need BEDROCK_ADVERTISE_ADDRESSES")
	}
	if public, err := publicAddress("stun.cloudflare.com:3478"); err != nil {
		fmt.Printf("Could not find the public address: %v\n", err)
	} else if address := net.JoinHostPort(public, port); !slices.Contains(list, address) {
		list = append(list, address)
	}
	return strings.Join(list, ",")
}

// publicAddress asks a STUN server (RFC 8489) from which IPv4 address it sees us
func publicAddress(server string) (string, error) {
	conn, err := net.DialTimeout("udp4", server, 5*time.Second)
	if err != nil {
		return "", err
	}
	defer conn.Close()

	request := make([]byte, 20)
	binary.BigEndian.PutUint16(request[0:], 0x0001) // binding request
	binary.BigEndian.PutUint32(request[4:], stunCookie)
	if _, err := rand.Read(request[8:]); err != nil {
		return "", err
	}
	response := make([]byte, 1500)
	for attempt := 0; attempt < 3; attempt++ {
		if _, err := conn.Write(request); err != nil {
			return "", err
		}
		conn.SetReadDeadline(time.Now().Add(2 * time.Second))
		n, readErr := conn.Read(response)
		if readErr != nil {
			err = readErr
			continue
		}
		return parseSTUN(response[:n], request[8:20])
	}
	return "", err
}

func parseSTUN(msg, transaction []byte) (string, error) {
	if len(msg) < 20 || binary.BigEndian.Uint16(msg) != 0x0101 || !bytes.Equal(msg[8:20], transaction) {
		return "", errors.New("unexpected STUN answer")
	}
	for attrs := msg[20:]; len(attrs) >= 4; {
		kind, size := binary.BigEndian.Uint16(attrs), int(binary.BigEndian.Uint16(attrs[2:]))
		if len(attrs) < 4+size {
			break
		}
		value := attrs[4 : 4+size]
		if kind == 0x0020 && size >= 8 && value[1] == 0x01 { // XOR-MAPPED-ADDRESS, IPv4
			ip := make(net.IP, 4)
			binary.BigEndian.PutUint32(ip, binary.BigEndian.Uint32(value[4:])^stunCookie)
			return ip.String(), nil
		}
		next := 4 + (size+3)/4*4
		if next > len(attrs) {
			break
		}
		attrs = attrs[next:]
	}
	return "", errors.New("STUN answer without an address")
}

func getEnv(key, def string) string {
	if v := os.Getenv(key); v != "" {
		return v
	}
	return def
}

func getEnvInt(key string, def int) int {
	if v := os.Getenv(key); v != "" {
		if i, err := strconv.Atoi(v); err == nil {
			return i
		}
	}
	return def
}

func fileExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

func chownRecursive(path string, uid, gid int) error {
	return filepath.Walk(path, func(name string, info os.FileInfo, err error) error {
		if err != nil {
			return err
		}
		return os.Chown(name, uid, gid)
	})
}

func fatal(format string, args ...any) {
	fmt.Fprintf(os.Stderr, format+"\n", args...)
	os.Exit(1)
}
