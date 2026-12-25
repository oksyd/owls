//! Local, length-prefixed JSON over Windows named pipes. Machine endpoints
//! differ by DACL and permitted actions. A user-scoped simulator has its own
//! namespace and never shares a connection with the real service.
use super::*;
use std::{
    fs::OpenOptions,
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, IntoRawHandle},
    },
    sync::Arc,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions},
    sync::Semaphore,
    time::{sleep, timeout},
};
use windows::{
    Win32::{
        Foundation::{ERROR_PIPE_BUSY, HANDLE, HLOCAL},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
            },
            GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_OVERLAPPED, FILE_READ_DATA, FILE_WRITE_DATA, READ_CONTROL,
            SECURITY_ANONYMOUS, SYNCHRONIZE,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::{HSTRING, Owned, PWSTR},
};

// GENERIC_WRITE also includes FILE_CREATE_PIPE_INSTANCE. Grant only data
// access and the right to check the server's owner on the connected handle.
const CLIENT_RIGHTS: u32 = FILE_READ_DATA.0 | FILE_WRITE_DATA.0 | SYNCHRONIZE.0 | READ_CONTROL.0;

struct Endpoint {
    path: String,
    owner: String,
    sddl: String,
    controls: bool,
}

// SAFETY: the SID must remain valid for the duration of the conversion.
unsafe fn sid_text(sid: PSID) -> Result<String, Error> {
    let mut text = PWSTR::null();
    // SAFETY: ConvertSidToStringSidW returns a LocalAlloc buffer on success.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text)?;
        let _buffer = Owned::new(HLOCAL(text.0.cast()));
        Ok(text.to_string()?)
    }
}

fn user_sid() -> Result<String, Error> {
    // The token API writes TOKEN_USER followed by a variable-length SID.
    #[repr(C)]
    #[derive(Default)]
    struct UserBuffer {
        user: TOKEN_USER,
        sid: [u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(8)],
    }
    let mut user = UserBuffer::default();
    let mut token = HANDLE::default();
    // SAFETY: each output is writable and aligned. The SID points into
    // user, which outlives the string conversion. Owned closes the token.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        GetTokenInformation(
            *token,
            TokenUser,
            Some((&raw mut user).cast()),
            size_of::<UserBuffer>() as u32,
            &mut 0,
        )?;
        sid_text(user.user.User.Sid)
    }
}

fn owner(file: &std::fs::File) -> Result<String, Error> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut sid = PSID::default();
    // SAFETY: the handle is borrowed from file. GetSecurityInfo returns a
    // LocalAlloc descriptor containing the requested owner SID.
    unsafe {
        GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut sid),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
        .ok()?;
        let _buffer = Owned::new(HLOCAL(descriptor.0));
        if sid.is_invalid() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        sid_text(sid)
    }
}

impl Endpoint {
    fn machine(controls: bool) -> Self {
        let mut sddl = String::from("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)");
        let channel = if controls {
            "Control"
        } else {
            sddl.push_str(&format!("(A;;0x{CLIENT_RIGHTS:x};;;AU)"));
            "Query"
        };
        Self {
            path: format!(r"\\.\pipe\Owls.v1.{channel}"),
            owner: "S-1-5-32-544".into(), // BUILTIN\Administrators
            sddl,
            controls,
        }
    }

    fn simulator() -> Result<Self, Error> {
        let sid = user_sid()?;
        Ok(Self {
            path: format!(r"\\.\pipe\Owls.v1.Mock.{sid}"),
            sddl: format!("O:{sid}D:P(A;;GA;;;{sid})"),
            owner: sid,
            controls: true,
        })
    }

    fn server(&self, first: bool) -> Result<NamedPipeServer, Error> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the parsed descriptor remains owned by _buffer until
        // CreateNamedPipeW returns. Attributes are not inherited.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(&self.sddl),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
            let _buffer = Owned::new(HLOCAL(descriptor.0));
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                ..Default::default()
            };
            Ok(ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(&self.path, (&raw mut attributes).cast())?)
        }
    }

    async fn client(&self) -> Result<NamedPipeClient, Error> {
        let file = loop {
            let opened = OpenOptions::new()
                .access_mode(CLIENT_RIGHTS)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OVERLAPPED.0)
                .security_qos_flags(SECURITY_ANONYMOUS.0)
                .open(&self.path);
            match opened {
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                    sleep(Duration::from_millis(30)).await;
                }
                result => break result?,
            }
        };
        if owner(&file)? != self.owner {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        // SAFETY: transfer sole ownership of an overlapped pipe handle to Tokio.
        Ok(unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle())? })
    }
}

async fn read_frame(pipe: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<String> {
    let n = pipe.read_u32().await? as usize;
    if n > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    pipe.read_exact(&mut data).await?;
    String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData.into())
}

async fn write_frame(pipe: &mut (impl AsyncWrite + Unpin), data: &str) -> io::Result<()> {
    pipe.write_u32(data.len() as u32).await?;
    pipe.write_all(data.as_bytes()).await?;
    pipe.flush().await
}

pub(super) async fn exchange(raw: &str, controls: bool) -> Result<String, Error> {
    let endpoint = if session() {
        Endpoint::simulator()?
    } else {
        Endpoint::machine(controls)
    };
    let mut client = endpoint.client().await?;
    write_frame(&mut client, raw).await?;
    let response = read_frame(&mut client, RESPONSE_LIMIT).await?;
    let _ = client.write_u8(1).await;
    Ok(response)
}

async fn handle(
    mut pipe: NamedPipeServer,
    queue: mpsc::Sender<Call>,
    controls: bool,
) -> io::Result<()> {
    let raw = read_frame(&mut pipe, REQUEST_LIMIT).await?;
    let response = match decode(&raw) {
        Ok(request) if !controls && access(&request).is_some() => {
            Response::new(4, "This endpoint only permits queries")
        }
        Ok(request) => dispatch(&queue, request).await,
        Err(e) => *e,
    };
    write_frame(&mut pipe, &encode(&response)).await?;
    // Keep the server handle alive until the client consumed its response.
    pipe.read_u8().await?;
    Ok(())
}

async fn listen(
    queue: mpsc::Sender<Call>,
    endpoint: Endpoint,
    mut pipe: NamedPipeServer,
) -> Result<(), Error> {
    let slots = Arc::new(Semaphore::new(16));
    loop {
        let permit = slots.clone().acquire_owned().await?;
        let connected = pipe.connect().await;
        // Hold at least one server instance open to retain ownership.
        let current = std::mem::replace(&mut pipe, endpoint.server(false)?);
        if connected.is_err() {
            sleep(Duration::from_millis(30)).await;
            continue;
        }
        let queue = queue.clone();
        let controls = endpoint.controls;
        tokio::spawn(async move {
            let _permit = permit;
            let _ = timeout(Duration::from_secs(12), handle(current, queue, controls)).await;
        });
    }
}

pub async fn serve(
    queue: mpsc::Sender<Call>,
    session: bool,
    ready: oneshot::Sender<()>,
) -> Result<(), Error> {
    if session {
        let endpoint = Endpoint::simulator()?;
        let pipe = endpoint.server(true)?;
        let _ = ready.send(());
        return listen(queue, endpoint, pipe).await;
    }
    // Establish ownership of both machine endpoints before releasing the
    // hardware worker. A second instance must never start its own policies.
    let query = Endpoint::machine(false);
    let control = Endpoint::machine(true);
    let query_pipe = query.server(true)?;
    let control_pipe = control.server(true)?;
    let _ = ready.send(());
    tokio::try_join!(
        listen(queue.clone(), query, query_pipe),
        listen(queue, control, control_pipe)
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn query_endpoint_rechecks_permissions_before_dispatch() {
        let mut endpoint = Endpoint::simulator().unwrap();
        endpoint
            .path
            .push_str(&format!(".test.{}", std::process::id()));
        let pipe = endpoint.server(true).unwrap();
        assert!(endpoint.server(true).is_err());
        let (tx, mut rx) = mpsc::channel(1);
        let server = async {
            pipe.connect().await.unwrap();
            handle(pipe, tx, false).await.unwrap();
        };
        let client = async {
            let mut client = endpoint.client().await.unwrap();
            let raw = serde_json::to_string(&Request::new(Action::AlertTest)).unwrap();
            write_frame(&mut client, &raw).await.unwrap();
            let response = read_frame(&mut client, RESPONSE_LIMIT).await.unwrap();
            assert_eq!(serde_json::from_str::<Response>(&response).unwrap().code, 4);
            client.write_u8(1).await.unwrap();
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn length_checked_before_allocation() {
        let mut frame = &u32::MAX.to_be_bytes()[..];
        assert_eq!(
            read_frame(&mut frame, REQUEST_LIMIT)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
