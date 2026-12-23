package operation

import (
	"errors"
	"testing"
)

func TestOneOperationPerServer(t *testing.T) {
	tracker := NewTracker()
	first, err := tracker.Begin("a", KindRestore, true)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tracker.Begin("a", KindBackup, false); !errors.Is(err, ErrBusy) {
		t.Fatalf("second operation: got %v, want ErrBusy", err)
	}
	if _, err := tracker.Begin("b", KindBackup, false); err != nil {
		t.Fatalf("other server: %v", err)
	}
	if !tracker.Locked("a") || tracker.Locked("b") || tracker.Locked("c") {
		t.Fatal("only server a should be locked")
	}

	first.Finish(errors.New("boom"))
	if tracker.Locked("a") {
		t.Fatal("still locked after finishing")
	}
	if op, ok := tracker.Get("a"); !ok || op.Running || op.Error != "boom" {
		t.Fatalf("unexpected last operation: %+v", op)
	}
	if _, err := tracker.Begin("a", KindBackup, false); err != nil {
		t.Fatalf("after finishing: %v", err)
	}
}

func TestUnlockKeepsTheOperationRunning(t *testing.T) {
	tracker := NewTracker()
	op, _ := tracker.Begin("a", KindModpackUpdate, true)
	op.Unlock()
	if tracker.Locked("a") {
		t.Fatal("still locked")
	}
	if _, err := tracker.Begin("a", KindBackup, false); !errors.Is(err, ErrBusy) {
		t.Fatalf("got %v, want ErrBusy", err)
	}
}
