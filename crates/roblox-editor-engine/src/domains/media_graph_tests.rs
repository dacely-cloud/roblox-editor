use super::*;
use crate::runtime::{RunMode, Runtime, Side, World};

/// The wire map `render` keeps (`Media::inputs`) is, after every frame,
/// the one made fresh from the wires, while wires connect, change pins
/// and ends, leave, and their ends leave and come back.
#[test]
fn kept_wire_map_is_the_one_made_fresh() {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Run);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.lua
        .load(
            r#"
        local f = Instance.new("Folder", workspace)
        out = Instance.new("AudioDeviceOutput", f)
        fader = Instance.new("AudioFader", f)
        eq = Instance.new("AudioEqualizer", f)
        p1 = Instance.new("AudioPlayer", f)
        p2 = Instance.new("AudioPlayer", f)
        function wire(a, b)
            local w = Instance.new("Wire")
            w.SourceInstance = a
            w.TargetInstance = b
            w.Parent = f
            return w
        end
        w1 = wire(p1, fader); w2 = wire(fader, out); w3 = wire(p2, eq); w4 = wire(eq, out)
    "#,
        )
        .exec()
        .unwrap();
    let fresh = |lua: &Lua| -> Inputs {
        let m = media(lua).unwrap();
        let w = world(lua).unwrap();
        let mut inputs: Inputs = HashMap::new();
        for wr in &m.wire_order {
            if !m.wires.get(wr).is_some_and(|w| w.connected) {
                continue;
            }
            if let (Some(s), sn, Some(t), tn) = wire_ends(w.d(), *wr) {
                inputs.entry((t, tn)).or_default().push((s, sn));
            }
        }
        inputs
    };
    let mut most = 0;
    for (i, change) in [
        "",
        "w3.TargetInstance = fader",
        "w4:Destroy()",
        "eq.Parent = nil",
        "w5 = wire(p2, out)",
        "fader.Parent = nil",
        "fader.Parent = workspace",
        "w1.SourceName = 'Nope'",
        "w1.SourceName = 'Output'",
        "w2.Parent = nil",
        "",
    ]
    .into_iter()
    .enumerate()
    {
        rt.lua.load(change).exec().unwrap();
        rt.step(1.0 / 60.0);
        let want = fresh(&rt.lua);
        let m = media(&rt.lua).unwrap();
        let (rev, kept) = m.inputs.as_ref().expect("rendered");
        assert_eq!(*rev, m.graph_rev, "frame {i} ({change}): kept map out of date");
        assert_eq!(**kept, want, "frame {i} ({change})");
        most = most.max(want.values().map(Vec::len).sum::<usize>());
    }
    assert!(most >= 3, "wires connected: {most}");
}

#[test]
fn pcm_cache_lru_evicts_unused_oldest_before_active_and_recent() {
    let make = |samples: usize| {
        Arc::new(Pcm {
            rate: 8000,
            chans: vec![vec![0.0; samples]],
        })
    };
    let mut cache = PcmCache::new();
    // Each entry is 1000 samples * 4 bytes = 4000 bytes; budget = 10000 bytes (fits 2).
    let a = make(1000);
    let b = make(1000);
    let c = make(1000);
    let d = make(1000);
    // Keep an external Arc to `a` (simulating an actively playing cutscene sound).
    let _active_a = a.clone();
    cache.insert_bounded("a", a, 8000, 10000);
    cache.insert_bounded("b", b, 8000, 10000);
    assert_eq!(cache.len(), 2);

    // Inserting `c` must evict unused `b` rather than active `a`, without wiping the cache!
    cache.insert_bounded("c", c, 8000, 10000);
    assert!(cache.get("a").is_some(), "active sound should stay cached");
    assert!(cache.get("c").is_some(), "newly inserted sound should stay cached");
    assert!(cache.get("b").is_none(), "unused sound should be evicted first");

    // Drop active ref on `a`, touch `a` so `c` is now older, then insert `d`:
    // `c` (least recently used) should be evicted while `a` stays intact.
    drop(_active_a);
    assert!(cache.get("a").is_some());
    cache.insert_bounded("d", d, 8000, 10000);
    assert!(cache.get("a").is_some(), "recently used sound should stay cached");
    assert!(cache.get("d").is_some(), "newly inserted sound should stay cached");
    assert!(cache.get("c").is_none(), "least recently used sound should be evicted");
    assert!(cache.total_bytes() <= 10000);
}
