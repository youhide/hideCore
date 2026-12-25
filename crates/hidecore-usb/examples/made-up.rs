//! The host's side of `guest/usb-test.sh`: gives each made-up port once to a real Linux, in the
//! order echo, endless, stuck, and says what the ports are told. Then it stays, for the other stream.
//! Usage: made-up PREFIX (of the Unix sockets that vhost-device-vsock connects to)

#[cfg(unix)]
#[tokio::main]
async fn main() -> std::io::Result<()> {
    host::main().await
}

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
mod host {
    use std::io;

    use hidecore_usb::made_up::{Line, MadeUp};
    use hidecore_usb::{Port, Settings, serve};
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;

    struct Tells(MadeUp);

    impl Port for Tells {
        type Line = Line;

        fn open(&mut self, settings: &Settings) -> io::Result<Line> {
            println!("open {settings:?}");
            self.0.open(settings)
        }

        fn set(&mut self, settings: &Settings) -> io::Result<()> {
            println!("set {settings:?}");
            Ok(())
        }

        fn hold(&mut self, down: bool) -> io::Result<()> {
            println!("hold {down}");
            Ok(())
        }
    }

    pub async fn main() -> io::Result<()> {
        let prefix = std::env::args().nth(1).expect("the sockets' prefix");
        let usb = UnixListener::bind(format!("{prefix}_5599"))?;
        // Something else that the VM does meanwhile, and that has to go on.
        let beside = UnixListener::bind(format!("{prefix}_5600"))?;
        tokio::spawn(async move {
            let (mut stream, _) = beside.accept().await?;
            let zeros = vec![0; 64 << 10];
            loop {
                stream.write_all(&zeros).await?;
            }
            #[allow(unreachable_code)]
            io::Result::Ok(())
        });
        for port in [MadeUp::Echo, MadeUp::Endless, MadeUp::Stuck] {
            let (stream, _) = usb.accept().await?;
            serve(stream, &port.identity(), Tells(port)).await?;
            println!("{port:?} is let go of");
        }
        std::future::pending().await
    }
}
