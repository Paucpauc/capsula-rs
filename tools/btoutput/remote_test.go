package main

import "testing"

func TestRemoteEvents(t *testing.T) {
	var r remote
	for _, test := range []struct{ state, reason, want string }{
		{"PLAYING", "", ""}, {"PAUSED", "", "Pause"}, {"PAUSED", "", ""}, {"BUFFERING", "", ""},
		{"PLAYING", "", "Play"}, {"PLAYING", "", ""}, {"IDLE", "INTERRUPTED", ""},
		{"IDLE", "ERROR", ""}, {"IDLE", "FINISHED", ""}, {"IDLE", "CANCELLED", "Stop"},
	} {
		if got := r.observe(mediaStatus{PlayerState: test.state, IdleReason: test.reason}); got != test.want {
			t.Errorf("%+v: %s", test, got)
		}
	}
}
func TestQueueButtons(t *testing.T) {
	for pos, want := range map[int]string{0: "Previous", 2: "Next"} {
		var r remote
		load := loadTrack("http://example.org/music", 3, trackLabel{Title: "A"})
		queue := r.queue(load)
		items := queue["items"].([]fields)
		if queue["type"] != "QUEUE_LOAD" || queue["startIndex"] != 1 || items[1]["media"].(fields)["contentId"] != load["media"].(fields)["contentId"] {
			t.Fatal(queue)
		}
		var state mediaStatus
		state.PlayerState = "BUFFERING"
		state.Media.ContentID = "http://other.example/music?track=3&nav=next"
		if r.observe(state) != "" {
			t.Fatal("accepted unrelated URL")
		}
		state.Media.ContentID = items[pos]["media"].(fields)["contentId"].(string)
		if r.observe(state) != want || r.observe(state) != "" {
			t.Fatal("missed or duplicated", want)
		}
		r.queue(loadTrack("http://example.org/music", 4, trackLabel{Title: "B"}))
		if r.observe(state) != "" {
			t.Fatal("accepted old queue")
		}
	}
}
func TestAVRCPPlayback(t *testing.T) {
	for status, want := range map[string]string{"playing": "Playing", "paused": "Paused", "idle": "Stopped", "buffering": "Playing"} {
		if playback(status) != want {
			t.Error(status)
		}
	}
}
