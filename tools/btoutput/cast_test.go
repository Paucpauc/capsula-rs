package main

import (
	"encoding/json"
	"golang.org/x/net/dns/dnsmessage"
	"net"
	"strings"
	"testing"
	"time"
)

func TestCastDiscovery(t *testing.T) {
	const id = "000102030405060708090a0b0c0d0e0f"
	makePacket := func(service, key string) []byte {
		m := dnsmessage.Message{Header: dnsmessage.Header{Response: true}, Additionals: []dnsmessage.Resource{{
			Header: dnsmessage.ResourceHeader{Name: dnsmessage.MustNewName("Room." + service), TTL: 120, Class: dnsmessage.ClassINET},
			Body:   &dnsmessage.TXTResource{TXT: []string{"id=" + key, "fn=Room", "md=Screen"}},
		}}}
		buf, err := m.Pack()
		if err != nil {
			t.Fatal(err)
		}
		return buf
	}
	ip := net.IPv4(10, 0, 0, 1)
	packet := makePacket(castService, id)
	result := parseCast(packet, ip)
	if len(result) != 1 || result[0].ID != "cast:"+id || result[0].Name != "Room" || !result[0].ip.Equal(ip) {
		t.Fatal(result)
	}
	for _, data := range [][]byte{packet[:10], makePacket(castService, "invalid"), makePacket("_other._tcp.local.", id)} {
		if len(parseCast(data, ip)) != 0 {
			t.Fatal("invalid advertisement")
		}
	}
	if len(parseCast(packet, net.IPv4(203, 0, 113, 2))) != 0 {
		t.Fatal("nonlocal receiver")
	}
}
func TestCastFrame(t *testing.T) {
	a, b := net.Pipe()
	defer a.Close()
	defer b.Close()
	b.SetDeadline(time.Now().Add(time.Second))
	go send(a, "receiver-0", heartbeatNS, fields{"type": "PING"})
	msg, err := receive(b)
	if err != nil || msg.Type != "PING" {
		t.Fatal(msg, err)
	}
	go a.Write([]byte{0xff, 0xff, 0xff, 0xff})
	if _, err = receive(b); err == nil {
		t.Fatal("accepted oversized frame")
	}
}

func TestLoadTrack(t *testing.T) {
	first := loadTrack("http://example.org/live", 2, trackLabel{Title: "Трек", Artist: "Артист"})
	next := loadTrack("http://example.org/live", 3, trackLabel{Title: "Радио"})
	media := first["media"].(fields)
	metadata := media["metadata"].(fields)
	if first["type"] != "LOAD" || media["streamType"] != "LIVE" || metadata["title"] != "Трек" || metadata["artist"] != "Артист" || metadata["metadataType"] != 3 {
		t.Fatal(first)
	}
	after := next["media"].(fields)
	if after["contentId"] == media["contentId"] || after["metadata"].(fields)["artist"] != nil {
		t.Fatal(next)
	}
}

func TestDirectQueue(t *testing.T) {
	var update trackUpdate
	if err := json.Unmarshal([]byte(`{"status":"playing","title":"Track","artist":"Artist","url":"https://example.org/song?sig=opaque","cover":"https://example.org/art","mime":"audio/mpeg","seq":1,"volume":23}`), &update); err != nil {
		t.Fatal(err)
	}
	var r remote
	for _, live := range []bool{true, false} {
		update.Live = live
		load := loadTrack("http://local/relay", 4, update.trackLabel)
		items := r.queue(load, "http://local/relay?track=4")["items"].([]fields)
		media := items[1]["media"].(fields)
		if items[1]["autoplay"] != false || media["contentId"] != update.URL || media["contentType"] != "audio/mpeg" || (media["streamType"] == "LIVE") != live || update.Volume != 23 {
			t.Fatal(items)
		}
		if media["metadata"].(fields)["images"].([]fields)[0]["url"] != update.Cover {
			t.Fatal(media)
		}
		for _, i := range []int{0, 2} {
			if !strings.HasPrefix(items[i]["media"].(fields)["contentId"].(string), "http://local/relay?track=4&nav=") {
				t.Fatal("signed URL used for navigation")
			}
		}
	}
}
