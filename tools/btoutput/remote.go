package main

type trackUpdate struct {
	trackLabel
	Status string
	Volume int
}

// The middle queue item is the actual live stream. The adjacent items are
// navigation targets, never track URLs or commands supplied by the receiver.
type remote struct {
	urls    map[string]string
	paused  bool
	jumping bool
}

func (r *remote) queue(load fields, navigation ...string) fields {
	media := load["media"].(fields)
	base := media["contentId"].(string)
	if len(navigation) > 0 {
		base = navigation[0]
	}
	r.urls = map[string]string{base + "&nav=prev": "Previous", base + "&nav=next": "Next"}
	r.paused = false
	r.jumping = false
	item := func(url, title string) fields {
		return fields{"autoplay": true, "preloadTime": 0, "media": fields{"contentId": url, "streamType": "LIVE", "contentType": "audio/flac", "metadata": fields{"metadataType": 0, "title": title}}}
	}
	return fields{"type": "QUEUE_LOAD", "requestId": load["requestId"], "startIndex": 1, "repeatMode": "REPEAT_OFF", "items": []fields{
		item(base+"&nav=prev", "Предыдущий"),
		{"media": media, "autoplay": load["autoplay"], "preloadTime": 0},
		item(base+"&nav=next", "Следующий"),
	}}
}

func (r *remote) observe(s mediaStatus) string {
	if r.jumping {
		return ""
	}
	if action := r.urls[s.Media.ContentID]; action != "" {
		r.jumping = true
		return action
	}
	switch s.PlayerState {
	case "PAUSED":
		if !r.paused {
			r.paused = true
			return "Pause"
		}
	case "PLAYING":
		if r.paused {
			r.paused = false
			return "Play"
		}
	case "IDLE":
		if s.IdleReason == "CANCELLED" {
			return "Stop"
		}
	}
	return ""
}
