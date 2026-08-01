use std::io;
use std::net::{IpAddr, SocketAddr};

use str0m::net::{Protocol, Receive, Transmit};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;

use crate::limits::UDP_DATAGRAM_LIMIT;

#[derive(Debug)]
pub(super) enum PendingTransport {
    Udp(UdpSocket),
    Tcp(TcpListener),
}

impl PendingTransport {
    pub(super) async fn bind(candidate_ip: IpAddr, tcp: bool) -> io::Result<Self> {
        let address = SocketAddr::new(candidate_ip, 0);
        if tcp {
            TcpListener::bind(address).await.map(Self::Tcp)
        } else {
            UdpSocket::bind(address).await.map(Self::Udp)
        }
    }

    pub(super) fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Self::Udp(socket) => socket.local_addr(),
            Self::Tcp(listener) => listener.local_addr(),
        }
    }

    pub(super) async fn establish(
        self,
        shutdown: &mut watch::Receiver<bool>,
    ) -> io::Result<Option<DownstreamTransport>> {
        match self {
            Self::Udp(socket) => Ok(Some(DownstreamTransport::Udp(socket))),
            Self::Tcp(listener) => {
                let accepted = tokio::select! {
                    changed = shutdown.wait_for(|stopped| *stopped) => {
                        let _result = changed;
                        None
                    }
                    accepted = listener.accept() => Some(accepted?),
                };
                let Some((stream, remote)) = accepted else {
                    return Ok(None);
                };
                stream.set_nodelay(true)?;
                let local = stream.local_addr()?;
                Ok(Some(DownstreamTransport::Tcp {
                    stream,
                    local,
                    remote,
                }))
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum DownstreamTransport {
    Udp(UdpSocket),
    Tcp {
        stream: TcpStream,
        local: SocketAddr,
        remote: SocketAddr,
    },
}

impl DownstreamTransport {
    pub(super) fn receive_buffer_len(&self) -> Result<usize, std::num::TryFromIntError> {
        match self {
            Self::Udp(_) => usize::try_from(UDP_DATAGRAM_LIMIT.get()),
            Self::Tcp { .. } => Ok(usize::from(u16::MAX)),
        }
    }
    pub(super) async fn receive<'a>(&mut self, buffer: &'a mut [u8]) -> io::Result<Receive<'a>> {
        let (protocol, size, source, destination) = match self {
            Self::Udp(socket) => {
                let (size, source) = socket.recv_from(buffer).await?;
                (Protocol::Udp, size, source, socket.local_addr()?)
            }
            Self::Tcp {
                stream,
                local,
                remote,
            } => {
                let size = usize::from(stream.read_u16().await?);
                if size == 0 || size > buffer.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid RFC 4571 frame length",
                    ));
                }
                let frame = buffer.get_mut(..size).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "RFC 4571 frame overflow")
                })?;
                stream.read_exact(frame).await?;
                (Protocol::Tcp, size, *remote, *local)
            }
        };
        let contents = buffer.get(..size).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "transport frame overflow")
        })?;
        Receive::new(protocol, source, destination, contents).map_err(io::Error::other)
    }

    pub(super) async fn send(&mut self, transmits: Vec<Transmit>) -> io::Result<()> {
        for transmit in transmits {
            match self {
                Self::Udp(socket) => {
                    if transmit.proto != Protocol::Udp || transmit.source != socket.local_addr()? {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "egress transmit differs from UDP transport",
                        ));
                    }
                    socket
                        .send_to(&transmit.contents, transmit.destination)
                        .await?;
                }
                Self::Tcp {
                    stream,
                    local,
                    remote,
                } => {
                    if transmit.proto != Protocol::Tcp
                        || transmit.source != *local
                        || transmit.destination != *remote
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "egress transmit differs from TCP transport",
                        ));
                    }
                    let size = u16::try_from(transmit.contents.len()).map_err(|_error| {
                        io::Error::new(io::ErrorKind::InvalidData, "RFC 4571 frame too large")
                    })?;
                    stream.write_u16(size).await?;
                    stream.write_all(&transmit.contents).await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use str0m::net::Protocol;
    use tokio::io::AsyncWriteExt as _;

    use super::*;

    #[tokio::test]
    async fn tcp_transport_accepts_frame_larger_than_udp_datagram_limit()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let pending = PendingTransport::bind(IpAddr::V4(Ipv4Addr::LOCALHOST), true).await?;
        let address = pending.local_addr()?;
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(address).await?;
            let payload = vec![22_u8; 4096];
            stream.write_u16(u16::try_from(payload.len())?).await?;
            stream.write_all(&payload).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        });
        let (_shutdown_tx, mut shutdown) = watch::channel(false);
        let mut transport = pending
            .establish(&mut shutdown)
            .await?
            .ok_or("TCP transport did not establish")?;
        let mut buffer = vec![0_u8; transport.receive_buffer_len()?];

        let receive = transport.receive(&mut buffer).await?;

        assert_eq!(receive.proto, Protocol::Tcp);
        client.await??;
        Ok(())
    }
}
