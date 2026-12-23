package players

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"image"
	"image/draw"
	"image/png"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	faceLifetime  = 6 * time.Hour
	faceRetry     = 10 * time.Minute // After a failure or for players without skin
	maxFaces      = 2000
	maxFaceBytes  = 1 << 20
	faceDownloads = 4
)

var errNoSkin = errors.New("the player has no skin")

// Faces gets the faces of the players from their skins. They are downloaded in
// the background from the services of the game and kept in memory.
type Faces struct {
	client *http.Client
	slots  chan struct{}

	mu    sync.Mutex
	faces map[string]*face
}

type face struct {
	png     []byte
	expires time.Time
	loading bool
}

// NewFaces creates an empty collection.
func NewFaces() *Faces {
	return &Faces{
		client: &http.Client{Timeout: 10 * time.Second},
		slots:  make(chan struct{}, faceDownloads),
		faces:  make(map[string]*face),
	}
}

// Get returns the face of a player as an 8x8 PNG, or nil if it is not known
// yet. In that case it starts looking for it.
func (f *Faces) Get(name, uuid string) []byte {
	f.mu.Lock()
	defer f.mu.Unlock()

	known := f.faces[uuid]
	if known == nil {
		if len(f.faces) >= maxFaces {
			for id, old := range f.faces {
				if !old.loading {
					delete(f.faces, id)
					break
				}
			}
		}
		known = &face{}
		f.faces[uuid] = known
	}
	if !known.loading && time.Now().After(known.expires) {
		known.loading = true
		go f.load(known, name, uuid)
	}
	return known.png
}

func (f *Faces) load(known *face, name, uuid string) {
	f.slots <- struct{}{}
	defer func() { <-f.slots }()

	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	data, err := f.download(ctx, name, uuid)

	f.mu.Lock()
	defer f.mu.Unlock()
	known.loading = false
	if err != nil {
		known.expires = time.Now().Add(faceRetry)
		return
	}
	known.png = data
	known.expires = time.Now().Add(faceLifetime)
}

func (f *Faces) download(ctx context.Context, name, uuid string) ([]byte, error) {
	texture, err := f.skinURL(ctx, name, uuid)
	if err != nil {
		return nil, err
	}
	// The address comes from another service: only follow it to the game's own
	parsed, err := url.Parse(texture)
	if err != nil || parsed.Host != "textures.minecraft.net" {
		return nil, errNoSkin
	}
	parsed.Scheme = "https"
	data, err := f.get(ctx, parsed.String())
	if err != nil {
		return nil, err
	}
	return cropFace(data)
}

func (f *Faces) skinURL(ctx context.Context, name, uuid string) (string, error) {
	if IsBedrock(uuid) {
		xuid, err := strconv.ParseUint(strings.ReplaceAll(uuid, "-", "")[16:], 16, 64)
		if err != nil {
			return "", err
		}
		var skin struct {
			TextureID string `json:"texture_id"`
		}
		if err := f.getJSON(ctx, fmt.Sprintf("https://api.geysermc.org/v2/skin/%d", xuid), &skin); err != nil {
			return "", err
		}
		if skin.TextureID == "" {
			return "", errNoSkin
		}
		return "https://textures.minecraft.net/texture/" + url.PathEscape(skin.TextureID), nil
	}

	id := strings.ReplaceAll(uuid, "-", "")
	if len(id) != 32 {
		return "", errNoSkin
	}
	if id[12] != '4' {
		// Servers without account validation invent the UUID: look for the name
		if !validName.MatchString(name) {
			return "", errNoSkin
		}
		var account struct {
			ID string `json:"id"`
		}
		if err := f.getJSON(ctx, "https://api.mojang.com/users/profiles/minecraft/"+url.PathEscape(name), &account); err != nil {
			return "", err
		}
		id = account.ID
	}

	var profile struct {
		Properties []struct {
			Name  string `json:"name"`
			Value string `json:"value"`
		} `json:"properties"`
	}
	if err := f.getJSON(ctx, "https://sessionserver.mojang.com/session/minecraft/profile/"+url.PathEscape(id), &profile); err != nil {
		return "", err
	}
	for _, p := range profile.Properties {
		if p.Name != "textures" {
			continue
		}
		data, err := base64.StdEncoding.DecodeString(p.Value)
		if err != nil {
			return "", err
		}
		var textures struct {
			Textures struct {
				Skin struct {
					URL string `json:"url"`
				} `json:"SKIN"`
			} `json:"textures"`
		}
		if err := json.Unmarshal(data, &textures); err != nil {
			return "", err
		}
		if textures.Textures.Skin.URL != "" {
			return textures.Textures.Skin.URL, nil
		}
	}
	return "", errNoSkin
}

func (f *Faces) get(ctx context.Context, address string) ([]byte, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, address, nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", "Cubel (Minecraft server panel)")
	resp, err := f.client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("%s answered %s", req.URL.Host, resp.Status)
	}
	return io.ReadAll(io.LimitReader(resp.Body, maxFaceBytes))
}

func (f *Faces) getJSON(ctx context.Context, address string, into any) error {
	data, err := f.get(ctx, address)
	if err != nil {
		return err
	}
	return json.Unmarshal(data, into)
}

// cropFace cuts the face and the hat over it out of a skin.
func cropFace(skin []byte) ([]byte, error) {
	config, err := png.DecodeConfig(bytes.NewReader(skin))
	if err != nil {
		return nil, err
	}
	// 64x64, 64x32 for the oldest ones, or 128x128 from Bedrock
	if config.Width < 64 || config.Width > 1024 || config.Width%64 != 0 || config.Height < config.Width/2 {
		return nil, errNoSkin
	}
	decoded, err := png.Decode(bytes.NewReader(skin))
	if err != nil {
		return nil, err
	}
	side := config.Width / 8
	origin := decoded.Bounds().Min
	result := image.NewNRGBA(image.Rect(0, 0, side, side))
	draw.Draw(result, result.Bounds(), decoded, origin.Add(image.Pt(side, side)), draw.Src)
	hat := image.Rect(5*side, side, 6*side, 2*side).Add(origin)
	// The oldest skins have no transparency, and the game ignores their hat
	if config.Height >= config.Width || !opaque(decoded, hat) {
		draw.Draw(result, result.Bounds(), decoded, hat.Min, draw.Over)
	}

	var out bytes.Buffer
	if err := png.Encode(&out, result); err != nil {
		return nil, err
	}
	return out.Bytes(), nil
}

func opaque(img image.Image, area image.Rectangle) bool {
	for y := area.Min.Y; y < area.Max.Y; y++ {
		for x := area.Min.X; x < area.Max.X; x++ {
			if _, _, _, a := img.At(x, y).RGBA(); a != 0xffff {
				return false
			}
		}
	}
	return true
}
