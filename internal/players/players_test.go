package players

import (
	"bytes"
	"image"
	"image/color"
	"image/png"
	"os"
	"path/filepath"
	"testing"

	storage "github.com/Joelpcm/cubel/internal/db"
)

func TestParseList(t *testing.T) {
	got := ParseList("There are 2 of a max of 20 players online: Joel (069a79f4-44e9-4726-a5be-fca90e38aaf5), .DerJagter (00000000-0000-0000-0009-01F0D3A1B2C3)")
	if len(got) != 2 || got[0].Name != "Joel" || got[1].Name != ".DerJagter" || !IsBedrock(got[1].UUID) || IsBedrock(got[0].UUID) {
		t.Fatalf("%+v", got)
	}
	if got := ParseList("There are 0 of a max of 20 players online: "); len(got) != 0 {
		t.Fatalf("empty: %+v", got)
	}
}

func TestParseStats(t *testing.T) {
	outputs := []string{
		"Joel has the following entity data: 18.5f[VIP] Joel2 has the following entity data: 40.0f",
		"Joel has the following entity data: 20[VIP] Joel2 has the following entity data: 7",
		"Joel has the following entity data: 3[VIP] Joel2 has the following entity data: 30",
		"Joel has the following entity data: 0[VIP] Joel2 has the following entity data: 1",
		`Joel has the following entity data: "minecraft:overworld"[VIP] Joel2 has the following entity data: "minecraft:the_nether"`,
		"Joel has the following entity data: [10.5d, 64.0d, -3.25d][VIP] Joel2 has the following entity data: [1.0E7d, 1.0d, 2.0d]",
		"Value of attribute Max Health for entity Joel is 20.0Value of attribute Max Health for entity [VIP] Joel2 is 60.0",
	}
	stats := ParseStats([]string{"Joel", "Joel2", "Gone"}, outputs)
	want := map[string]Stats{
		"Joel":  {18.5, 20, 20, 3, "survival", "minecraft:overworld", [3]float64{10.5, 64, -3.25}},
		"Joel2": {40, 60, 7, 30, "creative", "minecraft:the_nether", [3]float64{1e7, 1, 2}},
	}
	if len(stats) != len(want) {
		t.Fatalf("%+v", stats)
	}
	for name, w := range want {
		if stats[name] == nil || *stats[name] != w {
			t.Errorf("%s: got %+v, want %+v", name, stats[name], w)
		}
	}
	unknown := "Unknown or incomplete command, see below for errordata get<--[HERE]"
	if got := ParseStats([]string{"Joel"}, []string{unknown, unknown, unknown, unknown, unknown, unknown, unknown}); len(got) != 0 {
		t.Errorf("old server: %+v", got)
	}
}

func TestCommand(t *testing.T) {
	bedrock := "00000000-0000-0000-0009-01f0d3a1b2c3"
	for _, tt := range []struct {
		loader                    storage.ModLoader
		action                    Action
		name, uuid, value, expect string
	}{
		{storage.ModLoaderFabric, ActionKick, "Joel", "", "", "kick Joel"},
		{storage.ModLoaderPaper, ActionKick, "Joel", "", " be nice ", "minecraft:kick Joel be nice"},
		{storage.ModLoaderVanilla, ActionGameMode, "Joel", "", "creative", "gamemode creative Joel"},
		{storage.ModLoaderVanilla, ActionGameMode, "Joel", "", "god", ""},
		{storage.ModLoaderPaper, ActionWhitelistAdd, ".DerJagter", bedrock, "", "fwhitelist add DerJagter"},
		{storage.ModLoaderPaper, ActionWhitelistAdd, "Joel", "", "", "minecraft:whitelist add Joel"},
		{storage.ModLoaderVanilla, ActionTeleport, "Joel", "", "@e", ""},
		{storage.ModLoaderVanilla, ActionMessage, "Joel", "", "hi\nop evil", ""},
		{storage.ModLoaderVanilla, ActionMessage, "Joel", "", "", ""},
		{storage.ModLoaderVanilla, ActionOp, "@a", "", "", ""},
		{storage.ModLoaderVanilla, ActionOp, "a b", "", "", ""},
		{storage.ModLoaderVanilla, "stop", "Joel", "", "", ""},
	} {
		got, err := Command(tt.loader, tt.action, tt.name, tt.uuid, tt.value)
		if got != tt.expect || (err != nil) != (tt.expect == "") {
			t.Errorf("%s %q %q: got %q, %v", tt.action, tt.name, tt.value, got, err)
		}
	}
}

func TestPings(t *testing.T) {
	dir := t.TempDir()
	log := filepath.Join(dir, "logs", "latest.log")
	os.MkdirAll(filepath.Dir(log), 0755)
	os.WriteFile(log, []byte("[10:00:00] [Server thread/INFO]: Joel[/192.168.1.50:51234] logged in with entity id 12 at (0.5, 64.0, 0.5)\nhalf a li"), 0644)
	logins := NewLogins()
	if got := logins.Addresses(dir); got["Joel"] != "192.168.1.50:51234" {
		t.Fatalf("%v", got)
	}
	f, _ := os.OpenFile(log, os.O_APPEND|os.O_WRONLY, 0)
	f.WriteString("ne\n[INFO]: Joel[/192.168.1.50:51300] logged in with entity id 90 at ([world]0.5, 64.0, 0.5)\n[INFO]: Ana[/[2001:db8:0:0:0:0:0:1%0]:40000] logged in with entity id 91 at\n")
	f.Close()
	got := logins.Addresses(dir)
	if got["Joel"] != "192.168.1.50:51300" || got["Ana"] == "" {
		t.Fatalf("%v", got)
	}

	pings := ParsePings("default via 172.18.0.1 dev eth0 \n" +
		"0      0      [::ffff:172.18.0.3]:25565 [::ffff:192.168.1.50]:51300 \n\t cubic wscale:8,7 rto:204 rtt:3.215/0.9 ato:40\n" +
		"0      0      [::ffff:172.18.0.3]:25565 [::ffff:172.18.0.1]:40000 \n\t cubic rtt:0.05/0.02\n")
	if len(pings) != 1 || pings["192.168.1.50:51300"] != 3.215 {
		t.Fatalf("%v", pings)
	}
}

func TestCropFace(t *testing.T) {
	skin := image.NewNRGBA(image.Rect(0, 0, 64, 64))
	skin.Set(8, 8, color.NRGBA{255, 0, 0, 255})
	skin.Set(9, 8, color.NRGBA{255, 0, 0, 255})
	skin.Set(41, 8, color.NRGBA{0, 0, 255, 255}) // The hat covers the second pixel
	var buf bytes.Buffer
	png.Encode(&buf, skin)
	data, err := cropFace(buf.Bytes())
	if err != nil {
		t.Fatal(err)
	}
	face, _ := png.Decode(bytes.NewReader(data))
	if r, _, _, _ := face.At(0, 0).RGBA(); face.Bounds().Dx() != 8 || r != 0xffff {
		t.Error("wrong face")
	}
	if _, _, b, _ := face.At(1, 0).RGBA(); b != 0xffff {
		t.Error("the hat is missing")
	}
	old := image.NewNRGBA(image.Rect(0, 0, 64, 32))
	for i := range old.Pix {
		old.Pix[i] = 255 * uint8((i%4)/3) // Black without transparency
	}
	old.Set(8, 8, color.NRGBA{255, 0, 0, 255})
	buf.Reset()
	png.Encode(&buf, old)
	if data, err = cropFace(buf.Bytes()); err != nil {
		t.Fatal(err)
	}
	face, _ = png.Decode(bytes.NewReader(data))
	if r, _, _, _ := face.At(0, 0).RGBA(); r != 0xffff {
		t.Error("the filled hat of an old skin hides the face")
	}
	if _, err := cropFace([]byte("no")); err == nil {
		t.Error("accepted something that is not an image")
	}
}

func TestKnown(t *testing.T) {
	dir := t.TempDir()
	files := map[string]string{
		"usercache.json":      `[{"name":"Joel","uuid":"AAAA"},{"name":"Ana","uuid":"bbbb"}]`,
		"ops.json":            `[{"name":"Joel","uuid":"aaaa","level":4}]`,
		"banned-players.json": `[{"name":"Ana","uuid":"bbbb","reason":"spam"}]`,
		"whitelist.json":      `broken`,
	}
	for name, content := range files {
		os.WriteFile(filepath.Join(dir, name), []byte(content), 0644)
	}
	got := Known(&storage.Server{DataPath: dir}, []Player{{Name: "Luz", UUID: "cccc"}})
	if len(got) != 3 || got[0].Name != "Luz" || !got[0].Online {
		t.Fatalf("%+v", got)
	}
	for _, p := range got {
		if p.Operator != (p.Name == "Joel") || p.Banned != (p.Name == "Ana") || (p.Banned && p.BanReason != "spam") {
			t.Errorf("%+v", p)
		}
	}
}
