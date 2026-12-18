use super::*;

/// A streamed AudioPlayer's 1-2 MB mp3 decoded on the game thread for
/// 150-200 ms in one frame. A frame decodes there only up to
/// AUDIO_SYNC_DECODE_BYTES; a file over it, or past it, goes to the
/// decode workers.
#[test]
fn game_thread_audio_decoding_stops_at_the_frame_budget() {
    let budget = roblox_editor_core::mech::AUDIO_SYNC_DECODE_BYTES;
    let small = crate::audio::tests::wav(0.5, 8000);
    let large = crate::audio::tests::wav(budget as f64 / 16000.0 + 0.1, 8000);
    assert!(large.len() > budget && small.len() * 2 < budget);
    let pending = |g: Got| matches!(g, Got::Pending(_));
    let ready = |g: Got| matches!(g, Got::Ready(_));
    begin_frame_decodes();
    assert!(pending(decode("rbxassetid://9900012100", large.clone(), true)), "a file over the budget");
    let fit = budget / small.len();
    for i in 0..fit {
        assert!(ready(decode(&format!("rbxassetid://99000122{i:02}"), small.clone(), true)), "file {i} fits");
    }
    assert!(pending(decode("rbxassetid://9900012300", small.clone(), true)), "the frame's budget is spent");
    // (a legacy Sound never decodes on the game thread)
    begin_frame_decodes();
    assert!(pending(decode("rbxassetid://9900012301", small.clone(), false)));
    assert!(ready(decode("rbxassetid://9900012302", small.clone(), true)), "a new frame decodes at once again");
}

/// #16: a running place's audio (Sound.SoundId, AudioPlayer.Asset) is
/// readable through GetWaveformAsync / AudioAnalyzer, so local files
/// don't load, even with their samples already decoded and cached.
#[test]
fn local_audio_is_denied_even_if_pcm_is_cached() {
    let path = std::env::temp_dir().join(format!("roblox-editor-private-audio-{}.wav", std::process::id()));
    let path = path.to_string_lossy().into_owned();
    for id in [format!("file://{path}"), path.clone(), "private.wav".to_string()] {
        pcm_store(&id, Arc::new(Pcm { rate: 8000, chans: vec![vec![0.25, -0.25]] }));
        let denied = matches!(start_load(&id, true), Got::Failed(_)) && pcm_cached(&id).is_none();
        PCM.lock().unwrap().as_mut().unwrap().remove(&id);
        assert!(denied || roblox_editor_core::assets::local_content_opt_in(), "local audio cache bypass: {id}");
    }
    // Roblox content still plays from the cache.
    for id in ["rbxasset://sounds/x.wav", "rbxassetid://123", "rbxtemp://roblox-editor/tts/1"] {
        pcm_store(id, Arc::new(Pcm { rate: 8000, chans: vec![vec![0.25, -0.25]] }));
        let ready = matches!(start_load(id, true), Got::Ready(_));
        PCM.lock().unwrap().as_mut().unwrap().remove(id);
        assert!(ready, "{id}");
    }
}

/// Byte-for-byte what Studio saved (curves.rbxlx, 2026-11-08).
#[test]
fn curve_encoding_matches_studio() {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let unhex = |h: &str| (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
    assert_eq!(hex(&encode_curve(&[])), "00");
    assert_eq!(hex(&encode_curve(&[(0.0, 1.0), (10.0, 0.5), (30.0, 0.1)])), "00000000000000803f000020410000003f0000f041cdcccc3d");
    assert_eq!(hex(&encode_curve(&[(0.0, 1.0), (90.0, 0.25), (180.0, 0.0)])), "00000000000000803f0000b4420000803e0000344300000000");
    assert_eq!(hex(&encode_curve(&[(2.5, 0.75)])), "00000020400000403f");
    let back = decode_curve(&unhex("00000000000000803f0000004100000000"));
    assert_eq!(back, vec![(0.0, 1.0), (8.0, 0.0)]);
}

/// Roblox editor's place writer keeps it as Studio writes it.
#[test]
fn curve_saves_like_studio() {
    let mut dom = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let e = dom.insert(
        root,
        rbx_dom_weak::InstanceBuilder::new("AudioEmitter").with_property(
            "DistanceAttenuation",
            Variant::BinaryString(encode_curve(&[(0.0, 1.0), (10.0, 0.5), (30.0, 0.1)]).into()),
        ),
    );
    let mut out = Vec::new();
    rbx_xml::to_writer_default(&mut out, &dom, &[e]).unwrap();
    let xml = String::from_utf8(out).unwrap();
    assert!(
        // rbx_xml writes BinaryStrings as CDATA; the payload is Studio's.
        xml.contains("<BinaryString name=\"DistanceAttenuation\"><![CDATA[AAAAAAAAAIA/AAAgQQAAAD8AAPBBzczMPQ==]]></BinaryString>"),
        "{xml}"
    );
    let mut bin = Vec::new();
    rbx_binary::to_writer(&mut bin, &dom, &[e]).unwrap();
    let back = rbx_binary::from_reader(&bin[..]).unwrap();
    let em = back.root().children()[0];
    match back.get_by_ref(em).unwrap().properties.get(&ustr("DistanceAttenuation")) {
        Some(Variant::BinaryString(b)) => assert_eq!(decode_curve(b.as_ref()).len(), 3),
        other => panic!("{other:?}"),
    }
}
