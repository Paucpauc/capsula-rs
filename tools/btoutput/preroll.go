package main

import (
	"io"
	"sync/atomic"
)

// The receiver may buffer about eight seconds before it plays continuously.
// Feed that buffer with silence, then join the live monitor near its end.
const (
	pcmBytesPerSecond = 44100 * 2 * 2
	silenceBytes      = pcmBytesPerSecond * 85 / 10
	joinAt            = 6.1
)

type mediaStatus struct {
	Media                   struct{ ContentID string }
	PlayerState, IdleReason string
	MediaSessionID          int
	Volume                  struct {
		Level *float64
		Muted bool
	}
	CurrentTime, PlaybackRate float64
}

type preroll struct {
	track string
	live  atomic.Bool
	// Only touched by the Cast event loop.
	session   int
	restoring bool
}

// Never send music at fast playback speed. Discard complete PCM frames while
// the TV consumes the prefix so capture cannot build up a second backlog.
func (p *preroll) feed(out io.WriteCloser, capture io.Reader) {
	defer out.Close()
	buf := make([]byte, pcmBytesPerSecond/10)
	if !p.live.Load() {
		for sent := 0; sent < silenceBytes; sent += len(buf) {
			if _, err := out.Write(buf); err != nil {
				return
			}
		}
		for !p.live.Load() {
			if _, err := io.ReadFull(capture, buf[:1764]); err != nil {
				return
			}
		}
	}
	io.CopyBuffer(out, capture, buf)
}

// Return a rate command, or zero if we only need to poll for progress.
func (p *preroll) advance(s mediaStatus) int {
	if p.live.Load() || s.PlayerState != "PLAYING" || s.MediaSessionID == 0 {
		return 0
	}
	if p.session == 0 {
		p.session = s.MediaSessionID
		if s.CurrentTime < joinAt {
			return 2
		}
	}
	if s.MediaSessionID != p.session || s.CurrentTime < joinAt {
		return 0
	}
	if !p.restoring {
		p.restoring = true
		return 1
	}
	if s.PlaybackRate == 1 {
		p.live.Store(true)
	}
	return 0
}
