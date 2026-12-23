// Package operation tracks the long tasks running on each server (backups,
// restores and modpack updates) so that two of them never overlap.
package operation

import (
	"errors"
	"sync"
	"time"

	"github.com/google/uuid"
)

// Kinds of operation
const (
	KindBackup        = "backup"
	KindRestore       = "restore"
	KindModpackUpdate = "modpack-update"
	KindModpackRepair = "modpack-repair"
)

// ErrBusy is returned when the server already has an operation running.
var ErrBusy = errors.New("another operation is already running on this server")

// Operation is a snapshot of a task running, or already finished, on a server.
type Operation struct {
	ID         string
	ServerID   string
	Kind       string
	Stage      string
	Running    bool
	Error      string
	BackupName string
	Notes      string
	StartedAt  time.Time
	FinishedAt time.Time

	// While locked, nobody else may start, stop or change the server
	locked bool
}

// Tracker remembers the last operation of each server.
type Tracker struct {
	mu  sync.Mutex
	ops map[string]*Operation
}

// NewTracker creates an empty tracker.
func NewTracker() *Tracker {
	return &Tracker{ops: make(map[string]*Operation)}
}

// Begin registers an operation, or returns ErrBusy if one is running. With
// locked set, Locked reports true until Unlock or Finish.
func (t *Tracker) Begin(serverID, kind string, locked bool) (*Handle, error) {
	t.mu.Lock()
	defer t.mu.Unlock()

	if op := t.ops[serverID]; op != nil && op.Running {
		return nil, ErrBusy
	}
	op := &Operation{
		ID:        uuid.New().String(),
		ServerID:  serverID,
		Kind:      kind,
		Running:   true,
		StartedAt: time.Now(),
		locked:    locked,
	}
	t.ops[serverID] = op
	return &Handle{tracker: t, op: op}, nil
}

// Get returns a copy of the running or last operation of a server.
func (t *Tracker) Get(serverID string) (Operation, bool) {
	t.mu.Lock()
	defer t.mu.Unlock()

	op := t.ops[serverID]
	if op == nil {
		return Operation{}, false
	}
	return *op, true
}

// Locked reports whether the server must not be started, stopped or changed.
func (t *Tracker) Locked(serverID string) bool {
	t.mu.Lock()
	defer t.mu.Unlock()

	op := t.ops[serverID]
	return op != nil && op.Running && op.locked
}

// Handle lets the owner of an operation report its progress.
type Handle struct {
	tracker *Tracker
	op      *Operation
}

func (h *Handle) update(change func(*Operation)) {
	h.tracker.mu.Lock()
	defer h.tracker.mu.Unlock()
	change(h.op)
}

// Stage sets the description of the current step.
func (h *Handle) Stage(stage string) {
	h.update(func(op *Operation) { op.Stage = stage })
}

// SetBackup records the backup made by the operation.
func (h *Handle) SetBackup(name string) {
	h.update(func(op *Operation) { op.BackupName = name })
}

// SetNotes adds something to know about the result.
func (h *Handle) SetNotes(notes string) {
	h.update(func(op *Operation) { op.Notes = notes })
}

// Unlock allows starting and stopping the server again before finishing.
func (h *Handle) Unlock() {
	h.update(func(op *Operation) { op.locked = false })
}

// Finish ends the operation, as failed when err is not nil.
func (h *Handle) Finish(err error) {
	h.update(func(op *Operation) {
		op.Running = false
		op.FinishedAt = time.Now()
		if err != nil {
			op.Error = err.Error()
		}
	})
}

// Snapshot returns a copy of the operation.
func (h *Handle) Snapshot() Operation {
	h.tracker.mu.Lock()
	defer h.tracker.mu.Unlock()
	return *h.op
}
