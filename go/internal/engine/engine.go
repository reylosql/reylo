// Package engine finds the reylo engine binary of this module's version and runs it: the binary
// REYLO_ENGINE_PATH names, else the release archive for this platform, downloaded once into the
// user's cache and checked against the SHA256SUMS of the same release. Reylo's releases are
// immutable, so neither file can change once the release is published.
package engine

import (
	"archive/tar"
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"strings"
	"syscall"
	"time"
)

// Version is the reylo release this module runs, which is reylo's own version: scripts/build.ts
// refuses a checkout where it differs from package.json's.
const Version = "0.14.0"

const releases = "https://github.com/reylosql/reylo/releases/download"

// Path returns the engine binary to run, downloading it on first use.
func Path() (string, error) {
	if p := os.Getenv("REYLO_ENGINE_PATH"); p != "" {
		// The descriptors the generator reads are this version's: a binary of another is refused.
		out, err := exec.Command(p, "--version").Output()
		if err != nil {
			return "", fmt.Errorf("REYLO_ENGINE_PATH names %s, which does not run: %w", p, err)
		}
		if got := strings.TrimSpace(string(out)); got != "reylo "+Version {
			return "", fmt.Errorf("REYLO_ENGINE_PATH names %s, which is %s, and this module runs reylo %s", p, got, Version)
		}
		return p, nil
	}
	asset, err := assetName()
	if err != nil {
		return "", err
	}
	cache, err := os.UserCacheDir()
	if err != nil {
		return "", fmt.Errorf("no cache directory for the engine: %w (set REYLO_ENGINE_PATH)", err)
	}
	return install(fmt.Sprintf("%s/v%s", releases, Version), filepath.Join(cache, "reylo", Version), asset)
}

// install returns the binary of the release archive asset, unpacked into a directory of its own
// under cache, and downloads it from the release at base where it is not there yet.
func install(base, cache, asset string) (string, error) {
	dir := filepath.Join(cache, strings.TrimSuffix(asset, ".tar.gz"))
	bin := filepath.Join(dir, exeName())
	if exists(bin) {
		return bin, nil
	}
	// A directory without its binary is what a damaged cache leaves: it is unpacked again.
	if err := os.RemoveAll(dir); err != nil {
		return "", err
	}
	sums, err := download(base + "/SHA256SUMS")
	if err != nil {
		return "", err
	}
	want, ok := sum(string(sums), asset)
	if !ok {
		return "", fmt.Errorf("reylo %s has no release archive %s", Version, asset)
	}
	url := base + "/" + asset
	fmt.Fprintf(os.Stderr, "reylo: downloading the engine %s (%s)\n", Version, asset)
	archive, err := download(url)
	if err != nil {
		return "", err
	}
	got := sha256.Sum256(archive)
	if hex.EncodeToString(got[:]) != want {
		return "", fmt.Errorf("%s does not match the release's SHA256SUMS: refusing to run it", url)
	}
	if err := unpack(archive, dir); err != nil {
		return "", err
	}
	if !exists(bin) {
		return "", fmt.Errorf("unpacking the engine left no %s", bin)
	}
	return bin, nil
}

// command runs the engine, telling it that its version is this module's, so that it runs as it is
// rather than as the version a Cargo.lock above the working directory pins, and which
// program runs generate:go, which its help lists and a script of the project's may run.
func command(bin string, args ...string) *exec.Cmd {
	cmd := exec.Command(bin, args...)
	cmd.Env = append(os.Environ(), "REYLO_VERSION_MATCHED=1")
	if self, err := os.Executable(); err == nil {
		cmd.Env = append(cmd.Env, "REYLO_GO_MODULE="+self)
	}
	return cmd
}

// Run runs the engine with args, wired to this process's standard streams, and returns its exit code.
func Run(args []string) (int, error) {
	bin, err := Path()
	if err != nil {
		return 0, err
	}
	cmd := command(bin, args...)
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	// A signal meant for this process is the engine's, which passes it on to a command it runs and
	// ends after it.
	signals := make(chan os.Signal, 1)
	signal.Notify(signals, os.Interrupt, syscall.SIGTERM, syscall.SIGHUP)
	defer signal.Stop(signals)
	if err := cmd.Start(); err != nil {
		return 0, err
	}
	go func() {
		for s := range signals {
			_ = cmd.Process.Signal(s)
		}
	}()
	if err := cmd.Wait(); err != nil {
		var exit *exec.ExitError
		if errors.As(err, &exit) {
			// As a shell reports it.
			if status, ok := exit.Sys().(syscall.WaitStatus); ok && status.Signaled() {
				return 128 + int(status.Signal()), nil
			}
			return exit.ExitCode(), nil
		}
		return 0, err
	}
	return 0, nil
}

// Call answers one request of the engine's core, as `reylo engine <dialect> call` reads it from
// standard input, such as {"op": "config", "text": …}, which reads a project file as every other
// part of Reylo does. It returns the answer's JSON.
func Call(dialect string, request any) ([]byte, error) {
	bin, err := Path()
	if err != nil {
		return nil, err
	}
	in, err := json.Marshal(request)
	if err != nil {
		return nil, err
	}
	cmd := command(bin, "engine", dialect, "call")
	cmd.Stdin = bytes.NewReader(in)
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	out, err := cmd.Output()
	if err != nil {
		return nil, fmt.Errorf("reylo engine %s call: %w: %s", dialect, err, strings.TrimSpace(stderr.String()))
	}
	return out, nil
}

// Analyze runs `reylo analyze --format generator` on files and returns its standard output, a line for
// each statement: its file, its descriptor and the JSON Schemas its casts write. The engine reads a statement from
// reylo/.cache/ where that holds it, and writes each diagnostic to stderr itself; its exit code is returned beside the
// output, 1 when a statement has an error, and 2 when the database gives no answer and the cache holds none.
func Analyze(files []string, url string, stderr io.Writer) ([]byte, int, error) {
	bin, err := Path()
	if err != nil {
		return nil, 0, err
	}
	args := []string{"analyze", "--format", "generator"}
	if url != "" {
		args = append(args, "--url", url)
	}
	args = append(args, files...)
	var out bytes.Buffer
	cmd := command(bin, args...)
	cmd.Stdout, cmd.Stderr = &out, stderr
	if err := cmd.Run(); err != nil {
		var exit *exec.ExitError
		if errors.As(err, &exit) {
			if exit.ExitCode() == 2 && os.Getenv("REYLO_ENGINE_PATH") == "" && !released() {
				fmt.Fprintf(stderr, "This build of the generator is no release, and ran the engine of v%s, which may not print what it reads.\n  To build the engine of the same commit, in its checkout:\n    engine/build.sh --prepare\n    cargo build --release -p reylo-cli\n  To run it:\n    export REYLO_ENGINE_PATH=<checkout>/target/release/reylo\n", Version)
			}
			return out.Bytes(), exit.ExitCode(), nil
		}
		return nil, 0, err
	}
	return out.Bytes(), 0, nil
}

// released says whether this command was built from the module of its own version, whose release holds the engine
// it was tested with. A build of a commit between releases was tested with another.
func released() bool {
	info, ok := debug.ReadBuildInfo()
	return ok && info.Main.Version == "v"+Version
}

func sum(sums, asset string) (string, bool) {
	sc := bufio.NewScanner(strings.NewReader(sums))
	for sc.Scan() {
		f := strings.Fields(sc.Text())
		if len(f) == 2 && f[1] == asset {
			return f[0], true
		}
	}
	return "", false
}

// assetName is the release archive for this platform, named as the npm platform packages are.
func assetName() (string, error) {
	osName := map[string]string{"darwin": "darwin", "linux": "linux", "windows": "win32"}[runtime.GOOS]
	arch := map[string]string{"amd64": "x64", "arm64": "arm64"}[runtime.GOARCH]
	if osName == "" || arch == "" {
		return "", fmt.Errorf("reylo has no engine for %s/%s (set REYLO_ENGINE_PATH)", runtime.GOOS, runtime.GOARCH)
	}
	name := "reylo-" + osName + "-" + arch
	if runtime.GOOS == "linux" && musl() {
		name += "-musl"
	}
	return name + ".tar.gz", nil
}

// musl reports a Linux whose C library is musl, as Alpine's: Go's build tags can't tell.
func musl() bool {
	matches, _ := filepath.Glob("/lib/ld-musl-*.so.1")
	return len(matches) > 0
}

func exeName() string {
	if runtime.GOOS == "windows" {
		return "reylo.exe"
	}
	return "reylo"
}

// retryAfter is how long download waits before it asks again, twice as long each time.
var retryAfter = time.Second

// download returns what url holds. It asks up to four times where the server fails or the connection does, as GitHub's
// answers 502 now and then.
func download(url string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	for try, wait := 1, retryAfter; ; try, wait = try+1, wait*2 {
		body, again, err := fetch(ctx, url)
		if err == nil || !again || try == 4 {
			return body, err
		}
		select {
		case <-ctx.Done():
			return nil, err
		case <-time.After(wait):
		}
	}
}

// fetch asks for url once, and says whether asking again may do better.
func fetch(ctx context.Context, url string) (body []byte, again bool, err error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return nil, false, err
	}
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		return nil, true, fmt.Errorf("downloading the engine: %w (REYLO_ENGINE_PATH names a reylo %s binary to run instead)", err, Version)
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK {
		return nil, res.StatusCode >= 500 || res.StatusCode == http.StatusTooManyRequests, fmt.Errorf("downloading %s: %s", url, res.Status)
	}
	if body, err = io.ReadAll(res.Body); err != nil {
		return nil, true, fmt.Errorf("downloading %s: %w", url, err)
	}
	return body, false, nil
}

// unpack writes the archive's binary into dir through a temporary directory beside it, so a
// half-written binary is never found by the next run.
func unpack(archive []byte, dir string) error {
	if err := os.MkdirAll(filepath.Dir(dir), 0o755); err != nil {
		return err
	}
	tmp, err := os.MkdirTemp(filepath.Dir(dir), ".unpack-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	zr, err := gzip.NewReader(bytes.NewReader(archive))
	if err != nil {
		return err
	}
	tr := tar.NewReader(zr)
	found := false
	for {
		h, err := tr.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			return err
		}
		if filepath.Base(h.Name) != exeName() || h.Typeflag != tar.TypeReg {
			continue
		}
		f, err := os.OpenFile(filepath.Join(tmp, exeName()), os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o755)
		if err != nil {
			return err
		}
		if _, err := io.Copy(f, tr); err != nil {
			f.Close()
			return err
		}
		if err := f.Close(); err != nil {
			return err
		}
		found = true
	}
	if !found {
		return errors.New("the release archive holds no reylo binary")
	}
	if err := os.Rename(tmp, dir); err != nil && !exists(dir) {
		return err
	}
	return nil
}

func exists(p string) bool {
	_, err := os.Stat(p)
	return err == nil
}
