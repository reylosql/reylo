package engine

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"os"
	"path/filepath"
	"testing"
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
