package ssh

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"path"
	"sort"
	"time"

	"github.com/pkg/sftp"
	"golang.org/x/crypto/ssh"
)

const (
	maxListEntries = 1024
	maxListBytes   = 1 << 20
	maxListPacket  = 256 << 10
	maxListRounds  = maxListEntries + 8
	listTimeout    = time.Minute
)

type listLimitError struct {
	reason string
}

func (e listLimitError) Error() string { return e.reason }

type sftpWire struct {
	r    io.Reader
	w    io.Writer
	next uint32
}

func (c *sftpWire) id() uint32 {
	c.next++
	return c.next
}

func (c *sftpWire) write(kind byte, payload []byte) error {
	packet := make([]byte, 5+len(payload))
	binary.BigEndian.PutUint32(packet[:4], uint32(len(payload)+1))
	packet[4] = kind
	copy(packet[5:], payload)
	_, err := c.w.Write(packet)
	return err
}

func (c *sftpWire) read() (byte, []byte, error) {
	var header [4]byte
	if _, err := io.ReadFull(c.r, header[:]); err != nil {
		return 0, nil, err
	}
	n := binary.BigEndian.Uint32(header[:])
	if n == 0 || n > maxListPacket {
		return 0, nil, fmt.Errorf("sftp: invalid packet length %d", n)
	}
	packet := make([]byte, n)
	if _, err := io.ReadFull(c.r, packet); err != nil {
		return 0, nil, err
	}
	return packet[0], packet[1:], nil
}

func sftpUint32(data []byte) (uint32, []byte, error) {
	if len(data) < 4 {
		return 0, nil, errors.New("sftp: short packet")
	}
	return binary.BigEndian.Uint32(data[:4]), data[4:], nil
}

func sftpUint64(data []byte) (uint64, []byte, error) {
	if len(data) < 8 {
		return 0, nil, errors.New("sftp: short packet")
	}
	return binary.BigEndian.Uint64(data[:8]), data[8:], nil
}

func sftpString(data []byte) (string, []byte, error) {
	n, rest, err := sftpUint32(data)
	if err != nil {
		return "", nil, err
	}
	if uint64(n) > uint64(len(rest)) {
		return "", nil, errors.New("sftp: short string")
	}
	return string(rest[:n]), rest[n:], nil
}

func appendSftpUint32(b []byte, v uint32) []byte {
	return append(b, byte(v>>24), byte(v>>16), byte(v>>8), byte(v))
}

func appendSftpString(b []byte, s string) []byte {
	b = appendSftpUint32(b, uint32(len(s)))
	return append(b, s...)
}

func parseSftpStatus(id uint32, data []byte) (uint32, string, error) {
	got, data, err := sftpUint32(data)
	if err != nil {
		return 0, "", err
	}
	if got != id {
		return 0, "", fmt.Errorf("sftp: unexpected response id %d", got)
	}
	code, data, err := sftpUint32(data)
	if err != nil {
		return 0, "", err
	}
	msg, _, err := sftpString(data)
	if err != nil {
		msg = ""
	}
	return code, msg, nil
}

func sftpStatusError(code uint32, msg string) error {
	status := &sftp.StatusError{Code: code}
	if msg != "" {
		return fmt.Errorf("sftp: %s: %w", msg, status)
	}
	return status
}

func parseSftpHandle(id uint32, data []byte) (string, error) {
	got, data, err := sftpUint32(data)
	if err != nil {
		return "", err
	}
	if got != id {
		return "", fmt.Errorf("sftp: unexpected response id %d", got)
	}
	handle, _, err := sftpString(data)
	return handle, err
}

func sftpKind(mode uint32) string {
	switch mode & 0170000 {
	case 0120000:
		return "symlink"
	case 0040000:
		return "dir"
	case 0100000:
		return "file"
	default:
		return "other"
	}
}

func parseSftpAttrs(data []byte) (attributes, []byte, error) {
	flags, data, err := sftpUint32(data)
	if err != nil {
		return attributes{}, nil, err
	}
	var attr attributes
	if flags&0x00000001 != 0 {
		size, rest, err := sftpUint64(data)
		if err != nil {
			return attributes{}, nil, err
		}
		attr.Size = size
		data = rest
	}
	if flags&0x00000002 != 0 {
		if _, data, err = sftpUint32(data); err != nil {
			return attributes{}, nil, err
		}
		if _, data, err = sftpUint32(data); err != nil {
			return attributes{}, nil, err
		}
	}
	if flags&0x00000004 != 0 {
		mode, rest, err := sftpUint32(data)
		if err != nil {
			return attributes{}, nil, err
		}
		attr.Kind = sftpKind(mode)
		attr.Permissions = mode & 07777
		data = rest
	}
	if flags&0x00000008 != 0 {
		if _, data, err = sftpUint32(data); err != nil {
			return attributes{}, nil, err
		}
		mtime, rest, err := sftpUint32(data)
		if err != nil {
			return attributes{}, nil, err
		}
		attr.Mtime = int64(mtime)
		data = rest
	}
	if flags&0x80000000 != 0 {
		count, rest, err := sftpUint32(data)
		if err != nil {
			return attributes{}, nil, err
		}
		data = rest
		if uint64(count) > uint64(len(data)) {
			return attributes{}, nil, errors.New("sftp: short attributes")
		}
		for range count {
			if _, data, err = sftpString(data); err != nil {
				return attributes{}, nil, err
			}
			if _, data, err = sftpString(data); err != nil {
				return attributes{}, nil, err
			}
		}
	}
	return attr, data, nil
}

func parseListNames(id uint32, data []byte, entries *[]attributes, totalBytes *int) error {
	got, data, err := sftpUint32(data)
	if err != nil {
		return err
	}
	if got != id {
		return fmt.Errorf("sftp: unexpected response id %d", got)
	}
	count, data, err := sftpUint32(data)
	if err != nil {
		return err
	}
	if count > maxListEntries || len(*entries)+int(count) > maxListEntries {
		return listLimitError{fmt.Sprintf("directory exceeds the %d entry limit", maxListEntries)}
	}
	for range count {
		name, rest, err := sftpString(data)
		if err != nil {
			return err
		}
		data = rest
		if _, rest, err = sftpString(data); err != nil {
			return err
		}
		data = rest
		attr, rest, err := parseSftpAttrs(data)
		if err != nil {
			return err
		}
		data = rest
		base := path.Base(name)
		if base == "." || base == ".." {
			continue
		}
		if len(base) > maxListBytes-*totalBytes {
			return listLimitError{fmt.Sprintf("directory names exceed the %d byte limit", maxListBytes)}
		}
		*totalBytes += len(base)
		attr.Name = base
		*entries = append(*entries, attr)
	}
	return nil
}

func listSFTP(ctx context.Context, client *ssh.Client, dir string) ([]attributes, error) {
	active, err := client.NewSession()
	if err != nil {
		return nil, err
	}
	defer active.Close()
	defer context.AfterFunc(ctx, func() { _ = active.Close() })()
	active.Stderr = io.Discard
	stdin, err := active.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdout, err := active.StdoutPipe()
	if err != nil {
		return nil, err
	}
	if err := active.RequestSubsystem("sftp"); err != nil {
		return nil, err
	}
	wire := &sftpWire{r: stdout, w: stdin}
	var initPayload [4]byte
	binary.BigEndian.PutUint32(initPayload[:], 3)
	if err := wire.write(1, initPayload[:]); err != nil {
		return nil, err
	}
	typ, data, err := wire.read()
	if err != nil {
		return nil, err
	}
	if typ != 2 {
		return nil, fmt.Errorf("sftp: unexpected init response %d", typ)
	}
	version, _, err := sftpUint32(data)
	if err != nil {
		return nil, err
	}
	if version != 3 {
		return nil, fmt.Errorf("sftp: unsupported version %d", version)
	}
	openID := wire.id()
	payload := appendSftpUint32(nil, openID)
	payload = appendSftpString(payload, dir)
	if err := wire.write(11, payload); err != nil {
		return nil, err
	}
	typ, data, err = wire.read()
	if err != nil {
		return nil, err
	}
	var handle string
	switch typ {
	case 101:
		code, msg, err := parseSftpStatus(openID, data)
		if err != nil {
			return nil, err
		}
		if code == 0 {
			return nil, errors.New("sftp: missing directory handle")
		}
		return nil, sftpStatusError(code, msg)
	case 102:
		handle, err = parseSftpHandle(openID, data)
		if err != nil {
			return nil, err
		}
	default:
		return nil, fmt.Errorf("sftp: unexpected opendir response %d", typ)
	}
	entries := make([]attributes, 0, 16)
	totalBytes := 0
	for round := 0; ; round++ {
		if round >= maxListRounds {
			return nil, listLimitError{fmt.Sprintf("directory listing exceeds %d read rounds", maxListRounds)}
		}
		readID := wire.id()
		request := appendSftpUint32(nil, readID)
		request = appendSftpString(request, handle)
		if err := wire.write(12, request); err != nil {
			return nil, err
		}
		typ, data, err = wire.read()
		if err != nil {
			return nil, err
		}
		switch typ {
		case 104:
			if err := parseListNames(readID, data, &entries, &totalBytes); err != nil {
				return nil, err
			}
		case 101:
			code, msg, err := parseSftpStatus(readID, data)
			if err != nil {
				return nil, err
			}
			if code == 0 || code == 1 {
				sort.Slice(entries, func(i, j int) bool { return entries[i].Name < entries[j].Name })
				return entries, nil
			}
			return nil, sftpStatusError(code, msg)
		default:
			return nil, fmt.Errorf("sftp: unexpected readdir response %d", typ)
		}
	}
}
