// SPDX-License-Identifier: MPL-2.0
//! Borrowed native demux API shared by the BGI and Siglus frontends.
use na_mpeg2_decoder::{StreamType, packet_ranges};

#[test]
fn packet_ranges_borrow_exact_video_and_audio_payloads_and_reject_truncation() {
    fn pes(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, id];
        out.extend(((payload.len() + 3) as u16).to_be_bytes());
        out.extend([0x80, 0, 0]);
        out.extend(payload);
        out
    }
    let mut stream = vec![0, 0, 1, 0xba, 0x44, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let video = pes(0xe0, &[1, 2, 3, 4]);
    let audio = pes(0xc0, &[5, 6, 7]);
    stream.extend(&video);
    stream.extend(&audio);
    let packets = packet_ranges(&stream);
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0].stream_type, StreamType::MpegVideo);
    assert_eq!(packets[1].stream_type, StreamType::MpegAudio);
    assert_eq!(&stream[packets[0].range.clone()], &[1, 2, 3, 4]);
    assert_eq!(&stream[packets[1].range.clone()], &[5, 6, 7]);
    stream.pop();
    assert_eq!(packet_ranges(&stream).len(), 1);
    assert!(packet_ranges(&[]).is_empty());
}

#[test]
fn raw_elementary_stream_is_borrowed_without_reinterpretation() {
    let bytes = [0, 0, 1, 0xb3, 0, 0, 0, 0];
    let packets = packet_ranges(&bytes);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].range, 0..bytes.len());
    assert_eq!(packets[0].stream_type, StreamType::MpegVideo);
}

#[test]
fn prefixed_mpeg1_program_stream_works_with_split_pack_and_pes_headers() {
    use na_mpeg2_decoder::Demuxer;

    // MPEG-1 pack, two length-delimited PES records with no PTS.
    let pack = [
        0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 1, 0, 0, 1, 0xe0, 0, 5, 0x0f, 0, 0, 1, 0xb3, 0,
        0, 1, 0xc0, 0, 4, 0x0f, 9, 8, 7,
    ];
    for prefix in [4095, 4096, 8192] {
        let mut bytes = vec![0x55; prefix];
        // A PES-like string in application metadata isn't part of the PS.
        bytes[30..40].copy_from_slice(&pack[23..]);
        bytes.extend(pack);
        let ranges = packet_ranges(&bytes);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].range, prefix + 19..prefix + 23);
        assert_eq!(ranges[1].range, prefix + 30..prefix + 33);
        for chunk in [1, 188, 4096, 4097, 4098, 4099, 65536] {
            let mut demux = Demuxer::new_auto();
            let mut packets = Vec::new();
            for part in bytes.chunks(chunk) {
                demux.push_into(part, None, &mut packets);
            }
            assert_eq!(packets.len(), 2);
            assert_eq!(packets[0].stream_type, StreamType::MpegVideo);
            assert_eq!(packets[1].stream_type, StreamType::MpegAudio);
            for (packet, range) in packets.iter().zip(&ranges) {
                assert_eq!(packet.data, bytes[range.range.clone()]);
            }
        }
    }
}

#[test]
fn elementary_probe_preserves_first_input_pts_and_bounds_undecided_data() {
    use na_mpeg2_decoder::Demuxer;
    let mut demux = Demuxer::new_auto();
    assert!(demux.push(&[0, 0], Some(45000)).is_empty());
    let packets = demux.push(&[1, 0xb3, 0x10, 0x20], None);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].pts_90k, Some(45000));
    assert_eq!(packets[0].data, [0, 0, 1, 0xb3, 0x10, 0x20]);
    assert_eq!(demux.push(&[0x40], Some(90000))[0].pts_90k, Some(90000));

    let mut demux = Demuxer::new_auto();
    let data = vec![0x55; 65536];
    assert_eq!(demux.push(&data, None)[0].data, data);
}

#[test]
fn split_transport_stream_is_recognized_before_inner_video_sequence() {
    use na_mpeg2_decoder::Demuxer;
    // One video PES at PID 0x100, followed by two TS null packets.
    let mut bytes = [0xff; 188 * 3];
    bytes[..4].copy_from_slice(&[0x47, 0x41, 0x00, 0x10]);
    bytes[4..17].copy_from_slice(&[0, 0, 1, 0xe0, 0, 178, 0x80, 0, 0, 0, 0, 1, 0xb3]);
    for offset in [188, 376] {
        bytes[offset..offset + 4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    }
    let ranges = packet_ranges(&bytes);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].range, 13..188);
    let mut demux = Demuxer::new_auto();
    assert!(demux.push(&bytes[..376], None).is_empty());
    let packets = demux.push(&bytes[376..], None);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].data, bytes[13..188]);
}
