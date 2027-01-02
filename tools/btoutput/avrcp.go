package main

import (
	"context"
	"encoding/json"
	"fmt"
	"github.com/godbus/dbus/v5"
	"io"
	"time"
)

const mpris = "org.mpris.MediaPlayer2.Player"
const playerPath dbus.ObjectPath = "/capsula/player"

func playback(status string) string {
	switch status {
	case "playing", "buffering":
		return "Playing"
	case "paused":
		return "Paused"
	default:
		return "Stopped"
	}
}

// BlueZ forwards AVRCP passthrough commands to the registered MPRIS player.
// The parent keeps the pipe open only while music is routed to Bluetooth.
func avrcp(input io.Reader) error {
	bus, err := dbus.ConnectSystemBus()
	if err != nil {
		return err
	}
	defer bus.Close()
	var owner string
	if err = bus.BusObject().Call("org.freedesktop.DBus.GetNameOwner", 0, "org.bluez").Store(&owner); err != nil {
		return err
	}
	methods := map[string]interface{}{}
	for _, action := range []string{"Play", "Pause", "PlayPause", "Stop", "Next", "Previous"} {
		methods[action] = func(sender dbus.Sender) *dbus.Error {
			if string(sender) != owner {
				return dbus.NewError("org.freedesktop.DBus.Error.AccessDenied", nil)
			}
			fmt.Println(action)
			return nil
		}
	}
	if err = bus.ExportMethodTable(methods, playerPath, mpris); err != nil {
		return err
	}
	decoder := json.NewDecoder(input)
	var info struct{ Status string }
	if err = decoder.Decode(&info); err != nil {
		return err
	}
	last := playback(info.Status)
	props := map[string]dbus.Variant{"PlaybackStatus": dbus.MakeVariant(last)}
	for _, name := range []string{"CanControl", "CanPlay", "CanPause", "CanGoNext", "CanGoPrevious"} {
		props[name] = dbus.MakeVariant(true)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 4*time.Second)
	defer cancel()
	if err = bus.Object("org.bluez", adapter).CallWithContext(ctx, "org.bluez.Media1.RegisterPlayer", 0, playerPath, props).Err; err != nil {
		return err
	}
	fmt.Println("READY")
	for decoder.Decode(&info) == nil {
		status := playback(info.Status)
		if last != status {
			if err = bus.Emit(playerPath, "org.freedesktop.DBus.Properties.PropertiesChanged", mpris, map[string]dbus.Variant{"PlaybackStatus": dbus.MakeVariant(status)}, []string{}); err != nil {
				return err
			}
			last = status
		}
	}
	return nil
}
