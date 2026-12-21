//! Read-only client for tools/scrcpy_demand. Each output line represents
//! exactly one decoded IOSurface, never an encoded packet or a cached image.
use std::io::{self, Read};

#[derive(Debug)]
struct Header {
    mode: u64,
    requested: u64,
    produced: u64,
    pts: u64,
    size: usize,
    config: bool,
}

fn read_header(input: &mut impl Read) -> io::Result<Header> {
    // Probe tag (24 bytes), followed by the original scrcpy v5 frame header.
    let mut data = [0u8; 36];
    input.read_exact(&mut data)?;
    let word = |n| u64::from_be_bytes(data[n..n + 8].try_into().unwrap());
    let flags = word(24);
    let size = u32::from_be_bytes(data[32..].try_into().unwrap()) as usize;
    if flags >> 63 != 0 || !(1..=16 * 1024 * 1024).contains(&size) || word(0) > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid video packet or session change",
        ));
    }
    Ok(Header {
        mode: word(0),
        requested: word(8),
        produced: word(16),
        pts: flags & ((1 << 61) - 1),
        config: flags & (1 << 62) != 0,
        size,
    })
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use fgo_device::vt::VtH264Decoder;
    use std::{
        net::TcpStream,
        thread,
        time::{Duration, Instant},
    };
    let port: u16 = std::env::args()
        .nth(1)
        .ok_or("missing local probe port")?
        .parse()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut video = loop {
        let mut s = TcpStream::connect(("127.0.0.1", port))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut dummy = [1];
        if s.read_exact(&mut dummy).is_ok() && dummy == [0] {
            break s;
        }
        if Instant::now() > deadline {
            return Err("server startup timed out".into());
        }
        thread::sleep(Duration::from_millis(80));
    };
    video.set_read_timeout(Some(Duration::from_secs(25)))?;
    video.set_nodelay(true)?;
    let mut session = [0; 16];
    video.read_exact(&mut session)?;
    if &session[..4] != b"h264"
        || session[4..8] != 0x80000000_u32.to_be_bytes()
        || session[8..12] != 1920_u32.to_be_bytes()
        || session[12..] != 1080_u32.to_be_bytes()
    {
        return Err(format!("unexpected session: {session:02x?}").into());
    }
    let mut requests = video.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut requests);
        let _ = requests.shutdown(std::net::Shutdown::Both);
    });
    let mut decoder = VtH264Decoder::new()?;
    let mut data = Vec::new();
    let mut first = true;
    loop {
        let h = read_header(&mut video)?;
        data.resize(h.size, 0);
        video.read_exact(&mut data)?;
        // Length-delimited access units let us flush the final NAL immediately.
        // Waiting for another start code would deadlock a one-shot request.
        let mut frames = decoder.push_annexb(&data);
        frames.extend(decoder.flush());
        if h.config && frames.is_empty() {
            continue;
        }
        if h.config || frames.len() != 1 {
            return Err(format!(
                "ambiguous frame association: {} outputs {h:?}",
                frames.len()
            )
            .into());
        }
        let pb = &frames[0].pixel_buffer;
        if (pb.width(), pb.height()) != (1920, 1080) {
            return Err("unexpected decoded dimensions".into());
        }
        if first {
            let img = pb.to_rgb().ok_or("first frame readback failed")?;
            if !img.as_raw().iter().any(|&v| v > 0) {
                return Err("black startup frame".into());
            }
            first = false;
        }
        println!("{} {} {} {}", h.mode, h.requested, h.produced, h.pts);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This probe requires macOS VideoToolbox");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_probe_and_original_scrcpy_metadata() {
        let mut bytes = [0; 36];
        for (i, v) in [7_u64, 500, 550, (1 << 61) | 530].iter().enumerate() {
            bytes[8 * i..8 * i + 8].copy_from_slice(&v.to_be_bytes());
        }
        bytes[32..].copy_from_slice(&123_u32.to_be_bytes());
        let h = read_header(&mut bytes.as_slice()).unwrap();
        assert_eq!(
            (h.mode, h.requested, h.pts, h.produced, h.config, h.size),
            (7, 500, 530, 550, false, 123)
        );
        assert!(read_header(&mut &bytes[..35]).is_err());
        bytes[32..].fill(255);
        assert!(read_header(&mut bytes.as_slice()).is_err());
    }
}
