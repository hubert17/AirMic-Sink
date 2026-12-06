use airmic_protocol::AudioPreset;

/// Extracts the Opus/48000/2 dynamic payload type from an SDP string, if present.
pub fn extract_opus_payload_type(sdp: &str) -> Option<u8> {
    for line in sdp.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("a=rtpmap:") {
            let mut parts = rest.split_whitespace();
            if let (Some(pt), Some(codec)) = (parts.next(), parts.next())
                && codec.eq_ignore_ascii_case("opus/48000/2")
            {
                return pt.parse::<u8>().ok();
            }
        }
    }
    None
}

/// Rewrites (or inserts) the `a=fmtp:<pt>` line and media-level `a=ptime` / `a=maxptime`
/// attributes for `opus/48000/2` in the SDP Answer.
pub fn force_sdp_opus_fmtp(sdp: &str, preset: AudioPreset) -> String {
    let spec = preset.spec();
    let opus_params = preset.opus_fmtp();
    let crlf = "\r\n";
    let raw_lines: Vec<&str> = sdp.lines().collect();

    let Some(pt_num) = extract_opus_payload_type(sdp) else {
        return sdp.to_string();
    };
    let pt = pt_num.to_string();

    let fmtp_prefix = format!("a=fmtp:{pt} ");
    let target_fmtp = format!("a=fmtp:{pt} {opus_params}");
    let has_existing_fmtp = raw_lines.iter().any(|l| l.trim().starts_with(&fmtp_prefix));
    let rtpmap_prefix = format!("a=rtpmap:{pt} ");
    let ptime_line = format!("a=ptime:{}", spec.ptime_ms);
    let maxptime_line = (spec.ptime_ms == 10).then(|| "a=maxptime:10".to_string());

    let mut out_lines = Vec::with_capacity(raw_lines.len() + 4);
    let mut in_audio_section = false;
    let mut emitted_ptime = false;

    for line in raw_lines {
        let trimmed = line.trim();
        if trimmed.starts_with("m=") {
            in_audio_section = trimmed.starts_with("m=audio ");
        }

        if in_audio_section && (trimmed.starts_with("a=ptime:") || trimmed.starts_with("a=maxptime:")) {
            continue;
        }

        if has_existing_fmtp && trimmed.starts_with(&fmtp_prefix) {
            out_lines.push(target_fmtp.clone());
            if in_audio_section && !emitted_ptime {
                out_lines.push(ptime_line.clone());
                if let Some(ref mp) = maxptime_line {
                    out_lines.push(mp.clone());
                }
                emitted_ptime = true;
            }
        } else {
            out_lines.push(trimmed.to_string());
            if !has_existing_fmtp && trimmed.starts_with(&rtpmap_prefix) {
                out_lines.push(target_fmtp.clone());
                if in_audio_section && !emitted_ptime {
                    out_lines.push(ptime_line.clone());
                    if let Some(ref mp) = maxptime_line {
                        out_lines.push(mp.clone());
                    }
                    emitted_ptime = true;
                }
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
    fn rewrites_and_inserts_opus_fmtp_and_ptime_for_presets() {
        let sdp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\na=ptime:20\r\n";
        let out = force_sdp_opus_fmtp(sdp, AudioPreset::UltraLowLan);
        assert!(out.contains("minptime=10;useinbandfec=1;stereo=0"));
        assert!(!out.contains(";ptime="));
        assert!(out.contains("a=ptime:10\r\n"));
        assert!(out.contains("a=maxptime:10\r\n"));
        assert!(!out.contains("a=ptime:20"));
        assert!(out.contains("maxaveragebitrate=48000"));
        assert_eq!(extract_opus_payload_type(&out), Some(111));

        let no_fmtp = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 109\r\na=rtpmap:109 opus/48000/2\r\na=sendrecv\r\n";
        let injected = force_sdp_opus_fmtp(no_fmtp, AudioPreset::MusicHiFi);
        assert!(injected.contains("a=fmtp:109 "));
        assert!(injected.contains("a=ptime:20\r\n"));
        assert!(injected.contains("stereo=1;sprop-stereo=1"));
        assert_eq!(extract_opus_payload_type(&injected), Some(109));
    }
}
