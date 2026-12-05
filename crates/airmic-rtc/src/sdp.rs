use airmic_protocol::AudioPreset;

/// Rewrites (or inserts) the `a=fmtp:<pt>` line for `opus/48000/2` in the SDP Answer
/// to negotiate exact Opus ptime, bitrate, mono/stereo, and In-Band FEC settings.
pub fn force_sdp_opus_fmtp(sdp: &str, preset: AudioPreset) -> String {
    let opus_params = preset.opus_fmtp();
    let crlf = "\r\n";
    let raw_lines: Vec<&str> = sdp.lines().collect();

    let mut opus_pt: Option<&str> = None;
    for line in &raw_lines {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("a=rtpmap:") {
            let mut parts = rest.split_whitespace();
            if let (Some(pt), Some(codec)) = (parts.next(), parts.next())
                && codec.eq_ignore_ascii_case("opus/48000/2")
            {
                opus_pt = Some(pt);
                break;
            }
        }
    }

    let Some(pt) = opus_pt else {
        return sdp.to_string();
    };

    let fmtp_prefix = format!("a=fmtp:{pt} ");
    let target_fmtp = format!("a=fmtp:{pt} {opus_params}");
    let has_existing_fmtp = raw_lines.iter().any(|l| l.trim().starts_with(&fmtp_prefix));
    let rtpmap_prefix = format!("a=rtpmap:{pt} ");

    let mut out_lines = Vec::with_capacity(raw_lines.len() + 1);
    for line in raw_lines {
        let trimmed = line.trim();
        if has_existing_fmtp && trimmed.starts_with(&fmtp_prefix) {
            out_lines.push(target_fmtp.clone());
        } else {
            out_lines.push(trimmed.to_string());
            if !has_existing_fmtp && trimmed.starts_with(&rtpmap_prefix) {
                out_lines.push(target_fmtp.clone());
            }
        }
    }

    let mut joined = out_lines.join(crlf);
    joined.push_str(crlf);
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_and_inserts_opus_fmtp_for_presets() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n";
        let out = force_sdp_opus_fmtp(sdp, AudioPreset::UltraLowLan);
        assert!(out.contains("minptime=10;ptime=10"));
        assert!(out.contains("maxaveragebitrate=48000"));

        let no_fmtp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 109\r\na=rtpmap:109 opus/48000/2\r\na=sendrecv\r\n";
        let injected = force_sdp_opus_fmtp(no_fmtp, AudioPreset::MusicHiFi);
        assert!(injected.contains("a=fmtp:109 "));
        assert!(injected.contains("stereo=1;sprop-stereo=1"));
    }
}
