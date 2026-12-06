#[cfg(unix)]
pub(crate) use tokio::net::UnixListener as Listener;

#[cfg(windows)]
pub(crate) use windows::Listener;

#[cfg(windows)]
mod windows {
    use std::{
        io,
        path::{Path, PathBuf},
        time::Duration,
    };
    use tokio::{
        net::windows::named_pipe::{NamedPipeServer, ServerOptions},
        task::JoinSet,
    };

    // Each Windows pipe instance accepts one client. Keep slots ready for the
    // concurrent requests the desktop issues during startup and refresh.
    const BACKLOG: usize = 16;

    pub(crate) struct Listener {
        endpoint: PathBuf,
        pending: JoinSet<io::Result<NamedPipeServer>>,
    }

    impl Listener {
        pub(crate) fn bind(endpoint: &Path) -> io::Result<Self> {
            let mut listener = Self {
                endpoint: endpoint.to_owned(),
                pending: JoinSet::new(),
            };
            for index in 0..BACKLOG {
                listener.queue(index == 0)?;
            }
            Ok(listener)
        }

        fn queue(&mut self, first: bool) -> io::Result<()> {
            let pipe = ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create(&self.endpoint)?;
            self.pending.spawn(async move {
                pipe.connect().await?;
                Ok(pipe)
            });
            Ok(())
        }
    }

    impl axum::serve::Listener for Listener {
        type Io = NamedPipeServer;
        type Addr = ();

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            loop {
                while self.pending.len() < BACKLOG {
                    if self.queue(false).is_err() {
                        break;
                    }
                }
                match self.pending.join_next().await {
                    Some(Ok(Ok(pipe))) => return (pipe, ()),
                    Some(_) => {}
                    None => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            Ok(())
        }
    }
}
