package sshtest

import (
	"errors"
	"io"
	"os"
	"path"
	"path/filepath"
	"strings"

	"github.com/pkg/sftp"
)

type sftpFiles struct {
	root    string
	inPlace bool
}

func (s sftpFiles) local(name string) string {
	return filepath.Join(s.root, filepath.FromSlash(strings.TrimPrefix(path.Clean("/"+name), "/")))
}

// Tests simulate symlink metadata with small companion files. This exercises
// the same remote REALPATH behavior even on Windows without symlink privilege.
func (s sftpFiles) resolve(name string, followLast bool) (string, error) {
	name = path.Clean("/" + name)
	for hops := 0; hops < 32; hops++ {
		parts := strings.Split(strings.TrimPrefix(name, "/"), "/")
		prefix := "/"
		resolved := true
		for i, part := range parts {
			if i == len(parts)-1 && !followLast {
				break
			}
			prefix = path.Join(prefix, part)
			target, err := os.ReadFile(s.local(prefix) + ".omgui-link")
			if errors.Is(err, os.ErrNotExist) {
				continue
			}
			if err != nil {
				return "", err
			}
			dest := string(target)
			if !path.IsAbs(dest) {
				dest = path.Join(path.Dir(prefix), dest)
			}
			name = path.Join(append([]string{dest}, parts[i+1:]...)...)
			resolved = false
			break
		}
		if resolved {
			return name, nil
		}
	}
	return "", errors.New("test symlink loop")
}

func (s sftpFiles) RealPath(name string) (string, error) {
	real, err := s.resolve(name, true)
	if err != nil {
		return "", err
	}
	_, err = os.Stat(s.local(real))
	return real, err
}

func (s sftpFiles) Fileread(r *sftp.Request) (io.ReaderAt, error) {
	real, err := s.resolve(r.Filepath, true)
	if err != nil {
		return nil, err
	}
	return os.Open(s.local(real))
}

func (s sftpFiles) Filewrite(r *sftp.Request) (io.WriterAt, error) {
	p := r.Pflags()
	flags := os.O_WRONLY
	if p.Read {
		flags = os.O_RDWR
	}
	if p.Creat {
		flags |= os.O_CREATE
	}
	if p.Excl {
		flags |= os.O_EXCL
	}
	if p.Trunc {
		flags |= os.O_TRUNC
	}
	real, err := s.resolve(r.Filepath, true)
	if err != nil {
		return nil, err
	}
	return os.OpenFile(s.local(real), flags, 0600)
}

func (s sftpFiles) Filecmd(r *sftp.Request) error {
	switch r.Method {
	case "Setstat":
		if r.AttrFlags().Permissions {
			return os.Chmod(s.local(r.Filepath), r.Attributes().FileMode())
		}
		return nil
	case "Rename":
		if _, err := os.Lstat(s.local(r.Target)); err == nil {
			return sftp.ErrSSHFxFailure
		}
		return os.Rename(s.local(r.Filepath), s.local(r.Target))
	case "Remove":
		return os.Remove(s.local(r.Filepath))
	default:
		return sftp.ErrSSHFxOpUnsupported
	}
}

func (s sftpFiles) PosixRename(r *sftp.Request) error {
	if s.inPlace {
		return sftp.ErrSSHFxOpUnsupported
	}
	return os.Rename(s.local(r.Filepath), s.local(r.Target))
}

type fileList []os.FileInfo

func (list fileList) ListAt(out []os.FileInfo, offset int64) (int, error) {
	if offset >= int64(len(list)) {
		return 0, io.EOF
	}
	n := copy(out, list[offset:])
	if int(offset)+n == len(list) {
		return n, io.EOF
	}
	return n, nil
}

func (s sftpFiles) Filelist(r *sftp.Request) (sftp.ListerAt, error) {
	real, err := s.resolve(r.Filepath, true)
	if err != nil {
		return nil, err
	}
	if r.Method == "List" {
		entries, err := os.ReadDir(s.local(real))
		if err != nil {
			return nil, err
		}
		list := make(fileList, 0, len(entries))
		for _, entry := range entries {
			info, err := entry.Info()
			if err != nil {
				return nil, err
			}
			list = append(list, info)
		}
		return list, nil
	}
	info, err := os.Stat(s.local(real))
	if err != nil {
		return nil, err
	}
	return fileList{info}, nil
}

func (s sftpFiles) Lstat(r *sftp.Request) (sftp.ListerAt, error) {
	real, err := s.resolve(r.Filepath, false)
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(s.local(real))
	if errors.Is(err, os.ErrNotExist) {
		if link, linkErr := os.Stat(s.local(real) + ".omgui-link"); linkErr == nil {
			return fileList{linkInfo{link}}, nil
		}
	}
	if err != nil {
		return nil, err
	}
	return fileList{info}, nil
}

type linkInfo struct{ os.FileInfo }

func (linkInfo) Mode() os.FileMode { return os.ModeSymlink | 0777 }
