//! Writes `ui/src/lib/ipc/api.gen.ts`. With `--check`, fails if the file is out of date.
//!
//! `cargo run -p pr-types --features ts --example export_ts`

use std::any::TypeId;
use std::collections::{BTreeMap, HashSet};
use ts_rs::{Config, TS, TypeVisitor};

struct Collect<'a> {
    cfg: &'a Config,
    seen: HashSet<TypeId>,
    decls: BTreeMap<String, String>,
}

impl TypeVisitor for Collect<'_> {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        if !self.seen.insert(TypeId::of::<T>()) {
            return;
        }
        // Only our own types have an output path; primitives and containers are inlined.
        if T::output_path().is_some() {
            let docs = T::docs().unwrap_or_default();
            self.decls.insert(
                T::ident(self.cfg),
                format!("{docs}export {}\n", T::decl(self.cfg)),
            );
        }
        T::visit_dependencies(self);
        T::visit_generics(self);
    }
}

fn main() {
    let cfg = Config::new().with_large_int("number");
    let mut c = Collect {
        cfg: &cfg,
        seen: HashSet::new(),
        decls: BTreeMap::new(),
    };
    pr_types::api::ts_visit(&mut c);

    let mut out = String::from(
        "// Generated from crates/types by `npm run gen`. Do not edit.\n/* eslint-disable */\n\n",
    );
    for d in c.decls.values() {
        out.push_str(d);
        out.push('\n');
    }
    out.push_str(&pr_types::api::ts_methods(&cfg));

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../ui/src/lib/ipc/api.gen.ts"
    );
    if std::env::args().any(|a| a == "--check") {
        if std::fs::read_to_string(path).unwrap_or_default() != out {
            eprintln!("api.gen.ts is out of date. Run `npm run gen` in ui/.");
            std::process::exit(1);
        }
        return;
    }
    std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, out).unwrap();
}
