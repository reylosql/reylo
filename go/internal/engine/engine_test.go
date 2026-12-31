package engine

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// archive packs files as the release packs a platform's binary: a gzipped tar.
func archive(t *testing.T, files map[string]string) []byte {
	var b bytes.Buffer
	zw := gzip.NewWriter(&b)
	tw := tar.NewWriter(zw)
	for name, body := range files {
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: 0o755, Size: int64(len(body)), Typeflag: tar.TypeReg}); err != nil {
			t.Fatal(err)
		}
		tw.Write([]byte(body))
	}
	tw.Close()
	zw.Close()
	return b.Bytes()
}

func TestSum(t *testing.T) {
	sums := "aaa  reylo-darwin-arm64.tar.gz\nbbb  reylo-linux-x64-musl.tar.gz\n"
	if got, ok := sum(sums, "reylo-linux-x64-musl.tar.gz"); !ok || got != "bbb" {
		t.Errorf("sum: %q %v", got, ok)
	}
	if _, ok := sum(sums, "reylo-linux-x64.tar.gz"); ok {
		t.Error("sum found an asset the file doesn't list")
	}
}

func TestUnpack(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "reylo-test")
	if err := unpack(archive(t, map[string]string{"bin/" + exeName(): "engine", "README.md": "x"}), dir); err != nil {
		t.Fatal(err)
	}
	if b, err := os.ReadFile(filepath.Join(dir, exeName())); err != nil || string(b) != "engine" {
		t.Fatalf("unpacked %q %v", b, err)
	}
	// A second run that loses the race to the first keeps the first's binary.
	if err := unpack(archive(t, map[string]string{exeName(): "other"}), dir); err != nil {
		t.Fatal(err)
	}
	if err := unpack(archive(t, map[string]string{"README.md": "x"}), filepath.Join(t.TempDir(), "none")); err == nil {
		t.Error("an archive with no binary unpacked")
	}
}

func TestAssetName(t *testing.T) {
	name, err := assetName()
	if err != nil {
		t.Skip(err)
	}
	if !bytes.HasPrefix([]byte(name), []byte("reylo-")) || filepath.Ext(name) != ".gz" {
		t.Errorf("asset %q", name)
	}
}

// TestEngineVersion refuses a REYLO_ENGINE_PATH binary of another version than the module's.
func TestEngineVersion(t *testing.T) {
	if exeName() != "reylo" {
		t.Skip("the stand-in engine is a shell script")
	}
	dir := t.TempDir()
	for version, ok := range map[string]bool{Version: true, "0.0.1": false} {
		bin := filepath.Join(dir, "reylo-"+version)
		if err := os.WriteFile(bin, []byte("#!/bin/sh\necho reylo "+version+"\n"), 0o755); err != nil {
			t.Fatal(err)
		}
		t.Setenv("REYLO_ENGINE_PATH", bin)
		got, err := Path()
		if ok && (err != nil || got != bin) || !ok && err == nil {
			t.Errorf("reylo %s: %q %v", version, got, err)
		}
	}
}

// TestInstall downloads a release's archive once, checked against its SHA256SUMS, from a server laid
// out as a GitHub release is, and runs the cached binary after that.
func TestInstall(t *testing.T) {
	const asset = "reylo-test-x64.tar.gz"
	good := archive(t, map[string]string{exeName(): "engine"})
	served := map[string][]byte{}
	requests := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests++
		body, ok := served[r.URL.Path]
		if !ok {
			http.NotFound(w, r)
			return
		}
		w.Write(body)
	}))
	defer srv.Close()
	release := func(archive []byte, listed string) {
		h := sha256.Sum256(good)
		served["/v1/SHA256SUMS"] = []byte(hex.EncodeToString(h[:]) + "  " + listed + "\n")
		served["/v1/"+asset] = archive
	}
	cache := t.TempDir()

	release(archive(t, map[string]string{exeName(): "tampered"}), asset)
	if _, err := install(srv.URL+"/v1", cache, asset); err == nil {
		t.Fatal("an archive that doesn't match SHA256SUMS was installed")
	}
	release(good, "reylo-other.tar.gz")
	if _, err := install(srv.URL+"/v1", cache, asset); err == nil {
		t.Fatal("an archive SHA256SUMS doesn't list was installed")
	}

	release(good, asset)
	bin, err := install(srv.URL+"/v1", cache, asset)
	if err != nil {
		t.Fatal(err)
	}
	if b, err := os.ReadFile(bin); err != nil || string(b) != "engine" {
		t.Fatalf("installed %q %v", b, err)
	}
	before := requests
	if again, err := install(srv.URL+"/v1", cache, asset); err != nil || again != bin || requests != before {
		t.Fatalf("the cached binary: %q %v, %d more requests", again, err, requests-before)
	}
	// A cache that lost its binary is unpacked again.
	os.Remove(bin)
	if again, err := install(srv.URL+"/v1", cache, asset); err != nil || again != bin || !exists(bin) {
		t.Fatalf("a damaged cache: %q %v", again, err)
	}
}

// TestDownload asks again where the server or the connection fails, and not for what isn't there.
func TestDownload(t *testing.T) {
	defer func(d time.Duration) { retryAfter = d }(retryAfter)
	retryAfter = time.Millisecond
	asked := map[string]int{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked[r.URL.Path]++
		switch {
		case r.URL.Path == "/missing":
			http.NotFound(w, r)
		case r.URL.Path == "/down" || r.URL.Path == "/bad" && asked["/bad"] < 3:
			w.WriteHeader(http.StatusBadGateway)
		case r.URL.Path == "/cut" && asked["/cut"] == 1:
			// Half of what it says it sends.
			w.Header().Set("Content-Length", "12")
			w.Write([]byte("engine"))
		default:
			w.Write([]byte("engine"))
		}
	}))
	defer srv.Close()
	for path, want := range map[string]struct {
		asked int
		body  string
	}{"/there": {1, "engine"}, "/bad": {3, "engine"}, "/cut": {2, "engine"}, "/missing": {1, ""}, "/down": {4, ""}} {
		body, err := download(srv.URL + path)
		if asked[path] != want.asked || string(body) != want.body || (err != nil) != (want.body == "") {
			t.Errorf("%s: %q %v, asked %d times", path, body, err, asked[path])
		}
	}
}
