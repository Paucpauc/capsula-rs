// btoutput holds the same D-Bus connection during discovery and pairing.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"github.com/godbus/dbus/v5"
	"os"
	"sort"
	"strings"
	"time"
	"unicode"
)

const (
	adapter   dbus.ObjectPath = "/org/bluez/hci0"
	agentPath dbus.ObjectPath = "/capsula/output"
	sinkUUID                  = "0000110b-0000-1000-8000-00805f9b34fb"
	device                    = "org.bluez.Device1"
)

type receiver struct {
	Address   string `json:"address"`
	Name      string `json:"name"`
	Paired    bool   `json:"paired"`
	Connected bool   `json:"connected"`
	path      dbus.ObjectPath
}
type objects map[dbus.ObjectPath]map[string]map[string]dbus.Variant

func devices(all objects, sinksOnly bool) []receiver {
	out := []receiver{}
	for path, ifaces := range all {
		props := ifaces[device]
		addr, _ := props["Address"].Value().(string)
		if addr == "" || string(path) != string(adapter)+"/dev_"+strings.ReplaceAll(addr, ":", "_") {
			continue
		}
		uuids, _ := props["UUIDs"].Value().([]string)
		audio := false
		for _, u := range uuids {
			if strings.EqualFold(u, sinkUUID) {
				audio = true
			}
		}
		// Classic devices may only publish their service class until paired.
		class, _ := props["Class"].Value().(uint32)
		if sinksOnly && !audio && !(len(uuids) == 0 && class&0x1f00 == 0x0400 && class&0x40000 != 0) {
			continue
		}
		name, _ := props["Alias"].Value().(string)
		if name == "" {
			name, _ = props["Name"].Value().(string)
		}
		name = strings.Map(func(r rune) rune {
			if unicode.IsControl(r) || unicode.Is(unicode.Cf, r) {
				return -1
			}
			return r
		}, name)
		if len([]rune(name)) > 48 {
			name = string([]rune(name)[:48])
		}
		if name == "" {
			name = addr
		}
		out = append(out, receiver{addr, name, props["Paired"].Value() == true, props["Connected"].Value() == true, path})
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Address < out[j].Address })
	return out
}

// Register only for our connection, never as the system default agent.
type agent struct{ target dbus.ObjectPath }

func (a agent) Release() *dbus.Error { return nil }
func (a agent) Cancel() *dbus.Error  { return nil }
func (a agent) RequestAuthorization(p dbus.ObjectPath) *dbus.Error {
	if p == a.target {
		return nil
	}
	return dbus.NewError("org.bluez.Error.Rejected", nil)
}
func (a agent) AuthorizeService(p dbus.ObjectPath, uuid string) *dbus.Error {
	if uuid == sinkUUID {
		return a.RequestAuthorization(p)
	}
	return dbus.NewError("org.bluez.Error.Rejected", nil)
}

func snapshot(all objects, list []receiver) (any, error) {
	props := all[adapter]["org.bluez.Adapter1"]
	powered, ok := props["Powered"].Value().(bool)
	if !ok {
		return nil, errors.New("adapter unavailable")
	}
	return map[string]any{
		"enabled": powered, "name": props["Alias"].Value(),
		"discoverable": props["Discoverable"].Value() == true && props["Pairable"].Value() == true,
		"devices":      list,
	}, nil
}

func run(args []string) (any, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Second)
	defer cancel()
	bus, err := dbus.ConnectSystemBus()
	if err != nil {
		return nil, err
	}
	defer bus.Close()
	obj := func(p dbus.ObjectPath) dbus.BusObject { return bus.Object("org.bluez", p) }
	if len(args) == 0 {
		return nil, errors.New("usage")
	}
	cmd := args[0]
	if cmd == "scan" || cmd == "discover" {
		ad := obj(adapter)
		if cmd == "scan" {
			if err = ad.CallWithContext(ctx, "org.bluez.Adapter1.SetDiscoveryFilter", 0, map[string]dbus.Variant{"Transport": dbus.MakeVariant("bredr")}).Err; err != nil {
				return nil, err
			}
		}
		if err = ad.CallWithContext(ctx, "org.bluez.Adapter1.StartDiscovery", 0).Err; err != nil {
			return nil, err
		}
		defer ad.CallWithContext(ctx, "org.bluez.Adapter1.StopDiscovery", 0)
		time.Sleep(7 * time.Second)
	}
	var all objects
	if err = obj("/").CallWithContext(ctx, "org.freedesktop.DBus.ObjectManager.GetManagedObjects", 0).Store(&all); err != nil {
		return nil, err
	}
	list := devices(all, cmd == "list" || cmd == "scan" || cmd == "connect")
	if cmd == "status" || cmd == "discover" {
		return snapshot(all, list)
	}
	if len(args) == 1 && (args[0] == "list" || args[0] == "scan") {
		return list, nil
	}
	if len(args) != 2 {
		return nil, errors.New("usage")
	}
	for _, r := range list {
		if r.Address != args[1] {
			continue
		}
		dev := obj(r.path)
		switch cmd {
		case "remove":
			return true, obj(adapter).CallWithContext(ctx, "org.bluez.Adapter1.RemoveDevice", 0, r.path).Err
		case "link", "disconnect":
			if !r.Paired {
				return nil, errors.New("not paired")
			}
			method := ".Connect"
			if cmd == "disconnect" {
				method = ".Disconnect"
			}
			return true, dev.CallWithContext(ctx, device+method, 0).Err
		case "pair", "connect":
		default:
			return nil, errors.New("usage")
		}
		if !r.Paired {
			if err = bus.Export(agent{r.path}, agentPath, "org.bluez.Agent1"); err != nil {
				return nil, err
			}
			mgr := obj("/org/bluez")
			if err = mgr.CallWithContext(ctx, "org.bluez.AgentManager1.RegisterAgent", 0, agentPath, "NoInputNoOutput").Err; err != nil {
				return nil, err
			}
			if err = dev.CallWithContext(ctx, device+".Pair", 0).Err; err != nil {
				return nil, err
			}
		}
		if cmd == "pair" {
			return true, nil
		}
		err = dev.CallWithContext(ctx, device+".ConnectProfile", 0, sinkUUID).Err
		if err != nil {
			if e, ok := err.(dbus.Error); !ok || (e.Name != "org.bluez.Error.AlreadyConnected" && e.Name != "org.bluez.Error.InProgress") {
				return nil, err
			}
		}
		return map[string]bool{"requested": true}, nil
	}
	return nil, errors.New("not found")
}
func main() {
	if len(os.Args) == 2 && os.Args[1] == "avrcp" {
		if err := avrcp(os.Stdin); err != nil {
			println(err.Error())
			os.Exit(1)
		}
		return
	}
	if len(os.Args) == 3 && os.Args[1] == "cast" {
		ctx, cancel := context.WithCancel(context.Background())
		updates := make(chan trackUpdate, 1)
		go func() {
			defer cancel()
			input := json.NewDecoder(os.Stdin)
			for {
				var label trackUpdate
				if input.Decode(&label) != nil {
					return
				}
				if label.Title != "" || label.Status != "" {
					select {
					case updates <- label:
					case <-ctx.Done():
						return
					}
				}
			}
		}()
		if err := cast(ctx, os.Args[2], updates); err != nil {
			println(err.Error())
			os.Exit(1)
		}
		return
	}
	if len(os.Args) == 2 && os.Args[1] == "cast-list" {
		json.NewEncoder(os.Stdout).Encode(discover())
		return
	}
	value, err := run(os.Args[1:])
	if err != nil {
		reason := "bluetooth_unavailable"
		if e, ok := err.(dbus.Error); ok {
			reason = e.Name
		}
		value = map[string]string{"error": reason}
	}
	json.NewEncoder(os.Stdout).Encode(value)
}
