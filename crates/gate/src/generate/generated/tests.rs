use std::collections::BTreeSet;
use std::path::Path;

use receipt::capability::{GENERATE_ARCH_FEATURES, GENERATE_CAPABILITY_NAMES};
use receipt::digest::Digest;

use super::{COMMON, PROBES, SplitMix, capabilities, id, probe, seeds, source};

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

/// The SHA-256 of each frozen template with its appended LF: the common
/// template, then each probe in selection order.
const TEMPLATES: [&str; 9] = [
    "e8899a28234c9c0e4a97d14052657a66fb9aba93676cae55a40d8d6e37dbd456",
    "fb69e12a866545e80e48e77e3b2ac7a41cc361fb443a7b0ff9c22c4bd7e0f24f",
    "cf4544c469f6b4fbed3e7e87001cef09db108c250e3512797247b49ae975bb74",
    "16ff9142ec70bed68a427be508d917c65c979ae392d639263d43f633148fd0a9",
    "faa1943f1bc68dede02ba400fa585026aafa89df642bd15f9d3e22768eb46a7c",
    "976225b495358475b033e12513049c0c073ffce7e50398f8ee18fa845d4c7853",
    "d19b19873cc0476f490eab0ec4e575ab1be7dc70f229d07216196bf730b5f62e",
    "36ed8f1192e6f4b83529292ce0dd2744c2b670766eb6df2da47b2f625929304b",
    "4d75f44bb4834071223f854810ea51e0e3d3e4595f524962cafe359521f14698",
];

/// The first three draws of `SplitMix64` for seeds 0, 1 and 4095.
const DRAWS: [(&str, [&str; 3]); 3] = [
    (
        "0",
        [
            "16294208416658607535",
            "7960286522194355700",
            "487617019471545679",
        ],
    ),
    (
        "1",
        [
            "10451216379200822465",
            "13757245211066428519",
            "17911839290282890590",
        ],
    ),
    (
        "4095",
        [
            "14127845099883597059",
            "7409688237910931084",
            "16777942259814605508",
        ],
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

fn check_templates_match_their_frozen_digests() {
    assert_eq!(TEMPLATES.len(), PROBES.len() + 1);
    let frozen = std::iter::once(COMMON).chain(PROBES.iter().map(|(_, text)| *text));
    for (template, golden) in frozen.zip(TEMPLATES) {
        assert_eq!(
            Digest::of(format!("{template}\n").as_bytes()).to_hex(),
            golden
        );
    }
}

fn check_splitmix64_starts_from_the_independent_draws() {
    for (seed, draws) in DRAWS {
        let mut mix = SplitMix::new(seed.parse().unwrap());
        for draw in draws {
            assert_eq!(mix.next().to_string(), draw);
        }
    }
}

fn labels(seed: u64) -> Vec<String> {
    capabilities(seed)
        .unwrap()
        .into_iter()
        .map(String::from)
        .collect()
}

fn expected(seed: u64) -> Vec<String> {
    let mut names = [
        format!("generate.{}", probe(seed).0),
        "generate.core".to_owned(),
        "generate.unwind".to_owned(),
    ];
    names.sort_unstable();
    names.into_iter().collect()
}

fn check_labels_are_the_sorted_capability_names() {
    assert_eq!(
        labels(0),
        ["generate.abi-i128", "generate.core", "generate.unwind"]
    );
    assert_eq!(
        labels(1),
        ["generate.core", "generate.coroutines", "generate.unwind"]
    );
    assert_eq!(
        labels(6),
        ["generate.arch-sse4.1", "generate.core", "generate.unwind"]
    );
    for seed in 0..64 {
        assert_eq!(labels(seed), expected(seed));
    }
}

fn check_probe_labels_are_known_capabilities_in_order() {
    let names: Vec<&str> = PROBES.iter().map(|(label, _)| *label).collect();
    let first = ["abi-i128", "coroutines", "tls", "atomics", "c-variadic"];
    assert_eq!(&names[..first.len()], first);
    assert!(
        first
            .iter()
            .all(|name| GENERATE_CAPABILITY_NAMES.contains(name))
    );
    let features: Vec<&str> = names[5..]
        .iter()
        .map(|label| label.strip_prefix("arch-").unwrap())
        .collect();
    assert_eq!(features[0], "sse2");
    assert!(features[1..].windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        features
            .iter()
            .all(|feature| GENERATE_ARCH_FEATURES.contains(feature))
    );
}

fn check_seeds_and_sources_match_the_shipped_corpus() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let seeds = seeds(&corpus).unwrap();
    assert_eq!(seeds, (0..4096).collect::<Vec<u64>>());
    for seed in seeds {
        let path = corpus.join(id(seed));
        assert_eq!(std::fs::read(&path).unwrap(), source(seed).as_bytes());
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

#[test]
fn templates_match_their_frozen_digests() {
    check_templates_match_their_frozen_digests();
}

#[test]
fn splitmix64_starts_from_the_independent_draws() {
    check_splitmix64_starts_from_the_independent_draws();
}

#[test]
fn labels_are_the_sorted_capability_names() {
    check_labels_are_the_sorted_capability_names();
}

#[test]
fn probe_labels_are_known_capabilities_in_order() {
    check_probe_labels_are_known_capabilities_in_order();
}

#[test]
fn seeds_and_sources_match_the_shipped_corpus() {
    check_seeds_and_sources_match_the_shipped_corpus();
}
