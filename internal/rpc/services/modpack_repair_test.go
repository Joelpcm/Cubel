package services

import (
	"slices"
	"testing"

	storage "github.com/Joelpcm/cubel/internal/db"
)

func TestMissingMods(t *testing.T) {
	log := `[main/ERROR]: Incompatible mods found!
	 - Install athena, version 3.1.1 or later.
	 - Mod 'Chipped' (chipped) 3.0.7 requires version 3.1.1 or later of athena, which is missing!
	 - Mod 'X' (x) 1 requires any version of cloth_config, which is missing!
	 - Mod 'X' (x) 1 requires version 21 or later of 'OpenJDK 64-Bit Server VM' (java), but only the wrong version is present: 17!
	 - Mod 'Y' (y) 1 requires any version of minecraft, which is missing!
	Mod ID: 'geckolib', Requested by: 'mobs', Expected range: '[4.4,)', Actual version: '[MISSING]'
	Mod ID: 'forge', Requested by: 'mobs', Expected range: '[47,)', Actual version: '[MISSING]'
	Mod ID: 'curios', Requested by: 'mobs', Expected range: '[5,)', Actual version: '4.0'`
	if got := missingMods(log); !slices.Equal(got, []string{"athena", "cloth_config", "geckolib"}) {
		t.Fatalf("got %v", got)
	}
}

func TestAddForcedMods(t *testing.T) {
	config := &storage.ServerConfig{}
	if added := addForcedMods(config, []string{"athena", "cloth_config"}); len(added) != 2 {
		t.Fatalf("added %v", added)
	}
	if got := *config.ModrinthForceIncludeFiles; got != "athena,cloth_config,cloth-config" {
		t.Fatalf("list %q", got)
	}
	// The same crash again means that adding them did not help
	if added := addForcedMods(config, []string{"athena", "cloth_config"}); len(added) != 0 {
		t.Fatalf("added again %v", added)
	}
}
