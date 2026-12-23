package command

import (
	"context"
	"errors"
	"fmt"
	"strconv"
	"time"

	"github.com/Joelpcm/cubel/internal/config"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/proxy"
	rcon "github.com/Joelpcm/cubel/internal/rcon"
)

type DockerExecutor interface {
	ExecCommand(ctx context.Context, containerID string, command string) (string, error)
}

type Sender struct {
	store  *storage.Store
	config *config.Config
	docker DockerExecutor
}

func NewSender(store *storage.Store, cfg *config.Config, docker DockerExecutor) *Sender {
	return &Sender{
		store:  store,
		config: cfg,
		docker: docker,
	}
}

// answerTimeout is how long a server has to answer. While it starts or saves a
// big world it can take several seconds.
const answerTimeout = 5 * time.Second

func (s *Sender) SendCommand(ctx context.Context, serverID string, command string) (string, error) {
	outputs, err := s.SendCommands(ctx, serverID, []string{command}, answerTimeout)
	if err != nil {
		return "", err
	}
	return outputs[0], nil
}

// SendCommands runs several commands over a single connection and returns the
// answer to each one.
func (s *Sender) SendCommands(ctx context.Context, serverID string, commands []string, timeout time.Duration) ([]string, error) {
	server, err := s.store.GetServer(ctx, serverID)

	if err != nil {
		return nil, fmt.Errorf("server container not found")
	}
	if server.ContainerID == "" {
		return nil, fmt.Errorf("server container not found")
	}

	// old docker exec command
	dockerExec := func(cause error) ([]string, error) {
		outputs := make([]string, 0, len(commands))
		for _, command := range commands {
			output, err := s.docker.ExecCommand(ctx, server.ContainerID, command)
			if err != nil {
				return nil, fmt.Errorf("rcon path failed: %w; fallback exec failed: %v", cause, err)
			}
			outputs = append(outputs, output)
		}
		return outputs, nil
	}

	serverCfg, err := s.store.GetServerConfig(ctx, serverID)
	if err != nil {
		return dockerExec(fmt.Errorf("failed to load server config: %w", err))
	}

	if serverCfg.EnableRCON != nil && *serverCfg.EnableRCON == false {
		return dockerExec(fmt.Errorf("rcon is disabled for this server"))
	}

	var rconPort int
	if v, ok := s.config.Minecraft.GlobalConfig["rconPort"]; ok && v != nil {
		switch t := v.(type) {
		case int:
			rconPort = t
		case int64:
			rconPort = int(t)
		case float64:
			rconPort = int(t)
		case string:
			if p, err := strconv.Atoi(t); err == nil {
				rconPort = p
			}
		}
	}
	if serverCfg.RCONPort != nil {
		rconPort = *serverCfg.RCONPort
	}

	var rconPassword string
	if v, ok := s.config.Minecraft.GlobalConfig["rconPassword"]; ok && v != nil {
		if p, ok := v.(string); ok {
			rconPassword = p
		} else {
			rconPassword = fmt.Sprint(v)
		}
	}
	if serverCfg.RCONPassword != nil {
		rconPassword = *serverCfg.RCONPassword
	}

	ip, err := proxy.GetContainerIP(server.ContainerID, s.config.Docker.NetworkName)
	if err != nil {
		return dockerExec(fmt.Errorf("failed to resolve container ip: %w", err))
	}

	// run comamand in dedicated context with timeout
	rconCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	outputs, err := rcon.SendCommands(rconCtx, ip, rconPort, rconPassword, commands)

	if errors.Is(err, context.DeadlineExceeded) || errors.Is(err, context.Canceled) {
		// The server may have received it: sending it again could run it twice
		return nil, errors.New("the server is taking too long to answer")
	}
	if err != nil {
		return dockerExec(fmt.Errorf("rcon command failed: %w", err))
	}

	return outputs, nil
}
