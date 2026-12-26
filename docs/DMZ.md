# A DMZ for game servers

A DMZ is a network of its own for what the internet can reach, which the router keeps apart from your home network.
It's **optional**. A [sandbox](GUIDE.md#sandbox-or-process) already keeps a hacked server away from the device and
your network; the DMZ adds a second wall, on another machine: the router. If one of the two has a mistake or a
hole in it, the other still stands.

Apogee's part is small: it gives a sandboxed server an address on a VLAN (a numbered network inside your
cables). The rest is set up on the router and on every switch or access point between it and the device.

You need:
- a router and switches that know VLANs (MikroTik does; most routers from internet providers don't);
- the device on a cable: a VLAN doesn't come through its Wi-Fi;
- servers that run in a sandbox.

This page uses VLAN **20** and the network **192.168.20.0/24**. Take others if you use these already.

## MikroTik

The example is two routers in a row:

```
 internet ── A (ether1) A (ether3) ── (ether1) B (ether2) ── the device
             router, firewall          Wi-Fi (CAPsMAN), passes traffic on
```

Port names, and the bridge's name (`bridge`), are examples: look yours up with `/interface bridge port print`. With a
single router, do only A's part, with the device's port in place of `ether3`.

**Before you start**
- **Which router does the routing?** On the device, `ip route show default` shows an address. If it's A's, B only
  passes traffic on, and this page fits as it is. If it's B's, B is a router of its own: see
  [below](#if-the-second-router-routes-too).
- **Make a backup** on both (`/system backup save name=before-dmz`).
- **Use Safe Mode** (Ctrl+X in the terminal, or the button in WinBox) while you change them. If you lock yourself out,
  the router takes the changes back. Leave it with Ctrl+X again when everything works, which keeps them.
- `vlan-filtering=yes` interrupts the network for a few seconds. On some smaller models it also moves the switching
  from the switch chip to the processor, which makes cables slower: see MikroTik's "Bridge Hardware Offloading" page
  for yours. If it's already on, your bridge has VLANs set up: add VLAN 20 to them, and change nothing else.

**1. Router B: let the VLAN through** (`ether1` goes to A, `ether2` to the device)
```
/interface bridge vlan add bridge=bridge tagged=ether1,ether2 vlan-ids=20
/interface bridge set bridge vlan-filtering=yes
```
Everything without a VLAN number goes on as before, the Wi-Fi too.

**2. Router A: the VLAN and its address** (`ether3` goes to B)
```
/interface vlan add name=dmz vlan-id=20 interface=bridge
/ip address add address=192.168.20.1/24 interface=dmz
/interface bridge vlan add bridge=bridge tagged=bridge,ether3 vlan-ids=20
/interface bridge set bridge vlan-filtering=yes
```
It needs no DHCP: Apogee gives the servers their addresses.

**3. Router A: the wall.** Run these in this order. Each goes to the top of the list, so the last one ends up first:
```
/ip firewall filter
print
add chain=forward in-interface=dmz out-interface-list=!WAN connection-state=new action=drop place-before=0 comment="dmz: only the internet"
add chain=input in-interface=dmz connection-state=new action=drop place-before=0 comment="dmz: not this router"
add chain=input in-interface=dmz protocol=udp dst-port=53 action=accept place-before=0 comment="dmz: names"
add chain=input in-interface=dmz protocol=tcp dst-port=53 action=accept place-before=0 comment="dmz: names"
```
- `WAN` is the list with the internet's port in MikroTik's default configuration. Check it with
  `/interface list member print`: it must have your internet connection in it, and nothing else.
- Your own PCs can still connect to the servers; the servers can't connect to your PCs.
- The servers ask the router for names (`/ip dns print` should show `allow-remote-requests: yes`, the default).

**4. Router A: let players in.** For Rust, the game and query ports, and TCP for Rust+ if you use it. Take the ports
from the server's Settings in Apogee:
```
/ip firewall nat
add chain=dstnat in-interface-list=WAN protocol=udp dst-port=28015,28017 action=dst-nat to-addresses=192.168.20.21 comment="rust"
add chain=dstnat in-interface-list=WAN protocol=tcp dst-port=28082 action=dst-nat to-addresses=192.168.20.21 comment="rust+"
```
Never forward the RCON port (28016) or Apogee's own (47860).

**5. In Apogee.** Stop the server. In its Settings, under Security: **Sandbox** → Address: **One of its own** →
`192.168.20.21` → Advanced: VLAN `20`. The router's address there is taken to be the network's first one
(`192.168.20.1`). Save, and start it. In server-only mode, the device has to allow the address first; Apogee shows the
command:
```bash
sudo satellite-agent allow-addresses 192.168.20.21 20
```
The device needs no setup of its own: the agent makes the VLAN's network card when a server uses it.

**6. Check it**
- The console says `started … in a sandbox at 192.168.20.21`.
- Apogee's reachability check (the server's Overview) says players can connect.
- On A, `/ip firewall filter print stats` shows the DMZ rules, with their counters. The drop rules usually stay near 0:
  the sandbox refuses the same connections before they leave the device.

### If the second router routes too

Then B gives out its own addresses, and the device is behind both. Do steps 2 to 4 on **B** (its port to A is its
`WAN`, and the device's port takes the place of `ether3`), and leave out step 1. Two more things:
- For B, A's network is "the internet", so the wall needs one more rule. After the others:
  ```
  /ip firewall address-list
  add list=private address=10.0.0.0/8
  add list=private address=172.16.0.0/12
  add list=private address=192.168.0.0/16
  /ip firewall filter
  print
  add chain=forward in-interface=dmz dst-address-list=private connection-state=new action=drop place-before=0 comment="dmz: not the network in front"
  ```
- A has to forward the same ports to B's address, as in step 4.

Making B only pass traffic on (a bridge with all its ports in it, no NAT and no DHCP) is simpler, and one NAT fewer
for players.

### Taking it back

Set the server's address back to the device's own in Apogee, then remove what has `dmz` in its name or comment, the
VLAN 20 entry in `/interface bridge vlan`, and the port forwards. Or restore the backup, which also takes back anything
else you've changed since.

## Other routers

The same pieces, under other names: a network (interface) with VLAN 20 and its own address range; the device's port
"tagged" or "trunk" for VLAN 20, with your normal network untagged; a rule that new connections from VLAN 20 only go to
the internet; and the server's ports forwarded to its address. Some home routers have a "DMZ host" setting. That's
something else: it forwards *every* port to one machine, without keeping it apart from the others. Don't use it.
