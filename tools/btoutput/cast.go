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
	"strconv"
	"sync/atomic"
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
	Type      string
	Status    json.RawMessage
	Reason    string
	RequestID int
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
func serveAudio(ctx context.Context, l net.Listener, ip net.IP, path string, current *atomic.Pointer[preroll]) {
	server := &http.Server{ReadHeaderTimeout: 4 * time.Second, IdleTimeout: 5 * time.Second, MaxHeaderBytes: 8192}
	server.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		host, _, _ := net.SplitHostPort(r.RemoteAddr)
		prefix := current.Load()
		if !ip.Equal(net.ParseIP(host)) || r.URL.Path != path || prefix == nil || r.URL.Query().Get("track") != prefix.track {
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
		rec := exec.CommandContext(child, "/usr/bin/parec", "--device=capsula_cast.monitor", "--raw", "--rate=44100", "--channels=2", "--format=s16le", "--latency-msec=40")
		// Use verbatim frames to keep the live stream moving even during silence.
		enc := exec.CommandContext(child, "/usr/bin/flac", "-0", "--disable-constant-subframes", "--disable-fixed-subframes", "--no-padding", "--force-raw-format", "--endian=little", "--sign=signed", "--channels=2", "--bps=16", "--sample-rate=44100", "--totally-silent", "-c", "-")
		pipe, err := rec.StdoutPipe()
		if err != nil {
			return
		}
		input, err := enc.StdinPipe()
		if err != nil {
			return
		}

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
		done := make(chan struct{})
		go func() { defer close(done); prefix.feed(input, pipe) }()
		io.Copy(w, audio)
		cancel()
		<-done
		enc.Wait()
	})
	go func() { <-ctx.Done(); server.Close() }()
	server.Serve(l)
}

type trackLabel struct {
	Title            string
	Artist           string
	URL, MIME, Cover string
	Live             bool
	Seq              uint64
}

func loadTrack(url string, request int, label trackLabel) fields {
	metadata := fields{"metadataType": 3, "title": label.Title}
	if label.Artist != "" {
		metadata["artist"] = label.Artist
	}
	media := fields{"contentId": fmt.Sprintf("%s?track=%d", url, request), "streamType": "LIVE", "contentType": "audio/flac", "metadata": metadata}
	if label.Cover != "" {
		metadata["images"] = []fields{{"url": label.Cover}}
	}
	if label.URL != "" {
		media["contentId"] = label.URL
		media["contentType"] = label.MIME
		if !label.Live {
			media["streamType"] = "BUFFERED"
		}
	}
	return fields{"type": "LOAD", "requestId": request, "autoplay": label.URL == "", "media": media}
}

func cast(ctx context.Context, id string, updates <-chan trackUpdate) error {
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
	var current atomic.Pointer[preroll]
	go serveAudio(stream, l, ip, path, &current)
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
	// Wait for the first source before starting a receiver stream.
	var first trackUpdate
	select {
	case first = <-updates:
	case <-ctx.Done():
		return nil
	case <-timeout.C:
		return errors.New("missing initial source")
	}
	pending := first.trackLabel
	var shown trackLabel
	request := 1
	loading := false
	var prefix *preroll
	var poll <-chan time.Time
	var previous int
	var rateRequest int
	var controls remote
	paused := first.Status == "paused" || first.Status == "idle"
	var retryNavigation <-chan time.Time
	var plain, fallback bool
	volume := max(0, min(100, first.Volume))
	var volumeRequest int
	var awaitingVolume, started bool
	var waitingRelay bool
	var loadRequest fields
	command := func(kind string, rate int) error {
		request++
		body := fields{"type": kind, "requestId": request, "mediaSessionId": prefix.session}
		if rate > 0 {
			body["playbackRate"] = rate
			rateRequest = request
		}
		return send(c, transport, mediaNS, body)
	}
	// The default receiver ignores metadata edits to a playing queue item.
	// Keep the app session alive and reload only after a stable label change.
	var refresh <-chan time.Time
	setLevel := func(mediaID, level int) error {
		request++
		volumeRequest = request
		awaitingVolume = true
		return send(c, transport, mediaNS, fields{"type": "SET_VOLUME", "requestId": request, "mediaSessionId": mediaID, "volume": fields{"level": float64(level) / 100}})
	}
	load := func() error {
		request++
		if prefix != nil {
			previous = prefix.session
		}
		prefix = &preroll{track: strconv.Itoa(request)}
		poll = nil
		awaitingVolume = false
		started = false
		waitingRelay = false
		if pending.URL != "" {
			current.Store(nil)
		} else {
			current.Store(prefix)
		}
		shown = pending
		loading = true
		timeout.Reset(18 * time.Second)
		retryNavigation = nil
		loadRequest = loadTrack("http://"+l.Addr().String()+path, request, shown)
		queue := controls.queue(loadRequest, "http://"+l.Addr().String()+path+"?track="+prefix.track)
		if plain {
			return send(c, transport, mediaNS, loadRequest)
		}
		return send(c, transport, mediaNS, queue)
	}
	relay := func() error {
		if !ready {
			fallback = true
			pending.URL = ""
			pending.Seq = 0
			return load()
		}
		if !waitingRelay {
			fmt.Println("Relay", shown.Seq)
		}
		waitingRelay = true
		timeout.Reset(5 * time.Second)
		return nil
	}
	defer func() {
		if session != "" {
			send(c, "receiver-0", receiverNS, fields{"type": "STOP", "sessionId": session, "requestId": request + 1})
		}
	}()
	for {
		select {
		case <-ctx.Done():
			return nil
		case update := <-updates:
			label := update.trackLabel
			oldVolume := volume
			volume = max(0, min(100, update.Volume))
			switch update.Status {
			case "paused", "idle":
				paused = true
			case "playing":
				paused = false
			}
			if label.Title != "" && label != pending && (label.URL != "" || pending.URL != "") {
				pending = label
				refresh = nil
				if transport != "" {
					if err = load(); err != nil {
						return err
					}
				}
				continue
			}
			if shown.URL != "" && !controls.jumping && oldVolume != volume && prefix != nil && prefix.session != 0 {
				if err = setLevel(prefix.session, volume); err != nil {
					return err
				}
			}
			if !loading && prefix != nil && !controls.jumping && paused != controls.paused {
				kind := "PLAY"
				if paused {
					kind = "PAUSE"
				}
				controls.paused = paused
				if err = command(kind, 0); err != nil {
					return err
				}
			}
			if label.Title != "" && label != pending {
				pending = label
				refresh = time.After(1200 * time.Millisecond)
			}
		case <-retryNavigation:
			retryNavigation = nil
			if err = load(); err != nil {
				return err
			}
		case <-refresh:
			refresh = nil
			if transport != "" && !loading && shown != pending {
				if err = load(); err != nil {
					return err
				}
			}
		case <-poll:
			if err = command("GET_STATUS", 0); err != nil {
				return err
			}
			poll = time.After(250 * time.Millisecond)
		case <-timeout.C:
			if shown.URL != "" && !waitingRelay {
				if err = relay(); err != nil {
					return err
				}
				continue
			}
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
			case "INVALID_REQUEST", "INVALID_PLAYER_STATE", "LOAD_FAILED", "LOAD_CANCELLED":
				if loadRequest != nil && m.RequestID != 0 && m.RequestID < loadRequest["requestId"].(int) {
					continue
				}
				if loading && !plain && loadRequest != nil && m.RequestID == loadRequest["requestId"] {
					plain = true
					if err = load(); err != nil {
						return err
					}
					continue
				}
				if controls.jumping {
					continue
				}
				if shown.URL != "" {
					if err = relay(); err != nil {
						return err
					}
					continue
				}
				// A receiver without speed control can play the silence at 1x.
				if loading && rateRequest != 0 && m.RequestID == rateRequest {
					continue
				}
				return errors.New(m.Type)
			case "CLOSE", "LAUNCH_ERROR":
				return errors.New(m.Type)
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
				var status []mediaStatus
				if json.Unmarshal(m.Status, &status) != nil || len(status) == 0 {
					continue
				}
				state := status[0]
				if waitingRelay || loadRequest == nil {
					continue
				}
				if loading && state.Media.ContentID != "" && state.Media.ContentID != loadRequest["media"].(fields)["contentId"] {
					continue
				}
				if !loading && state.MediaSessionID != prefix.session && controls.urls[state.Media.ContentID] == "" {
					continue
				}
				if loading && previous != 0 && state.MediaSessionID == previous && state.Media.ContentID != loadRequest["media"].(fields)["contentId"] {
					continue
				}
				if shown.URL != "" {
					if !loading && state.PlayerState == "IDLE" && state.IdleReason == "CANCELLED" && !controls.jumping {
						fmt.Println("Stop")
						controls.jumping = true
						continue
					}
					if state.PlayerState == "IDLE" && state.IdleReason == "ERROR" && !controls.jumping && controls.urls[state.Media.ContentID] == "" {
						if err = relay(); err != nil {
							return err
						}
						continue
					}
					if state.PlayerState == "IDLE" && state.IdleReason == "FINISHED" && !loading {
						if !controls.jumping {
							fmt.Println("Next")
							controls.jumping = true
							retryNavigation = time.After(15 * time.Second)
						}
						continue
					}
					if loading && prefix.session == 0 && state.MediaSessionID != 0 && (state.PlayerState == "PAUSED" || state.PlayerState == "PLAYING" || (state.PlayerState == "IDLE" && state.IdleReason == "")) {
						prefix.session = state.MediaSessionID
						if err = setLevel(prefix.session, volume); err != nil {
							return err
						}
						continue
					}
					if awaitingVolume && m.RequestID == volumeRequest {
						awaitingVolume = false
						if state.Volume.Level == nil || int(*state.Volume.Level*100+0.5) != volume {
							if err = relay(); err != nil {
								return err
							}
							continue
						}
						if loading && !started {
							started = true
							if !paused && state.PlayerState != "PLAYING" {
								if err = command("PLAY", 0); err != nil {
									return err
								}
								continue
							}
						}
					}
					if loading {
						if !started || (state.PlayerState != "PLAYING" && !(paused && state.PlayerState == "PAUSED")) {
							continue
						}
						controls.paused = state.PlayerState == "PAUSED"
						loading = false
						timeout.Stop()
						if !ready {
							ready = true
							fmt.Println("READY")
						}
						continue
					}
				}
				if !loading && ready {
					if action := controls.observe(state); action != "" {
						fmt.Println(action)
						if controls.jumping {
							retryNavigation = time.After(5 * time.Second)
						}
					}
					if controls.jumping {
						continue
					}
				}
				if state.PlayerState == "IDLE" && state.IdleReason == "INTERRUPTED" {
					continue
				}
				if state.PlayerState == "IDLE" && state.IdleReason != "" {
					return errors.New(state.IdleReason)
				}
				if state.PlayerState == "PLAYING" && loading {
					// PulseAudio already applies the saved level on the relay.
					// Reset inherited Cast stream gain during the silent prefix.
					if prefix.session == 0 && state.MediaSessionID != 0 && state.Volume.Level != nil && *state.Volume.Level != 1 {
						if err = setLevel(state.MediaSessionID, 100); err != nil {
							return err
						}
					}
					if rate := prefix.advance(state); rate != 0 {
						if err = command("SET_PLAYBACK_RATE", rate); err != nil {
							return err
						}
					}
					if !prefix.live.Load() {
						if poll == nil && prefix.session != 0 {
							poll = time.After(250 * time.Millisecond)
						}
						continue
					}
					poll = nil
					timeout.Stop()
					loading = false
					if paused {
						controls.paused = true
						if err = command("PAUSE", 0); err != nil {
							return err
						}
					}
					if pending != shown && refresh == nil {
						refresh = time.After(1200 * time.Millisecond)
					}
				}
				if state.PlayerState == "PLAYING" && !ready {
					ready = true
					if fallback {
						fmt.Println("RELAY")
					} else {
						fmt.Println("READY")
					}
				}
			}
		}
	}
}
