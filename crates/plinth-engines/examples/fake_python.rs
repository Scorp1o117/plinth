//! A stand-in for the Python of a Basalt build, used by the desktop's regression test for a pack whose checks run again (an older
//! verify rule). Not part of the product.
//!
//! It prints the two reports the executor accepts, and reads nothing:
//!
//! * `-u <converter>/convert.py --verify <pack> --gguf <part>`: the pack verifier's report (`convert::pack_report_accepted`);
//! * `-u <work>/steps/verify_split.py <pack> <part>...`: the split check's JSON (`convert::split_report_accepted`), with the number
//!   of parts it was given.
//!
//! Anything else exits 1, so a step the test did not expect fails instead of passing.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--verify") {
        // the pack verifier's report: every source tensor is located and none differs (10 of 10), so nothing is missing
        println!("source: 10 tensors, 1.0 GiB; located 10 (float tensors are in the dense pool)");
        println!("tensors: 10 checked, 0 differ, 0 copied from --sections-from");
        println!("verify: OK");
        return;
    }
    if let Some(at) = args.iter().position(|a| a.ends_with("verify_split.py")) {
        // `<script> <pack> <part>...`: the number of parts the check was given
        let parts = args.len().saturating_sub(at + 2);
        println!(
            "{}",
            serde_json::json!({
                "problem_count": 0,
                "parts": parts,
                "checked_count": 0,
                "checked": [],
                "nowhere": { "derived": [], "verifier_listed": [], "verifier_count": 0 },
                "reconciled": true,
            })
        );
        return;
    }
    eprintln!("fake-python: not a conversion step this stand-in knows");
    std::process::exit(1);
}
