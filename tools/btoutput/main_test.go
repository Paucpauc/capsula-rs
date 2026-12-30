package main

import (
	"github.com/godbus/dbus/v5"
	"testing"
)

func TestAudioDevices(t *testing.T) {
	path := dbus.ObjectPath("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF")
	props := map[string]dbus.Variant{"Address": dbus.MakeVariant("AA:BB:CC:DD:EE:FF"), "Name": dbus.MakeVariant("Speaker\r\nA"), "UUIDs": dbus.MakeVariant([]string{sinkUUID})}
	all := objects{path: {device: props}}
	if r := devices(all, true); len(r) != 1 || r[0].Name != "SpeakerA" {
		t.Fatal(r)
	}
	props["UUIDs"] = dbus.MakeVariant([]string{"0000110a-0000-1000-8000-00805f9b34fb"})
	if len(devices(all, true)) != 0 {
		t.Fatal("phone included")
	}
	props["Paired"] = dbus.MakeVariant(true)
	props["Connected"] = dbus.MakeVariant(true)
	if r := devices(all, false); len(r) != 1 || !r[0].Paired || !r[0].Connected {
		t.Fatal(r)
	}
	if _, err := snapshot(all, nil); err == nil {
		t.Fatal("missing adapter")
	}
	all[adapter] = map[string]map[string]dbus.Variant{"org.bluez.Adapter1": {"Powered": dbus.MakeVariant(false)}}
	status, err := snapshot(all, devices(all, false))
	if err != nil || status.(map[string]any)["enabled"] != false {
		t.Fatal(status, err)
	}
}
func TestAuthorization(t *testing.T) {
	a := agent{"/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"}
	if a.AuthorizeService(a.target, sinkUUID) != nil || a.AuthorizeService("/other", sinkUUID) == nil || a.AuthorizeService(a.target, "other") == nil {
		t.Fatal("wrong service authorization")
	}
}
