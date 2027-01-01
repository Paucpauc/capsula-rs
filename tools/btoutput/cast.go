package main

import (
	"context"
	"crypto/rand"
	"crypto/tls"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"google.golang.org/protobuf/encoding/protowire"
	"io"
	"net"
	"net/http"
	"os/exec"
	"time"
)

const (
	receiverNS   = "urn:x-cast:com.google.cast.receiver"
	mediaNS      = "urn:x-cast:com.google.cast.media"
	connectionNS = "urn:x-cast:com.google.cast.tp.connection"
	heartbeatNS  = "urn:x-cast:com.google.cast.tp.heartbeat"
	appID        = "CC1AD845"
)

type fields = map[string]any

func send(c net.Conn, dest, ns string, body fields) error {
	payload, err := json.Marshal(body)
	if err != nil {
		return err
	}
	b := []byte{0, 0, 0, 0, 8, 0}
	for i, v := range []string{"sender-0", dest, ns} {
		b = protowire.AppendString(protowire.AppendTag(b, protowire.Number(i+2), protowire.BytesType), v)
	}
	b = append(b, 40, 0)
	b = protowire.AppendBytes(protowire.AppendTag(b, 6, protowire.BytesType), payload)
	binary.BigEndian.PutUint32(b, uint32(len(b)-4))
	c.SetWriteDeadline(time.Now().Add(3 * time.Second))
	_, err = c.Write(b)
	return err
}

type message struct {
	Type   string
	Status json.RawMessage
	Reason string
}

func receive(c net.Conn) (m message, err error) {
	var size uint32
	if err = binary.Read(c, binary.BigEndian, &size); err != nil {
		return
	}
	if size > 1<<20 {
		return m, errors.New("oversize frame")
	}
	b := make([]byte, size)
	if _, err = io.ReadFull(c, b); err != nil {
		return
	}
	for len(b) > 0 {
		num, typ, n := protowire.ConsumeTag(b)
		if n < 0 {
			return m, protowire.ParseError(n)
		}
		b = b[n:]
		if num == 6 && typ == protowire.BytesType {
			data, n := protowire.ConsumeBytes(b)
			if n < 0 {
				return m, protowire.ParseError(n)
			}
			return m, json.Unmarshal(data, &m)
		}
		n = protowire.ConsumeFieldValue(num, typ, b)
		if n < 0 {
			return m, protowire.ParseError(n)
		}
		b = b[n:]
	}
	return
}

// Only the selected receiver can pull this session's dedicated music monitor.
func serveAudio(ctx context.Context, l net.Listener, ip net.IP, path string) {
	server := &http.Server{ReadHeaderTimeout: 4 * time.Second, IdleTimeout: 5 * time.Second, MaxHeaderBytes: 8192}
	server.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		host, _, _ := net.SplitHostPort(r.RemoteAddr)
		if !ip.Equal(net.ParseIP(host)) || r.URL.Path != path {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "audio/flac")
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Access-Control-Allow-Origin", "*")
		if r.Method == "HEAD" || r.Method == "OPTIONS" {
			return
		}
		if r.Method != "GET" {
			w.WriteHeader(405)
			return
		}
		child, cancel := context.WithCancel(r.Context())
		defer cancel()
		rec := exec.CommandContext(child, "/usr/bin/parec", "--device=capsula_cast.monitor", "--raw", "--rate=44100", "--channels=2", "--format=s16le", "--latency-msec=100")
		// Use verbatim frames to keep the live stream moving even during silence.
		enc := exec.CommandContext(child, "/usr/bin/flac", "-0", "--disable-constant-subframes", "--disable-fixed-subframes", "--no-padding", "--force-raw-format", "--endian=little", "--sign=signed", "--channels=2", "--bps=16", "--sample-rate=44100", "--totally-silent", "-c", "-")
		pipe, err := rec.StdoutPipe()
		if err != nil {
			return
		}
		enc.Stdin = pipe
		audio, err := enc.StdoutPipe()
		if err != nil {
			return
		}
		if rec.Start() != nil {
			return
		}
		defer rec.Wait()
		defer cancel()
		if enc.Start() != nil {
			return
		}
		io.Copy(w, audio)
		cancel()
		enc.Wait()
	})
	go func() { <-ctx.Done(); server.Close() }()
	server.Serve(l)
}

type trackLabel struct {
	Title  string
	Artist string
}

func loadTrack(url string, request int, label trackLabel) fields {
	metadata := fields{"metadataType": 3, "title": label.Title}
	if label.Artist != "" {
		metadata["artist"] = label.Artist
	}
	media := fields{"contentId": fmt.Sprintf("%s?track=%d", url, request), "streamType": "LIVE", "contentType": "audio/flac", "metadata": metadata}
	return fields{"type": "LOAD", "requestId": request, "autoplay": true, "media": media}
}

func cast(ctx context.Context, id string, updates <-chan trackLabel) error {
	var ip net.IP
	for _, d := range discover() {
		if d.ID == id {
			ip = d.ip
			break
		}
	}
	if ip == nil {
		return errors.New("receiver not found")
	}
	// Cast receivers use self-signed certificates. Never send credentials.
	c, err := tls.DialWithDialer(&net.Dialer{Timeout: 3 * time.Second}, "tcp4", net.JoinHostPort(ip.String(), "8009"), &tls.Config{InsecureSkipVerify: true})
	if err != nil {
		return err
	}
	defer c.Close()
	local := c.LocalAddr().(*net.TCPAddr).IP
	l, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: local})
	if err != nil {
		return err
	}
	defer l.Close()
	nonce := make([]byte, 24)
	if _, err = rand.Read(nonce); err != nil {
		return err
	}
	path := "/" + hex.EncodeToString(nonce) + ".flac"
	stream, cancel := context.WithCancel(ctx)
	defer cancel()
	go serveAudio(stream, l, ip, path)
	connect := func(dest string) error {
		return send(c, dest, connectionNS, fields{"type": "CONNECT", "origin": fields{}})
	}
	if err = connect("receiver-0"); err != nil {
		return err
	}
	if err = send(c, "receiver-0", receiverNS, fields{"type": "LAUNCH", "appId": appID, "requestId": 1}); err != nil {
		return err
	}
	events := make(chan message)
	go func() {
		defer close(events)
		for {
			c.SetReadDeadline(time.Now().Add(18 * time.Second))
			m, e := receive(c)
			if e != nil {
				return
			}
			select {
			case events <- m:
			case <-stream.Done():
				return
			}
		}
	}()
	heartbeat := time.NewTicker(5 * time.Second)
	defer heartbeat.Stop()
	timeout := time.NewTimer(18 * time.Second)
	defer timeout.Stop()
	var transport, session string
	ready := false
	var pending, shown trackLabel
	request := 1
	loading := false
	// The default receiver ignores metadata edits to a playing queue item.
	// Keep the app session alive and reload only after a stable label change.
	var refresh <-chan time.Time
	load := func() error {
		request++
		shown = pending
		loading = true
		timeout.Reset(18 * time.Second)
		return send(c, transport, mediaNS, loadTrack("http://"+l.Addr().String()+path, request, shown))
	}
	defer func() {
		if session != "" {
			send(c, "receiver-0", receiverNS, fields{"type": "STOP", "sessionId": session, "requestId": 3})
		}
	}()
	for {
		select {
		case <-ctx.Done():
			return nil
		case label := <-updates:
			if label != pending {
				pending = label
				refresh = time.After(1200 * time.Millisecond)
			}
		case <-refresh:
			refresh = nil
			if transport != "" && !loading && shown != pending {
				if err = load(); err != nil {
					return err
				}
			}
		case <-timeout.C:
			return errors.New("receiver timeout")
		case <-heartbeat.C:
			if err = send(c, "receiver-0", heartbeatNS, fields{"type": "PING"}); err != nil {
				return err
			}
		case m, ok := <-events:
			if !ok {
				return io.EOF
			}
			switch m.Type {
			case "PING":
				if err = send(c, "receiver-0", heartbeatNS, fields{"type": "PONG"}); err != nil {
					return err
				}
			case "CLOSE", "LAUNCH_ERROR", "LOAD_FAILED", "LOAD_CANCELLED", "INVALID_REQUEST":
				return errors.New(m.Type + " " + m.Reason)
			case "RECEIVER_STATUS":
				var status struct {
					Applications []struct{ AppID, TransportID, SessionID string }
				}
				if json.Unmarshal(m.Status, &status) != nil {
					continue
				}
				found := false
				for _, a := range status.Applications {
					if a.AppID != appID || a.TransportID == "" {
						continue
					}
					if transport != "" {
						found = a.TransportID == transport
						break
					}
					found = true
					transport, session = a.TransportID, a.SessionID
					if err = connect(transport); err != nil {
						return err
					}
					if pending.Title == "" {
						pending.Title = "Капсула"
					}
					if err = load(); err != nil {
						return err
					}
				}
				if !found && transport != "" {
					session = ""
					return errors.New("receiver changed")
				}
			case "MEDIA_STATUS":
				var status []struct{ PlayerState, IdleReason string }
				if json.Unmarshal(m.Status, &status) != nil || len(status) == 0 {
					continue
				}
				state := status[0]
				if loading && state.PlayerState == "IDLE" && state.IdleReason == "INTERRUPTED" {
					continue
				}
				if state.PlayerState == "IDLE" && state.IdleReason != "" {
					return errors.New(state.IdleReason)
				}
				if state.PlayerState == "PLAYING" && loading {
					timeout.Stop()
					loading = false
					if pending != shown && refresh == nil {
						refresh = time.After(1200 * time.Millisecond)
					}
				}
				if state.PlayerState == "PLAYING" && !ready {
					ready = true
					fmt.Println("READY")
				}
			}
		}
	}
}
