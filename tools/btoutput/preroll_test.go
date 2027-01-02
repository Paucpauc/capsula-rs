package main

import (
	"bytes"
	"io"
	"testing"
)

func TestPrerollWaitsForNormalRate(t *testing.T) {
	var p preroll
	s := mediaStatus{MediaSessionID: 5, PlayerState: "PLAYING", PlaybackRate: 1}
	if p.advance(s) != 2 {
		t.Fatal("no fast start")
	}
	s.PlaybackRate = 2
	s.CurrentTime = joinAt - 0.2
	if p.advance(s) != 0 || p.live.Load() {
		t.Fatal("music too early")
	}
	s.CurrentTime = joinAt
	if p.advance(s) != 1 || p.live.Load() {
		t.Fatal("normal speed not requested")
	}
	p.advance(s)
	if p.live.Load() {
		t.Fatal("music at twice normal speed")
	}
	s.PlaybackRate = 1
	s.MediaSessionID = 4
	p.advance(s)
	if p.live.Load() {
		t.Fatal("accepted old session")
	}
	s.MediaSessionID = 5
	s.PlayerState = "BUFFERING"
	p.advance(s)
	if p.live.Load() {
		t.Fatal("accepted buffering state")
	}
	s.PlayerState = "PLAYING"
	if p.advance(s) != 0 || !p.live.Load() {
		t.Fatal("not live")
	}
}

type captureAfterSilence struct {
	p     *preroll
	audio *bytes.Reader
}

func (c captureAfterSilence) Read(b []byte) (int, error) {
	if !c.p.live.Swap(true) {
		for i := range b {
			b[i] = 255
		}
		return len(b), nil
	}
	return c.audio.Read(b)
}

func TestPrerollDropsStaleInput(t *testing.T) {
	var p preroll
	r, w := io.Pipe()
	samples := []byte{1, 2, 3, 4}
	go p.feed(w, captureAfterSilence{&p, bytes.NewReader(samples)})
	got, err := io.ReadAll(r)
	if err != nil || !bytes.Equal(got, append(make([]byte, silenceBytes), samples...)) {
		t.Fatal("wrong silence or stale music")
	}
	r, w = io.Pipe()
	go p.feed(w, bytes.NewReader(samples))
	got, err = io.ReadAll(r)
	if err != nil || !bytes.Equal(got, samples) {
		t.Fatal("reconnect added silence")
	}
}
