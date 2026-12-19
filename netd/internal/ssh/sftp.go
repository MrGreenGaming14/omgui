package ssh

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"os"
	"path"

	"github.com/pkg/sftp"
	"golang.org/x/crypto/ssh"
)

const maxFile = 8 << 20

func (s *session) sftpClient() (*sftp.Client, error) {
	s.sftpMu.Lock()
	defer s.sftpMu.Unlock()
	if s.sftp == nil {
		c, err := sftp.NewClient(s.client())
		if err != nil {
			return nil, rpc("Closed", "sftp on %s: %v", s.host, err)
		}
		s.sftp = c
	}
	return s.sftp, nil
}

func sftpErrorCode(err error) string {
	var status *sftp.StatusError
	if !errors.As(err, &status) && !errors.Is(err, os.ErrNotExist) && !errors.Is(err, os.ErrPermission) ||
		status != nil && (status.FxCode() == sftp.ErrSSHFxConnectionLost || status.FxCode() == sftp.ErrSSHFxNoConnection || status.FxCode() == sftp.ErrSSHFxBadMessage) {
		return "Closed"
	}
	return "Io"
}

func (s *session) invalidateSFTP(client *sftp.Client) {
	s.sftpMu.Lock()
	defer s.sftpMu.Unlock()
	if client == nil {
		if s.sftp != nil {
			_ = s.sftp.Close()
			s.sftp = nil
		}
		return
	}
	if s.sftp == client {
		s.sftp = nil
		_ = client.Close()
	}
}

func (s *session) sftpError(client *sftp.Client, op, path string, err error) error {
	code := sftpErrorCode(err)
	if code == "Closed" {
		s.invalidateSFTP(client)
	}
	return rpc(code, "sftp on %s: %s %s: %v", s.host, op, path, err)
}

func (s *session) listError(op, path string, err error) error {
	var refused *ssh.OpenChannelError
	if errors.As(err, &refused) {
		return rpc("Busy", "sftp on %s: %s %s: %v", s.host, op, path, err)
	}
	return rpc(sftpErrorCode(err), "sftp on %s: %s %s: %v", s.host, op, path, err)
}

func (s *Service) withSFTP(r request, f func(*sftp.Client) (any, error), op string) (any, error) {
	session, err := s.lookup(r.Session)
	if err != nil {
		return nil, err
	}
	release, err := s.acquireOperation(session.host)
	if err != nil {
		return nil, err
	}
	defer release()
	client, err := session.sftpClient()
	if err != nil {
		return nil, err
	}
	out, err := f(client)
	if err != nil {
		var large fileTooLarge
		if errors.As(err, &large) {
			return nil, rpc("InvalidArgument", "file %s is %d bytes, over the %d byte limit", r.Path, large, maxFile)
		}
		return nil, session.sftpError(client, op, r.Path, err)
	}
	return out, nil
}

type fileTooLarge int64

func (e fileTooLarge) Error() string { return fmt.Sprintf("file size %d exceeds %d", e, maxFile) }

type attributes struct {
	Name        string `json:"name"`
	Kind        string `json:"kind"`
	Size        uint64 `json:"size"`
	Mtime       int64  `json:"mtime"`
	Permissions uint32 `json:"permissions"`
}

func fileAttrs(info os.FileInfo) attributes {
	mode := info.Mode()
	kind := "other"
	switch {
	case mode&os.ModeSymlink != 0:
		kind = "symlink"
	case mode.IsDir():
		kind = "dir"
	case mode.IsRegular():
		kind = "file"
	}
	stat := info.Sys().(*sftp.FileStat)
	return attributes{info.Name(), kind, stat.Size, int64(stat.Mtime), stat.Mode & 07777}
}

func (s *Service) sftpRealpath(_ context.Context, r request) (any, error) {
	return s.withSFTP(r, func(c *sftp.Client) (any, error) { return c.RealPath(r.Path) }, "realpath")
}

func (s *Service) sftpStat(_ context.Context, r request) (any, error) {
	return s.withSFTP(r, func(c *sftp.Client) (any, error) {
		stat := c.Lstat
		if r.Follow {
			stat = c.Stat
		}
		info, err := stat(r.Path)
		if errors.Is(err, os.ErrNotExist) {
			return nil, nil
		}
		if err != nil {
			return nil, err
		}
		return fileAttrs(info), nil
	}, "stat")
}

func (s *Service) sftpRead(_ context.Context, r request) (any, error) {
	return s.withSFTP(r, func(c *sftp.Client) (any, error) {
		f, err := c.Open(r.Path)
		if err != nil {
			return nil, err
		}
		data, err := readSFTP(f)
		closeErr := f.Close()
		if err != nil {
			return nil, err
		}
		if closeErr != nil {
			return nil, closeErr
		}
		return data, nil
	}, "read")
}

func readSFTP(f *sftp.File) ([]byte, error) {
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if size := info.Size(); size > maxFile {
		return nil, fileTooLarge(size)
	}
	data, err := io.ReadAll(io.LimitReader(f, maxFile+1))
	if len(data) > maxFile {
		return nil, fileTooLarge(len(data))
	}
	return data, err
}

func (s *Service) sftpList(ctx context.Context, r request) (any, error) {
	session, err := s.lookup(r.Session)
	if err != nil {
		return nil, err
	}
	release, err := s.acquireOperation(session.host)
	if err != nil {
		return nil, err
	}
	defer release()
	ctx, stop := context.WithTimeout(ctx, listTimeout)
	defer stop()
	out, err := listSFTP(ctx, session.client(), r.Path)
	if err != nil {
		if ctx.Err() != nil {
			return nil, rpc("Timeout", "sftp on %s: list %s did not finish within %s", session.host, r.Path, listTimeout)
		}
		var limit listLimitError
		if errors.As(err, &limit) {
			return nil, rpc("InvalidArgument", "sftp on %s: list %s: %v", session.host, r.Path, limit)
		}
		return nil, session.listError("list", r.Path, err)
	}
	return out, nil
}

func (s *Service) sftpWrite(_ context.Context, r request) (any, error) {
	if len(r.Data) > maxFile {
		return nil, rpc("InvalidArgument", "file %s is %d bytes, over the %d byte limit", r.Path, len(r.Data), maxFile)
	}
	return s.withSFTP(r, func(c *sftp.Client) (any, error) { return writeSFTP(c, r.Path, r.Data) }, "write")
}

func writeSFTP(c *sftp.Client, target string, data []byte) (string, error) {
	info, err := c.Lstat(target)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return "", err
	}
	var random [16]byte
	if _, err := rand.Read(random[:]); err != nil {
		return "", err
	}
	tmp := path.Join(path.Dir(target), fmt.Sprintf(".omgui-%x.tmp", random))
	f, err := c.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_EXCL)
	if err == nil {
		defer c.Remove(tmp)
		var chmodErr error
		if info != nil {
			chmodErr = f.Chmod(info.Mode())
		}
		if chmodErr != nil {
			_ = f.Close()
			return "", chmodErr
		}
		if err := writeAndClose(f, data); err != nil {
			return "", err
		}
		renameErr := renameSFTP(c, tmp, target)
		if renameErr == nil {
			return "atomic", nil
		}
		if !canFallback(renameErr) {
			return "", renameErr
		}
	} else if !canFallback(err) && !errors.Is(err, os.ErrPermission) && !errors.Is(err, os.ErrNotExist) {
		return "", err
	}
	f, err = c.OpenFile(target, os.O_WRONLY|os.O_CREATE|os.O_TRUNC)
	if err != nil {
		return "", err
	}
	return "in_place", writeAndClose(f, data)
}

func canFallback(err error) bool {
	var status *sftp.StatusError
	return errors.As(err, &status) && (status.FxCode() == sftp.ErrSSHFxFailure || status.FxCode() == sftp.ErrSSHFxOpUnsupported)
}

func renameSFTP(c *sftp.Client, from, to string) error {
	if _, ok := c.HasExtension("posix-rename@openssh.com"); ok {
		if err := c.PosixRename(from, to); !canFallback(err) {
			return err
		}
	}
	return c.Rename(from, to)
}

func writeAndClose(f *sftp.File, data []byte) error {
	_, writeErr := io.Copy(f, bytes.NewReader(data))
	return errors.Join(writeErr, f.Close())
}
