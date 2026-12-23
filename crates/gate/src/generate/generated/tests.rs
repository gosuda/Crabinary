use std::collections::BTreeSet;

use receipt::digest::Digest;

use super::{PROBES, probe, source};

type Golden = (&'static str, &'static str);

const GOLDEN: [Golden; 9] = [
    (
        "0",
        "73c199328ed0107e4af440e79a2ac8626ee79b49c52a441d696efa46f0b838ac",
    ),
    (
        "1",
        "b1b8db60c0ca90bc82e7d480ee10b5a5fcd0f856e2267a9d814774b16b1b9ff0",
    ),
    (
        "2",
        "635dc10037692bf71f3b6c638f6eea5ccf04f29db437d5e9f53838d9da8d2672",
    ),
    (
        "3",
        "523f2db337fe45c48e95af8054b9c6ee6ea981b9f6a5ea7b59731a32bfffc83c",
    ),
    (
        "4",
        "66e7fed26b708c4ac76baa7ca52973756d601e54e6641e1a97430bddfad555cb",
    ),
    (
        "5",
        "ae0ab0a08f47e4891005733c648c2996ed4d733043c60b5974229f91c0efb1ca",
    ),
    (
        "6",
        "613dbd2b8a3a5cbe8ee7b01c9e83fdfed552c530feab0d6dadc3a8244b725e4e",
    ),
    (
        "7",
        "a76e6e1557f46243c03be1ff9be622f65db17d0393de30b0a56a9964f9f18681",
    ),
    (
        "4095",
        "88cd4c6761876e7a266359945702c7593985f78bb7d629af0893b651f09ca22b",
    ),
];

fn check_sources_match_the_golden_digests() {
    assert_eq!(GOLDEN.len(), PROBES.len() + 1);
    for (seed, golden) in GOLDEN {
        let seed: u64 = seed.parse().unwrap();
        assert_eq!(Digest::of(source(seed).as_bytes()).to_hex(), *golden);
    }
}

fn check_every_probe_gets_twenty_cases() {
    let frozen: BTreeSet<u64> = (0..4096).collect();
    for (name, _) in PROBES {
        let count = frozen.iter().filter(|&&seed| *probe(seed).0 == *name);
        assert!(count.count() >= 20, "generate.{name}");
    }
}

#[test]
fn sources_match_the_golden_digests() {
    check_sources_match_the_golden_digests();
}

#[test]
fn every_probe_gets_twenty_cases() {
    check_every_probe_gets_twenty_cases();
}
