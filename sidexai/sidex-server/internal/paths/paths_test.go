package paths

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestWorkspaceSlug(t *testing.T) {
	tests := []struct {
		input string
		want  string
	}{
		{"/Users/bob/code/myapp", "Users-bob-code-myapp"},
		{"/home/alice/projects/web", "home-alice-projects-web"},
		{"/tmp/test", "tmp-test"},
	}

	for _, tt := range tests {
		if runtime.GOOS == "windows" {
			tt.input = "C:" + tt.input
			tt.want = "C-" + tt.want
		}
		got := WorkspaceSlug(tt.input)
		if got != tt.want {
			t.Errorf("WorkspaceSlug(%q) = %q, want %q", tt.input, got, tt.want)
		}
	}
}

func TestWorkspaceSlugWindowsVolumes(t *testing.T) {
	if runtime.GOOS != "windows" {
		t.Skip("requires Windows path semantics")
	}
	for input, want := range map[string]string{
		`C:\Users\bob\myapp`: "C-Users-bob-myapp",
		`c:/Users/bob/myapp`: "C-Users-bob-myapp",
		`D:\Users\bob\myapp`: "D-Users-bob-myapp",
	} {
		if got := WorkspaceSlug(input); got != want {
			t.Errorf("WorkspaceSlug(%q) = %q, want %q", input, got, want)
		}
	}
}

func TestProjectDir(t *testing.T) {
	os.Setenv("SIDEX_HOME", "/tmp/test-sidex-home")
	defer os.Unsetenv("SIDEX_HOME")

	workspace, slug := "/Users/bob/code/myapp", "Users-bob-code-myapp"
	if runtime.GOOS == "windows" {
		workspace, slug = "C:"+workspace, "C-"+slug
	}
	got := ProjectDir(workspace)
	want := filepath.Join("/tmp/test-sidex-home", "projects", slug)
	if got != want {
		t.Errorf("ProjectDir = %q, want %q", got, want)
	}
}

func TestProjectMemoryMD(t *testing.T) {
	os.Setenv("SIDEX_HOME", "/tmp/test-sidex-home")
	defer os.Unsetenv("SIDEX_HOME")

	workspace, slug := "/Users/bob/code/myapp", "Users-bob-code-myapp"
	if runtime.GOOS == "windows" {
		workspace, slug = "C:"+workspace, "C-"+slug
	}
	got := ProjectMemoryMD(workspace)
	want := filepath.Join("/tmp/test-sidex-home", "projects", slug, "memory.md")
	if got != want {
		t.Errorf("ProjectMemoryMD = %q, want %q", got, want)
	}
}

func TestSidexHomeDefault(t *testing.T) {
	os.Unsetenv("SIDEX_HOME")
	home, _ := os.UserHomeDir()
	got := SidexHome()
	want := filepath.Join(home, ".sidex")
	if got != want {
		t.Errorf("SidexHome() = %q, want %q", got, want)
	}
}

func TestSidexHomeOverride(t *testing.T) {
	os.Setenv("SIDEX_HOME", "/custom/path")
	defer os.Unsetenv("SIDEX_HOME")

	got := SidexHome()
	if got != "/custom/path" {
		t.Errorf("SidexHome() = %q, want /custom/path", got)
	}
}
