//! A device's name made of two Latin words, derived from its identity (certificate fingerprint): easy to read
//! out and compare ("Aquila Ferox"), stable for the life of the device. 14 bits: for recognising your devices; the
//! cryptographic check is the pairing itself.
//!
//! The adjectives are all one-termination (ferox, sapiens, volans...), so they agree with any noun's gender.

const NOUNS: [&str; 128] = [
    "aquila", "lupus", "ursus", "corvus", "cervus", "vulpes", "leo", "draco", "falco", "columba",
    "cygnus", "delphinus", "lynx", "taurus", "aries", "piscis", "scorpio", "stella", "luna", "sol",
    "ventus", "nubes", "fulgur", "flumen", "mons", "silva", "quercus", "pinus", "laurus", "rosa",
    "lilium", "ignis", "unda", "ripa", "petra", "ferrum", "aurum", "argentum", "gemma", "lux",
    "umbra", "nox", "aurora", "hiems", "aestas", "autumnus", "vesper", "nix", "glacies", "pruina",
    "ros", "imber", "fons", "lacus", "insula", "campus", "collis", "vallis", "saxum", "harena",
    "equus", "canis", "felis", "apis", "formica", "papilio", "noctua", "picus", "merula", "turdus",
    "passer", "hirundo", "grus", "ciconia", "ardea", "anser", "pavo", "gallus", "castor", "lepus",
    "erinaceus", "sciurus", "meles", "lutra", "alces", "aper", "caper", "ovis", "bos", "capra",
    "testudo", "rana", "lacerta", "anguis", "phoca", "balaena", "cometa", "sidus", "astrum", "orbis",
    "caelum", "mare", "terra", "aqua", "procella", "tempestas", "fulmen", "arcus", "nebula", "ancora",
    "navis", "velum", "remus", "portus", "turris", "arx", "murus", "porta", "pons", "via",
    "semita", "lucerna", "lampas", "fax", "flamma", "scintilla", "carbo", "cinis",
];

const ADJECTIVES: [&str; 128] = [
    "audax", "velox", "ferox", "felix", "tenax", "capax", "vivax", "sagax", "fugax", "rapax",
    "pertinax", "simplex", "duplex", "triplex", "supplex", "vetus", "dives", "memor", "vigil", "sospes",
    "concors", "sollers", "ingens", "potens", "prudens", "sapiens", "patiens", "clemens", "vehemens", "recens",
    "frequens", "constans", "elegans", "fragrans", "ardens", "splendens", "lucens", "fulgens", "candens", "nitens",
    "florens", "virens", "silens", "dormiens", "vigilans", "errans", "volans", "natans", "cantans", "ridens",
    "surgens", "oriens", "crescens", "latens", "fervens", "valens", "regnans", "triumphans", "amans", "sedens",
    "currens", "fluens", "manens", "pendens", "rutilans", "scintillans", "micans", "coruscans", "radians", "gaudens",
    "ludens", "saltans", "spirans", "vagans", "migrans", "iubilans", "flammans", "tonans", "fremens", "stridens",
    "sonans", "resonans", "clamans", "vocans", "quaerens", "videns", "audiens", "sciens", "credens", "sperans",
    "cogitans", "vincens", "regens", "ducens", "ferens", "portans", "servans", "defendens", "protegens", "colens",
    "alens", "nutriens", "pascens", "nascens", "renascens", "resurgens", "ascendens", "descendens", "transiens", "rediens",
    "veniens", "procedens", "sequens", "dominans", "imperans", "navigans", "equitans", "venans", "arans", "serens",
    "metens", "legens", "scribens", "pingens", "fingens", "insons", "innocens", "praesens",
];

fn cap(w: &str) -> String {
    let mut c = w.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// "Aquila Ferox" for a hex fingerprint.
pub fn device_words(fingerprint_hex: &str) -> String {
    let b = hex::decode(fingerprint_hex.get(..4).unwrap_or("0000")).unwrap_or_else(|_| vec![0, 0]);
    let n = NOUNS[(b.first().copied().unwrap_or(0) & 127) as usize];
    let a = ADJECTIVES[(b.get(1).copied().unwrap_or(0) & 127) as usize];
    format!("{} {}", cap(n), cap(a))
}

#[cfg(test)]
mod tests {
    #[test]
    fn stable_and_distinct() {
        assert_eq!(super::device_words("0000aa"), "Aquila Audax");
        assert_ne!(super::device_words("0100"), super::device_words("0001"));
        let mut all: Vec<_> = super::NOUNS.iter().chain(super::ADJECTIVES.iter()).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 256);
    }
}
