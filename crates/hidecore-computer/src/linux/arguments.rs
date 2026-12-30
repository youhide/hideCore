//! What QEMU is told to be: the same computer as the framework of macOS makes (ADR 0050).

use std::ffi::OsString;
use std::path::Path;

use hidecore_core::qemu::{Image, Qemu};

use super::Computer;

/// What differs from one QEMU, and from one login, to the next.
#[derive(Clone, Debug)]
pub struct Has {
    /// The card that the system inside finds: `virtio-sound-pci` from 8.2 on.
    pub virtio_sound: bool,
    /// The way to this computer's own sound: a driver of QEMU's.
    pub sound: &'static str,
}

/// The ends of its sockets that QEMU is started with.
#[derive(Clone, Debug)]
pub struct Ends {
    pub monitor: i32,
    pub network: i32,
    pub console: i32,
    /// As many as the computer has ports.
    pub ports: Vec<i32>,
}

/// `settings` is the computer's own copy of what the firmware keeps.
pub fn arguments(
    computer: &Computer,
    qemu: &Qemu,
    settings: &Image,
    id: &str,
    has: &Has,
    ends: &Ends,
) -> Vec<OsString> {
    let mut all = Vec::new();
    let mut add = |name: &str, value: String| {
        all.push(OsString::from(name));
        if !value.is_empty() {
            all.push(value.into());
        }
    };
    add("-name", format!("guest={}", quoted(&computer.name)));
    // Nothing of its own accord: no floppy, no file of the user's with more.
    add("-nodefaults", String::new());
    add("-no-user-config", String::new());
    // Whoever is given a socket sees it. The window is ours.
    add("-display", "dbus,p2p=on".to_owned());
    add("-uuid", id.to_owned());
    // It is told what it may do before the system inside says a word.
    add(
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny".to_owned(),
    );
    let (accelerator, cpu) = match qemu.emulates {
        true => ("tcg", "max"),
        false => ("kvm", "host"),
    };
    add("-machine", format!("q35,accel={accelerator},vmport=off"));
    add("-cpu", cpu.to_owned());
    add("-smp", computer.cpus.to_string());
    add("-m", format!("{}M", computer.memory >> 20));

    for (unit, image, read_only) in [(0, &qemu.firmware.code, "on"), (1, settings, "off")] {
        let (file, format) = (path(&image.file), &image.format);
        add(
            "-drive",
            format!("if=pflash,unit={unit},readonly={read_only},format={format},file={file}"),
        );
    }
    for (index, disk) in computer.disks.iter().enumerate() {
        let (file, read_only) = (path(&disk.path), if disk.read_only { "on" } else { "off" });
        add(
            "-drive",
            format!(
                "if=none,id=disk{index},format=raw,discard=unmap,readonly={read_only},file={file}"
            ),
        );
        // The firmware starts from no disk that has no place in the order.
        let place = index + 1;
        add(
            "-device",
            format!("virtio-blk-pci,drive=disk{index},bootindex={place}"),
        );
    }

    add("-netdev", format!("socket,id=net,fd={}", ends.network));
    add("-device", "virtio-net-pci,netdev=net".to_owned());
    let (width, height) = computer.screen;
    add(
        "-device",
        format!("virtio-gpu-pci,xres={width},yres={height}"),
    );
    // It is heard. It hears nothing: the microphone is not given to it.
    add("-audiodev", format!("{},id=sound", has.sound));
    if has.virtio_sound {
        add(
            "-device",
            "virtio-sound-pci,audiodev=sound,streams=1".to_owned(),
        );
    } else {
        add("-device", "ich9-intel-hda".to_owned());
        add("-device", "hda-output,audiodev=sound".to_owned());
    }
    add("-device", "qemu-xhci".to_owned());
    add("-device", "usb-kbd".to_owned());
    add("-device", "usb-tablet".to_owned());
    add("-device", "virtio-rng-pci".to_owned());
    // What the system inside has no use for goes back to this computer by itself.
    add(
        "-device",
        "virtio-balloon-pci,free-page-reporting=on".to_owned(),
    );

    add("-device", "virtio-serial-pci".to_owned());
    add("-chardev", format!("socket,id=console,fd={}", ends.console));
    add("-device", "virtconsole,chardev=console".to_owned());
    for (index, (port, end)) in computer.ports.iter().zip(&ends.ports).enumerate() {
        add("-chardev", format!("socket,id=port{index},fd={end}"));
        let name = quoted(&port.name);
        add(
            "-device",
            format!("virtserialport,chardev=port{index},name={name}"),
        );
    }
    add("-chardev", format!("socket,id=monitor,fd={}", ends.monitor));
    add("-mon", "chardev=monitor,mode=control".to_owned());
    all
}

/// As a value among others: a comma ends one.
fn quoted(value: &str) -> String {
    value.replace(',', ",,")
}

/// A path, which [`super::check`] found to be text.
fn path(file: &Path) -> String {
    quoted(&file.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::Arc;

    use hidecore_core::qemu::Firmware;

    use super::super::{Disk, Port};
    use super::*;

    fn told(has: Has) -> String {
        let image = |file: &str| Image {
            file: file.into(),
            format: "raw".into(),
        };
        let qemu = Qemu {
            program: "/usr/bin/qemu-system-x86_64".into(),
            firmware: Firmware {
                code: image("/usr/share/code.fd"),
                settings: image("/usr/share/vars.fd"),
            },
            emulates: false,
        };
        let disk = |path: &str, read_only| Disk {
            path: PathBuf::from(path),
            read_only,
        };
        let computer = Computer {
            name: "work".into(),
            cpus: 4,
            memory: 4 << 30,
            disks: vec![disk("/a, b/disk.img", false), disk("/a, b/new.img", true)],
            ports: vec![Port {
                name: "os.hide.Install1".into(),
                stream: Arc::new(UnixStream::pair().unwrap().0),
            }],
            folder: "/a, b".into(),
            screen: (1440, 900),
            is_sharp: false,
            is_shown: false,
        };
        let ends = Ends {
            monitor: 5,
            network: 6,
            console: 8,
            ports: vec![7],
        };
        let settings = image("/a, b/firmware");
        let all = arguments(&computer, &qemu, &settings, "an-id", &has, &ends);
        let all: Vec<_> = all.iter().map(|one| one.to_str().unwrap()).collect();
        all.join(" ")
    }

    #[test]
    fn the_devices_of_the_decision() {
        let told = told(Has {
            virtio_sound: true,
            sound: "pipewire",
        });
        for part in [
            "-machine q35,accel=kvm,",
            "-cpu host -smp 4 -m 4096M",
            "file=/a,, b/disk.img -device virtio-blk-pci,drive=disk0,bootindex=1",
            "readonly=on,file=/a,, b/new.img -device virtio-blk-pci,drive=disk1,bootindex=2",
            "-netdev socket,id=net,fd=6 ",
            "virtio-gpu-pci,xres=1440,yres=900",
            "-audiodev pipewire,id=sound -device virtio-sound-pci",
            "-chardev socket,id=port0,fd=7 -device virtserialport,chardev=port0,name=os.hide.Install1",
            "-chardev socket,id=console,fd=8 -device virtconsole,chardev=console",
            "-chardev socket,id=monitor,fd=5 -mon chardev=monitor,mode=control",
        ] {
            assert!(told.contains(part), "no {part} in {told}");
        }
        // Restart in the system inside is a restart. And nobody listens anywhere.
        for word in ["no-reboot", "tcp", "hostfwd", "vnc", "path=/run"] {
            assert!(!told.contains(word), "{word} in {told}");
        }
    }

    #[test]
    fn an_older_one_has_another_sound_card() {
        let told = told(Has {
            virtio_sound: false,
            sound: "none",
        });
        assert!(told.contains("-audiodev none,id=sound -device ich9-intel-hda -device hda-output"));
        assert!(!told.contains("virtio-sound"));
    }
}
