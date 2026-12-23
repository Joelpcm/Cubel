package players

import (
	"bufio"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
)

// "Joel[/192.168.1.50:51234] logged in with entity id 123 at ..."
var login = regexp.MustCompile(`([A-Za-z0-9_.*+-]{1,32})\[/([0-9a-fA-F.:\[\]%]+):(\d+)\] logged in with entity id`)

// Logins remembers the address from which each player last joined, reading only
// what the logs of the servers have added since the previous time.
type Logins struct {
	mu   sync.Mutex
	logs map[string]*loginLog
}

type loginLog struct {
	info      os.FileInfo
	offset    int64
	addresses map[string]string // By player name, as ip:port
}

// NewLogins creates an empty record.
func NewLogins() *Logins {
	return &Logins{logs: make(map[string]*loginLog)}
}

// Addresses returns the last address of each player of a server.
func (l *Logins) Addresses(dataPath string) map[string]string {
	l.mu.Lock()
	defer l.mu.Unlock()

	f, err := os.Open(filepath.Join(dataPath, "logs", "latest.log"))
	if err != nil {
		delete(l.logs, dataPath)
		return nil
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return nil
	}

	log := l.logs[dataPath]
	if log == nil || !os.SameFile(log.info, info) || info.Size() < log.offset {
		log = &loginLog{addresses: make(map[string]string)}
		l.logs[dataPath] = log
	}
	log.info = info

	if _, err := f.Seek(log.offset, io.SeekStart); err != nil {
		return nil
	}
	r := bufio.NewReader(f)
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			break // The last line may be half written: read it again next time
		}
		log.offset += int64(len(line))
		if m := login.FindStringSubmatch(line); m != nil {
			log.addresses[m[1]] = address(m[2], m[3])
		}
	}

	addresses := make(map[string]string, len(log.addresses))
	for name, a := range log.addresses {
		addresses[name] = a
	}
	return addresses
}

func address(ip, port string) string {
	ip = strings.Trim(ip, "[]")
	return strings.TrimPrefix(ip, "::ffff:") + ":" + port
}

// PingCommand lists the connections to the game with their round trip time,
// which the system measures all the time, and the gateway of the container.
func PingCommand(port int) []string {
	return []string{"sh", "-c", "ip route show default; ss -Htin state established '( sport = :" + strconv.Itoa(port) + " )'"}
}

var (
	gateway    = regexp.MustCompile(`default via (\S+)`)
	connection = regexp.MustCompile(`^\s*\d+\s+\d+\s+\S+\s+(\S+):(\d+)`)
	roundTrip  = regexp.MustCompile(`\brtt:([\d.]+)/`)
)

// ParsePings returns the milliseconds of each address in the output of
// PingCommand. Connections that come from the machine itself are left out: they
// belong to something in between, such as a proxy, and not to a player.
func ParsePings(output string) map[string]float64 {
	pings := make(map[string]float64)
	host, current := "", ""
	for line := range strings.SplitSeq(output, "\n") {
		if m := gateway.FindStringSubmatch(line); m != nil {
			host = m[1]
			continue
		}
		if m := connection.FindStringSubmatch(line); m != nil {
			current = address(m[1], m[2])
			if host != "" && strings.HasPrefix(current, host+":") {
				current = ""
			}
		}
		if m := roundTrip.FindStringSubmatch(line); m != nil && current != "" {
			if v, err := strconv.ParseFloat(m[1], 64); err == nil {
				pings[current] = v
			}
			current = ""
		}
	}
	return pings
}
