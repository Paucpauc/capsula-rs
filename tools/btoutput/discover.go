package main

import (
	"encoding/hex"
	"golang.org/x/net/dns/dnsmessage"
	"net"
	"sort"
	"strings"
	"time"
)

const castService = "_googlecast._tcp.local."

type castDevice struct {
	ID    string `json:"address"`
	Name  string `json:"name"`
	Model string `json:"model"`
	ip    net.IP
}

func parseCast(data []byte, ip net.IP) []castDevice {
	var msg dnsmessage.Message
	if msg.Unpack(data) != nil || !msg.Response || !ip.IsPrivate() {
		return nil
	}
	var out []castDevice
	for _, r := range append(msg.Answers, msg.Additionals...) {
		txt, ok := r.Body.(*dnsmessage.TXTResource)
		if !ok || r.Header.TTL == 0 || !strings.HasSuffix(strings.ToLower(r.Header.Name.String()), "."+castService) {
			continue
		}
		kv := map[string]string{}
		for _, v := range txt.TXT {
			k, val, _ := strings.Cut(v, "=")
			kv[k] = val
		}
		id := strings.ToLower(strings.ReplaceAll(kv["id"], "-", ""))
		if _, err := hex.DecodeString(id); err != nil || len(id) != 32 {
			continue
		}
		name := strings.TrimSpace(kv["fn"])
		if name == "" {
			name = kv["md"]
		}
		if name != "" {
			out = append(out, castDevice{"cast:" + id, name, kv["md"], ip})
		}
	}
	return out
}
func discover() []castDevice {
	devices := []castDevice{}
	c, err := net.ListenUDP("udp4", nil)
	if err != nil {
		return devices
	}
	defer c.Close()
	// A query from an ephemeral port requests a unicast mDNS reply.
	q := dnsmessage.Message{Header: dnsmessage.Header{ID: 1}, Questions: []dnsmessage.Question{{Name: dnsmessage.MustNewName(castService), Type: dnsmessage.TypePTR, Class: dnsmessage.ClassINET}}}
	packet, _ := q.Pack()
	seen := map[string]bool{}
	buf := make([]byte, 9000)
	for i := 0; i < 2; i++ {
		c.WriteToUDP(packet, &net.UDPAddr{IP: net.IPv4(224, 0, 0, 251), Port: 5353})
		c.SetReadDeadline(time.Now().Add(650 * time.Millisecond))
		for {
			n, src, err := c.ReadFromUDP(buf)
			if err != nil {
				break
			}
			if src.Port != 5353 {
				continue
			}
			for _, d := range parseCast(buf[:n], src.IP) {
				if !seen[d.ID] && len(devices) < 32 {
					devices = append(devices, d)
					seen[d.ID] = true
				}
			}
		}
	}
	sort.Slice(devices, func(i, j int) bool { return devices[i].ID < devices[j].ID })
	return devices
}
