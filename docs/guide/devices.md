# Boards and serial adapters

On a Mac, a container or a Linux machine can use a serial port of the computer: to flash an ESP32 or an Arduino, for example,
or to read what it says.

**Only serial ports, and no other USB devices.** A board or an adapter works if macOS shows it as
`/dev/cu.usbserial-…` or `/dev/cu.usbmodem…`. Flash drives, cameras, phones, security keys, debug probes and sound
devices stay with the Mac. The files on a flash drive need none of this: see
[Files](files.md).

This was tried with ports that hideCore makes up, and with no real board yet. If something is wrong with
yours, [tell us](https://github.com/youhide/hideCore/issues).

## Turn it on

It is off until you want it: in Settings, **Resources**, **Give serial ports to Linux**, or:

```bash
hidecore device on
```

From then on the app has **Serial Ports** in the sidebar, with what is plugged in and who has it.

## Give one to Linux

In **Serial Ports**, press **+** beside it. Or look what it is called, and give it by its file, its serial number or
its ID:

```bash
hidecore device list
```

```bash
hidecore device give cu.usbserial-1420
```

It stays given: when you plug it in again, Linux has it again. One without a serial number is told apart by
where it is plugged in, so give it once more at another socket.

**While a program in Linux has the port open, none on the Mac can.** While none there has it open, the Mac's programs may.

To take it back for good, press **−**, or:

```bash
hidecore device take cu.usbserial-1420
```

hideCore does not go to sleep while Linux has a device.

## Use it in a container

In Linux it has a name that stays the same each time: `/dev/serial/by-id/usb-…`. Its details in **Serial Ports** have it
ready to copy, and `hidecore device list` has it too.

```bash
docker run --rm -it --device /dev/serial/by-id/usb-FTDI_FT232R_USB_UART_A5069RR4-if00:/dev/ttyUSB0 IMAGE
```

In a Compose file:

```yaml
services:
  flash:
    image: IMAGE
    devices:
      - /dev/serial/by-id/usb-FTDI_FT232R_USB_UART_A5069RR4-if00:/dev/ttyUSB0
```

The user in the container needs no group and no `--privileged` for it. After the board was unplugged, start the
container again: it keeps looking at the port that is gone.

## Use it in a Linux machine

A machine has only the ports that you choose for it. Open the machine in the app and turn the port on under
**Serial ports**, or:

```bash
hidecore machine set ubuntu devices cu.usbserial-1420
```

That gives the port to Linux too. In the machine it is in `/dev/serial/by-id`, for every user there. It
comes and goes as you plug it in and pull it out, also while the machine runs, and stays chosen meanwhile.

The command names all ports that the machine is to have. To leave it none:

```bash
hidecore machine set ubuntu devices none
```

Two machines can have the same port. As with any serial port, two programs that read it at once each get only
a part.

## If it does not work

**It is not in the list.** Look whether the Mac has it:

```bash
ls /dev/cu.*
```

If it is not there either, the cable may be one that only charges, or the adapter may need a driver from its
maker. Ports that do not come by USB, as those of Bluetooth, are not listed.

**It says "Not in Linux".** The line below says why. If a program on the Mac has it open, such as a serial monitor, close
that: hideCore tries again by itself.

**Docker says that there is no such device.** Look in **Serial Ports** whether it is "In Linux", and copy the name from
there.

## On Linux and Windows

Only a Mac has this. On a computer with Linux or Windows, containers and machines in hideCore get no serial ports.
